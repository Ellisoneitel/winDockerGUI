use crate::{
    error::{AppError, AppResult},
    models::{
        HostInfo, InstanceConfig, InstanceEventResult, NetworkInterface, NetworkMode, RuntimeState,
        DOCKUR_IMAGE,
    },
    storage::{self, atomic_write},
};
#[cfg(any(feature = "server", test))]
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, OpenOptions},
    io::Read,
    net::{IpAddr, Ipv4Addr, TcpListener, UdpSocket},
    path::Path,
    process::{Command, Output},
};

const CREDENTIALS_FILE: &str = "credentials.json";
const CREDENTIALS_ENV_FILE: &str = "credentials.env";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Credentials {
    pub windows_password: String,
    pub web_password: String,
}

pub fn host_info(root: &Path) -> HostInfo {
    let docker_version_output = Command::new("docker")
        .args(["version", "--format", "{{.Client.Version}}"])
        .output();
    let docker_installed = docker_version_output.is_ok();
    let docker_version = docker_version_output
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .filter(|value| !value.is_empty());

    let server = Command::new("docker")
        .args(["info", "--format", "{{.ServerVersion}}"])
        .output();
    let docker_accessible = server
        .as_ref()
        .map(|output| output.status.success())
        .unwrap_or(false);
    let docker_detail = docker_access_detail(docker_installed, docker_accessible, server.as_ref());

    let compose = Command::new("docker")
        .args(["compose", "version", "--short"])
        .output();
    let compose_available = compose
        .as_ref()
        .map(|output| output.status.success())
        .unwrap_or(false);
    let compose_version = compose
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .filter(|value| !value.is_empty());

    let kvm_available = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/kvm")
        .is_ok();

    HostInfo {
        instances_root: root.to_string_lossy().to_string(),
        docker_installed,
        docker_accessible,
        docker_version,
        docker_detail,
        compose_available,
        compose_version,
        kvm_available,
        cpu_threads: std::thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(1),
        memory_bytes: host_memory_bytes(),
        storage_free_bytes: fs2::available_space(root).unwrap_or(0),
        interfaces: network_interfaces(),
    }
}

pub fn ensure_runtime_ready(root: &Path) -> AppResult<()> {
    let info = host_info(root);
    if !info.docker_installed {
        return Err(AppError::Docker(
            "the Docker CLI is not installed or is not on PATH".into(),
        ));
    }
    if !info.docker_accessible {
        return Err(AppError::Docker(info.docker_detail));
    }
    if !info.compose_available {
        return Err(AppError::Docker(
            "Docker Compose v2 is unavailable (`docker compose`)".into(),
        ));
    }
    if !info.kvm_available {
        return Err(AppError::Docker(
            "/dev/kvm is unavailable to your account; hardware virtualization is required".into(),
        ));
    }
    Ok(())
}

fn docker_access_detail(
    installed: bool,
    accessible: bool,
    server: Result<&Output, &std::io::Error>,
) -> String {
    if !installed {
        return "The Docker CLI is not installed or is not on this application's PATH.".into();
    }
    if accessible {
        return "Docker Engine is accessible to this application process.".into();
    }

    let raw_error = server
        .ok()
        .map(|output| {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            if stderr.is_empty() {
                String::from_utf8_lossy(&output.stdout).trim().to_string()
            } else {
                stderr
            }
        })
        .unwrap_or_default();
    let lower = raw_error.to_ascii_lowercase();
    if lower.contains("permission denied") {
        let active_groups = command_words("id", &["-nG"]);
        let username = std::env::var("USER").unwrap_or_default();
        let configured_groups = if username.is_empty() {
            Vec::new()
        } else {
            command_words("id", &["-nG", &username])
        };
        if configured_groups.iter().any(|group| group == "docker")
            && !active_groups.iter().any(|group| group == "docker")
        {
            return "Your account is configured for Docker, but this GUI process still has stale group membership. Close every WinDocker Studio window and launch it from a fresh login session (or from a terminal after `newgrp docker`).".into();
        }
        return "Docker's socket denied this application process. Add the account to the socket's group (usually `docker`), then start WinDocker Studio from a session that has that group active.".into();
    }
    if lower.contains("cannot connect")
        || lower.contains("is the docker daemon running")
        || lower.contains("connection refused")
    {
        return "The Docker CLI is installed, but the Docker daemon is not reachable. Start Docker Engine and run the check again.".into();
    }
    if raw_error.is_empty() {
        "Docker Engine could not be queried. Check that the daemon is running and that this application can access its socket.".into()
    } else {
        format!(
            "Docker Engine check failed: {}",
            raw_error.lines().next().unwrap_or("unknown error")
        )
    }
}

fn command_words(program: &str, arguments: &[&str]) -> Vec<String> {
    Command::new(program)
        .args(arguments)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| {
            String::from_utf8_lossy(&output.stdout)
                .split_whitespace()
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

pub fn network_interfaces() -> Vec<NetworkInterface> {
    let mut interfaces = get_if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|interface| match interface.ip() {
            IpAddr::V4(address) if !address.is_loopback() && !address.is_unspecified() => {
                Some(NetworkInterface {
                    name: interface.name,
                    address: address.to_string(),
                })
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    interfaces.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then(left.address.cmp(&right.address))
    });
    interfaces.dedup_by(|left, right| left.address == right.address);
    interfaces
}

pub fn resolve_bind_address(mode: &NetworkMode, requested: Option<&str>) -> AppResult<String> {
    match mode {
        NetworkMode::Local => Ok("127.0.0.1".into()),
        NetworkMode::AllInterfaces => Ok("0.0.0.0".into()),
        NetworkMode::Lan => {
            let requested = requested
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| AppError::Validation("choose a LAN interface".into()))?;
            let parsed: Ipv4Addr = requested
                .parse()
                .map_err(|_| AppError::Validation("the selected LAN address is invalid".into()))?;
            if parsed.is_loopback() || parsed.is_unspecified() {
                return Err(AppError::Validation(
                    "LAN mode requires a specific non-loopback host address".into(),
                ));
            }
            if !network_interfaces()
                .iter()
                .any(|interface| interface.address == requested)
            {
                return Err(AppError::Validation(format!(
                    "{requested} is not currently assigned to this host"
                )));
            }
            Ok(requested.to_string())
        }
    }
}

pub fn write_runtime_files(
    instance_path: &Path,
    config: &InstanceConfig,
    credentials: &Credentials,
) -> AppResult<()> {
    validate_secret(&credentials.windows_password, "Windows password")?;
    if config.web_protected {
        validate_secret(&credentials.web_password, "web console password")?;
        if credentials.web_password.len() < 8 {
            return Err(AppError::Validation(
                "LAN web console password must contain at least 8 characters".into(),
            ));
        }
    }

    let settings = format!(
        "BIND_ADDRESS={}\nWEB_PORT={}\nRDP_PORT={}\nCPU_CORES={}\nRAM_SIZE={}G\nDISK_SIZE={}G\nPROTECT={}\n",
        config.bind_address,
        config.web_port,
        config.rdp_port,
        config.cpu_cores,
        config.ram_gb,
        config.disk_gb,
        if config.web_protected { "Y" } else { "N" },
    );
    atomic_write(
        &instance_path.join(storage::ENV_FILE),
        settings.as_bytes(),
        true,
    )?;
    let credential_json = serde_json::to_vec_pretty(credentials)?;
    atomic_write(
        &instance_path.join(CREDENTIALS_FILE),
        &credential_json,
        true,
    )?;

    let credential_env = format!(
        "USERNAME={}\nPASSWORD={}\nPASS={}\n",
        dotenv_value(&config.username),
        dotenv_value(&credentials.windows_password),
        dotenv_value(&credentials.web_password),
    );
    atomic_write(
        &instance_path.join(CREDENTIALS_ENV_FILE),
        credential_env.as_bytes(),
        true,
    )?;

    let compose = compose_yaml(config);
    atomic_write(
        &instance_path.join(storage::COMPOSE_FILE),
        compose.as_bytes(),
        false,
    )?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(instance_path, fs::Permissions::from_mode(0o700))
            .map_err(|error| AppError::io(instance_path, error))?;
    }
    Ok(())
}

pub fn read_credentials(instance_path: &Path) -> AppResult<Credentials> {
    storage::read_json(&instance_path.join(CREDENTIALS_FILE))
}

pub fn compose_yaml(config: &InstanceConfig) -> String {
    format!(
        r#"name: {project}
services:
  windows:
    image: {image}
    container_name: {container}
    restart: unless-stopped
    stop_grace_period: 2m
    environment:
      VERSION: "11"
      CPU_CORES: "${{CPU_CORES}}"
      RAM_SIZE: "${{RAM_SIZE}}"
      DISK_SIZE: "${{DISK_SIZE}}"
      LANGUAGE: "English"
      REGION: "en-US"
      KEYBOARD: "en-US"
      MANUAL: "N"
      VERIFY: "Y"
      RAM_CHECK: "Y"
      ALLOCATE: "N"
      BALLOONING: "N"
      PROTECT: "${{PROTECT}}"
    env_file:
      - ./credentials.env
    cap_add:
      - NET_ADMIN
    devices:
      - /dev/kvm
      - /dev/net/tun
    ports:
      - "${{BIND_ADDRESS}}:${{WEB_PORT}}:8006"
      - "${{BIND_ADDRESS}}:${{RDP_PORT}}:3389/tcp"
      - "${{BIND_ADDRESS}}:${{RDP_PORT}}:3389/udp"
    volumes:
      - ./windows:/storage
      - ./media/windows.iso:/boot.iso:ro
      - ./oem:/oem:ro
"#,
        project = config.compose_project,
        image = DOCKUR_IMAGE,
        container = config.container_name,
    )
}

/// Rewrites only the Compose topology for dispatcher mode. Credentials and media stay
/// inside the instance directory; no guest port is published on the Linux host.
#[cfg(any(feature = "server", test))]
#[cfg_attr(not(feature = "server"), allow(dead_code))]
pub fn write_dispatcher_runtime_files(
    instance_path: &Path,
    config: &InstanceConfig,
) -> AppResult<()> {
    let compose = dispatcher_compose_yaml(config);
    atomic_write(
        &instance_path.join(storage::COMPOSE_FILE),
        compose.as_bytes(),
        false,
    )
}

#[cfg(any(feature = "server", test))]
#[cfg_attr(not(feature = "server"), allow(dead_code))]
pub fn dispatcher_relay_host(config: &InstanceConfig, protocol: &str) -> AppResult<String> {
    if !matches!(protocol, "rdp" | "vnc") {
        return Err(AppError::Validation(
            "desktop protocol must be rdp or vnc".into(),
        ));
    }
    Ok(format!("{}-{protocol}", config.compose_project))
}

#[cfg(any(feature = "server", test))]
pub fn dispatcher_compose_yaml(config: &InstanceConfig) -> String {
    let short = config.id.split('-').next().unwrap_or("instance");
    let bridge_prefix = safe_runtime_identifier("WINDOCKER_BRIDGE_PREFIX", "wd", 4);
    let bridge_name = format!(
        "{}{}",
        bridge_prefix,
        short
            .chars()
            .take(15_usize.saturating_sub(bridge_prefix.len()))
            .collect::<String>()
    );
    let stream_network =
        safe_runtime_identifier("WINDOCKER_STREAM_NETWORK", "windocker-stream", 63);
    let vm_network = format!("{}-vm", config.compose_project);
    let rdp_relay = format!("{}-rdp", config.compose_project);
    let vnc_relay = format!("{}-vnc", config.compose_project);
    let provisioning_mounts = if config.provisioning_finalized {
        String::new()
    } else {
        "      - ./media/windows.iso:/boot.iso:ro\n      - ./oem:/oem:ro\n".into()
    };
    format!(
        r#"name: {project}
services:
  windows:
    image: {image}
    container_name: {container}
    restart: "no"
    stop_grace_period: 2m
    environment:
      VERSION: "11"
      CPU_CORES: "${{CPU_CORES}}"
      RAM_SIZE: "${{RAM_SIZE}}"
      DISK_SIZE: "${{DISK_SIZE}}"
      LANGUAGE: "English"
      REGION: "en-US"
      KEYBOARD: "en-US"
      MANUAL: "N"
      VERIFY: "Y"
      RAM_CHECK: "Y"
      ALLOCATE: "N"
      BALLOONING: "N"
      PROTECT: "N"
    env_file:
      - ./credentials.env
    cap_add:
      - NET_ADMIN
    devices:
      - /dev/kvm
      - /dev/net/tun
    security_opt:
      - no-new-privileges:true
    networks:
      vm:
    volumes:
      - ./windows:/storage
{provisioning_mounts}
    labels:
      com.windocker.managed: "true"
      com.windocker.instance: "{instance_id}"
      com.windocker.role: "guest"

  rdp-relay:
    image: alpine/socat:1.8.0.3@sha256:beb4a68d9e4fe6b0f21ea774a0fde6c31f580dde6368939ed70100c5385b015e
    container_name: {rdp_relay}
    restart: "no"
    command: ["tcp-listen:3389,fork,reuseaddr", "tcp-connect:windows:3389"]
    depends_on:
      - windows
    read_only: true
    cap_drop:
      - ALL
    security_opt:
      - no-new-privileges:true
    networks:
      vm:
      stream:
    labels:
      com.windocker.managed: "true"
      com.windocker.instance: "{instance_id}"
      com.windocker.role: "rdp-relay"

  vnc-relay:
    image: alpine/socat:1.8.0.3@sha256:beb4a68d9e4fe6b0f21ea774a0fde6c31f580dde6368939ed70100c5385b015e
    container_name: {vnc_relay}
    restart: "no"
    command: ["tcp-listen:5900,fork,reuseaddr", "tcp-connect:windows:5900"]
    depends_on:
      - windows
    read_only: true
    cap_drop:
      - ALL
    security_opt:
      - no-new-privileges:true
    networks:
      vm:
      stream:
    labels:
      com.windocker.managed: "true"
      com.windocker.instance: "{instance_id}"
      com.windocker.role: "vnc-relay"

networks:
  vm:
    name: {vm_network}
    driver: bridge
    driver_opts:
      com.docker.network.bridge.name: {bridge_name}
    enable_ipv6: false
    labels:
      com.windocker.managed: "true"
      com.windocker.instance: "{instance_id}"
      com.windocker.role: "guest-egress"
  stream:
    name: {stream_network}
    external: true
"#,
        project = config.compose_project,
        image = DOCKUR_IMAGE,
        container = config.container_name,
        instance_id = config.id,
        provisioning_mounts = provisioning_mounts,
        stream_network = stream_network,
    )
}

#[cfg_attr(not(feature = "server"), allow(dead_code))]
pub fn dispatcher_runtime_prefix() -> String {
    safe_runtime_identifier("WINDOCKER_RUNTIME_PREFIX", "windocker", 40)
}

#[cfg_attr(not(feature = "server"), allow(dead_code))]
fn safe_runtime_identifier(variable: &str, default: &str, max_length: usize) -> String {
    std::env::var(variable)
        .ok()
        .filter(|value| {
            !value.is_empty()
                && value.len() <= max_length
                && value
                    .chars()
                    .next()
                    .is_some_and(|character| character.is_ascii_alphanumeric())
                && value.chars().all(|character| {
                    character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.')
                })
        })
        .unwrap_or_else(|| default.into())
}

pub fn runtime_state(_instance_path: &Path, config: &InstanceConfig) -> (RuntimeState, String) {
    let output = Command::new("docker")
        .args([
            "container",
            "inspect",
            "--format",
            "{{.State.Status}}|{{if .State.Health}}{{.State.Health.Status}}{{end}}",
            &config.container_name,
        ])
        .output();

    match output {
        Ok(output) if output.status.success() => {
            let value = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let status = value.split('|').next().unwrap_or_default();
            let state = match status {
                "running" | "restarting" => RuntimeState::Running,
                "paused" => RuntimeState::Paused,
                "created" | "exited" | "dead" | "removing" => RuntimeState::Stopped,
                _ => RuntimeState::Error,
            };
            (
                state,
                if value.is_empty() {
                    status.into()
                } else {
                    value
                },
            )
        }
        Ok(output) => {
            let error = combined_output(&output);
            if is_missing_object_error(&error) {
                (
                    RuntimeState::Stopped,
                    "Container has not been created".into(),
                )
            } else {
                (RuntimeState::Error, error)
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            (RuntimeState::Missing, "Docker CLI is not installed".into())
        }
        Err(error) => (
            RuntimeState::Error,
            format!("Could not inspect Docker: {error}"),
        ),
    }
}

/// Returns the current container start time. Callers should first confirm that the
/// runtime is running because Docker retains the last start timestamp after a stop.
#[cfg(any(feature = "server", test))]
#[cfg_attr(not(feature = "server"), allow(dead_code))]
pub fn runtime_started_at(config: &InstanceConfig) -> AppResult<Option<DateTime<Utc>>> {
    let output = Command::new("docker")
        .args([
            "container",
            "inspect",
            "--format",
            "{{.State.StartedAt}}",
            &config.container_name,
        ])
        .output()
        .map_err(|error| AppError::Docker(format!("could not inspect VM start time: {error}")))?;
    if !output.status.success() {
        let detail = combined_output(&output);
        if is_missing_object_error(&detail) {
            return Ok(None);
        }
        return Err(AppError::Docker(format!(
            "could not inspect VM start time: {detail}"
        )));
    }
    parse_started_at(String::from_utf8_lossy(&output.stdout).trim())
}

#[cfg(any(feature = "server", test))]
fn parse_started_at(value: &str) -> AppResult<Option<DateTime<Utc>>> {
    if value.is_empty() || value.starts_with("0001-01-01") {
        return Ok(None);
    }
    DateTime::parse_from_rfc3339(value)
        .map(|timestamp| Some(timestamp.with_timezone(&Utc)))
        .map_err(|_| AppError::Config("Docker returned an invalid VM start timestamp".into()))
}

pub fn start(instance_path: &Path, config: &InstanceConfig) -> AppResult<InstanceEventResult> {
    ensure_runtime_ready(
        instance_path
            .parent()
            .ok_or_else(|| AppError::Config("instance has no parent directory".into()))?,
    )?;
    run_compose(instance_path, config, &["up", "-d"])?;
    Ok(event_result(instance_path, config))
}

pub fn stop(instance_path: &Path, config: &InstanceConfig) -> AppResult<InstanceEventResult> {
    let (state, _) = runtime_state(instance_path, config);
    if state == RuntimeState::Missing {
        return Err(AppError::Docker("Docker CLI is not installed".into()));
    }
    if state == RuntimeState::Stopped {
        return Ok(InstanceEventResult {
            instance_id: config.id.clone(),
            state,
            detail: "Already stopped; disk contents are preserved".into(),
        });
    }
    run_compose(instance_path, config, &["down", "--remove-orphans"])?;
    Ok(InstanceEventResult {
        instance_id: config.id.clone(),
        state: RuntimeState::Stopped,
        detail: "Stopped; disk contents are preserved".into(),
    })
}

pub fn restart(instance_path: &Path, config: &InstanceConfig) -> AppResult<InstanceEventResult> {
    run_compose(instance_path, config, &["restart"])?;
    Ok(event_result(instance_path, config))
}

pub fn pause(instance_path: &Path, config: &InstanceConfig) -> AppResult<InstanceEventResult> {
    run_compose(instance_path, config, &["pause"])?;
    Ok(event_result(instance_path, config))
}

pub fn resume(instance_path: &Path, config: &InstanceConfig) -> AppResult<InstanceEventResult> {
    run_compose(instance_path, config, &["unpause"])?;
    Ok(event_result(instance_path, config))
}

pub fn pull_image() -> AppResult<String> {
    let output = Command::new("docker")
        .args(["pull", DOCKUR_IMAGE])
        .output()
        .map_err(|error| AppError::Command(format!("could not start docker pull: {error}")))?;
    if !output.status.success() {
        return Err(AppError::Docker(combined_output(&output)));
    }
    Ok(combined_output(&output))
}

pub fn compose_config_valid(instance_path: &Path, config: &InstanceConfig) -> AppResult<()> {
    run_compose(instance_path, config, &["config", "--quiet"]).map(|_| ())
}

pub fn container_logs(instance_path: &Path, config: &InstanceConfig, lines: usize) -> String {
    run_compose(
        instance_path,
        config,
        &[
            "logs",
            "--no-color",
            "--tail",
            &lines.clamp(10, 2000).to_string(),
        ],
    )
    .unwrap_or_else(|error| error.to_string())
}

pub fn run_compose(
    instance_path: &Path,
    config: &InstanceConfig,
    action: &[&str],
) -> AppResult<String> {
    let compose_file = instance_path.join(storage::COMPOSE_FILE);
    let mut command = Command::new("docker");
    command
        .arg("compose")
        .arg("--project-directory")
        .arg(instance_path)
        .arg("-f")
        .arg(&compose_file)
        .arg("-p")
        .arg(&config.compose_project)
        .args(action);
    let output = command
        .output()
        .map_err(|error| AppError::Command(format!("could not start Docker Compose: {error}")))?;
    if !output.status.success() {
        return Err(AppError::Docker(combined_output(&output)));
    }
    Ok(combined_output(&output))
}

pub fn event_result(instance_path: &Path, config: &InstanceConfig) -> InstanceEventResult {
    let (state, detail) = runtime_state(instance_path, config);
    InstanceEventResult {
        instance_id: config.id.clone(),
        state,
        detail,
    }
}

pub fn console_host(config: &InstanceConfig) -> String {
    if config.bind_address == "0.0.0.0" {
        "127.0.0.1".into()
    } else {
        config.bind_address.clone()
    }
}

pub fn validate_port(bind_address: &str, port: u16, udp_too: bool) -> AppResult<()> {
    if port < 1024 {
        return Err(AppError::Validation(
            "host ports below 1024 are not supported".into(),
        ));
    }
    let listener = TcpListener::bind((bind_address, port)).map_err(|_| {
        AppError::Validation(format!(
            "TCP port {port} is already in use on {bind_address}"
        ))
    })?;
    if udp_too {
        let socket = UdpSocket::bind((bind_address, port)).map_err(|_| {
            AppError::Validation(format!(
                "UDP port {port} is already in use on {bind_address}"
            ))
        })?;
        drop(socket);
    }
    drop(listener);
    Ok(())
}

fn validate_secret(value: &str, field: &str) -> AppResult<()> {
    if value.is_empty()
        || value.len() > 256
        || value
            .chars()
            .any(|character| matches!(character, '\n' | '\r' | '\0'))
    {
        return Err(AppError::Validation(format!(
            "{field} must contain 1-256 characters and cannot contain line breaks"
        )));
    }
    Ok(())
}

fn dotenv_value(value: &str) -> String {
    let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

fn combined_output(output: &Output) -> String {
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    match (stdout.is_empty(), stderr.is_empty()) {
        (false, false) => format!("{stdout}\n{stderr}"),
        (false, true) => stdout,
        (true, false) => stderr,
        (true, true) => format!("process exited with {}", output.status),
    }
}

fn is_missing_object_error(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    error.contains("no such object")
        || error.contains("no such container")
        || error.contains("not found")
}

fn host_memory_bytes() -> u64 {
    let mut contents = String::new();
    if std::fs::File::open("/proc/meminfo")
        .and_then(|mut file| file.read_to_string(&mut contents))
        .is_ok()
    {
        if let Some(kib) = contents
            .lines()
            .find(|line| line.starts_with("MemTotal:"))
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|value| value.parse::<u64>().ok())
        {
            return kib.saturating_mul(1024);
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{PayloadKind, PayloadManifest, SCHEMA_VERSION};
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn compose_has_only_owned_read_only_oem_payload() {
        let config = test_config();
        let yaml = compose_yaml(&config);
        assert!(yaml.contains("./oem:/oem:ro"));
        assert!(yaml.contains("./media/windows.iso:/boot.iso:ro"));
        assert!(!yaml.contains("/shared"));
        assert!(!yaml.contains("install.bat"));
    }

    #[test]
    fn dispatcher_topology_publishes_no_guest_ports_and_uses_reduced_relays() {
        let config = test_config();
        let yaml = dispatcher_compose_yaml(&config);
        assert!(!yaml.contains("\n    ports:"));
        assert!(yaml.contains("restart: \"no\""));
        assert!(yaml.contains("name: windocker-stream"));
        assert!(yaml.contains("cap_drop:\n      - ALL"));
        assert!(yaml.contains("com.windocker.role: \"guest\""));
        assert!(yaml.contains("enable_ipv6: false"));
    }

    #[test]
    fn credentials_are_private_and_not_written_to_compose_yaml() {
        let directory = tempfile::tempdir().unwrap();
        let config = test_config();
        let credentials = Credentials {
            windows_password: "Windows-$ecret".into(),
            web_password: "Browser-$ecret".into(),
        };
        write_runtime_files(directory.path(), &config, &credentials).unwrap();
        let yaml = fs::read_to_string(directory.path().join(storage::COMPOSE_FILE)).unwrap();
        assert!(!yaml.contains("Windows-$ecret"));
        assert!(!yaml.contains("Browser-$ecret"));
        assert!(yaml.contains("./credentials.env"));
        #[cfg(unix)]
        for filename in [storage::ENV_FILE, CREDENTIALS_FILE, CREDENTIALS_ENV_FILE] {
            let mode = fs::metadata(directory.path().join(filename))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "{filename} should be private");
        }
    }

    #[test]
    fn non_local_bind_requires_real_lan_address() {
        assert_eq!(
            resolve_bind_address(&NetworkMode::Local, Some("192.0.2.1")).unwrap(),
            "127.0.0.1"
        );
        assert_eq!(
            resolve_bind_address(&NetworkMode::AllInterfaces, None).unwrap(),
            "0.0.0.0"
        );
        assert!(resolve_bind_address(&NetworkMode::Lan, Some("127.0.0.1")).is_err());
    }

    #[test]
    fn generated_compose_is_valid_and_preserves_special_password_characters() {
        let compose_available = Command::new("docker")
            .args(["compose", "version"])
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false);
        if !compose_available {
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let config = test_config();
        let credentials = Credentials {
            windows_password: "Win-$-quote-\"-slash-\\".into(),
            web_password: "Web-$-quote-\"-slash-\\".into(),
        };
        write_runtime_files(directory.path(), &config, &credentials).unwrap();
        let output = Command::new("docker")
            .arg("compose")
            .arg("--project-directory")
            .arg(directory.path())
            .arg("-f")
            .arg(directory.path().join(storage::COMPOSE_FILE))
            .args(["config", "--format", "json"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let document: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let environment = &document["services"]["windows"]["environment"];
        // `docker compose config` escapes a literal dollar as `$$` in its rendered
        // model; the engine receives the original single-dollar value.
        assert_eq!(
            environment["PASSWORD"],
            credentials.windows_password.replace('$', "$$")
        );
        assert_eq!(
            environment["PASS"],
            credentials.web_password.replace('$', "$$")
        );
        let raw_env = fs::read_to_string(directory.path().join(CREDENTIALS_ENV_FILE)).unwrap();
        assert!(raw_env.contains("Win-$-quote"));
        assert!(!raw_env.contains("Win-$$-quote"));
    }

    #[test]
    fn missing_container_errors_are_case_insensitive() {
        for message in [
            "Error: No such object: windocker-test",
            "error: no such object: windocker-test",
            "Error response from daemon: No such container: windocker-test",
            "container windocker-test not found",
        ] {
            assert!(is_missing_object_error(message), "{message}");
        }
        assert!(!is_missing_object_error(
            "permission denied while trying to connect to the docker API"
        ));
    }

    #[test]
    fn parses_docker_start_timestamps_and_empty_state() {
        assert!(parse_started_at("0001-01-01T00:00:00Z").unwrap().is_none());
        let parsed = parse_started_at("2026-07-19T14:15:16.123456789Z")
            .unwrap()
            .unwrap();
        assert_eq!(parsed.to_rfc3339(), "2026-07-19T14:15:16.123456789+00:00");
    }

    fn test_config() -> InstanceConfig {
        InstanceConfig {
            schema_version: SCHEMA_VERSION,
            id: "id".into(),
            name: "Test".into(),
            description: String::new(),
            created_at: String::new(),
            updated_at: String::new(),
            image: DOCKUR_IMAGE.into(),
            compose_project: "windocker-test".into(),
            container_name: "windocker-test".into(),
            disk_gb: 64,
            ram_gb: 4,
            cpu_cores: 2,
            username: "Docker".into(),
            network_mode: NetworkMode::Local,
            bind_address: "127.0.0.1".into(),
            web_port: 8006,
            rdp_port: 3389,
            web_protected: false,
            iso_filename: "windows.iso".into(),
            iso_bytes: 1,
            iso_sha256: "hash".into(),
            payload: PayloadManifest {
                kind: PayloadKind::None,
                source_name: None,
                file_count: 0,
                total_bytes: 0,
                sha256: None,
            },
            windows_edition: "Windows 11 Pro".into(),
            provisioning_finalized: false,
            iso_media_id: None,
            package_media_id: None,
        }
    }
}
