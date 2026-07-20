use crate::{
    docker::{self, Credentials},
    error::{AppError, AppResult},
    models::{
        CreateInstanceRequest, DiagnosticReport, InstanceConfig, InstanceEventResult,
        InstanceSummary, NetworkMode, RuntimeState, UpdateInstanceRequest, DEFAULT_DISK_GB,
        DOCKUR_IMAGE, MAX_DISK_GB, MIN_DISK_GB, SCHEMA_VERSION,
    },
    snapshots, storage,
};
use chrono::Utc;
use std::{fs, path::Path};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct EngineProgress {
    pub phase: String,
    pub current: u64,
    pub total: u64,
    pub message: String,
}

pub fn list_instances(root: &Path) -> AppResult<Vec<InstanceSummary>> {
    storage::ensure_root(root)?;
    let mut instances = Vec::new();
    for entry in fs::read_dir(root).map_err(|error| AppError::io(root, error))? {
        let entry = entry.map_err(|error| AppError::io(root, error))?;
        let path = entry.path();
        if !path.is_dir() || !path.join(storage::CONFIG_FILE).is_file() {
            continue;
        }
        let config = storage::read_instance(&path)?;
        instances.push(summarize(&path, config)?);
    }
    instances.sort_by(|left, right| right.config.updated_at.cmp(&left.config.updated_at));
    Ok(instances)
}

pub fn get_instance(root: &Path, instance_id: &str) -> AppResult<InstanceSummary> {
    let path = storage::instance_path(root, instance_id)?;
    let config = storage::read_instance(&path)?;
    summarize(&path, config)
}

pub fn summarize(path: &Path, config: InstanceConfig) -> AppResult<InstanceSummary> {
    let (runtime_state, runtime_detail) = docker::runtime_state(path, &config);
    let snapshot_count = snapshots::list(path)?.len();
    let host = docker::console_host(&config);
    Ok(InstanceSummary {
        console_url: format!("http://{host}:{}", config.web_port),
        rdp_address: format!("{host}:{}", config.rdp_port),
        disk_bytes_used: storage::allocated_directory_size(&path.join("windows")),
        snapshot_count,
        runtime_state,
        runtime_detail,
        config,
    })
}

pub fn create_instance<F>(
    root: &Path,
    request: CreateInstanceRequest,
    dispatcher_mode: bool,
    mut progress: F,
) -> AppResult<InstanceSummary>
where
    F: FnMut(EngineProgress),
{
    storage::ensure_root(root)?;
    let _library_lock = storage::lock_library(root)?;
    validate_resources(root, request.disk_gb, request.ram_gb, request.cpu_cores)?;
    let name = storage::validate_display_name(&request.name, "instance name")?;
    storage::validate_windows_identity(&request.username)?;
    ensure_unique_name(root, &name, None)?;

    let bind_address =
        docker::resolve_bind_address(&request.network_mode, request.bind_address.as_deref())?;
    let (web_port, rdp_port) = allocate_ports(
        root,
        &bind_address,
        request.web_port,
        request.rdp_port,
        None,
    )?;
    let web_protected = request.network_mode != NetworkMode::Local
        || request
            .web_password
            .as_ref()
            .is_some_and(|value| !value.is_empty());
    let web_password = request.web_password.clone().unwrap_or_default();
    if request.network_mode != NetworkMode::Local && web_password.len() < 8 {
        return Err(AppError::Validation(
            "LAN access requires a web console password of at least 8 characters".into(),
        ));
    }

    let id = Uuid::new_v4().to_string();
    let short_id = id.split('-').next().unwrap_or("instance");
    let runtime_prefix = if dispatcher_mode {
        docker::dispatcher_runtime_prefix()
    } else {
        "windocker".into()
    };
    let staging = root.join(format!(".creating-{id}"));
    let destination = root.join(&id);
    fs::create_dir(&staging).map_err(|error| AppError::io(&staging, error))?;

    let creation = (|| {
        let imported = storage::import_sources(
            &request,
            &staging,
            root,
            |phase, current, total, message| {
                progress(EngineProgress {
                    phase: phase.to_string(),
                    current,
                    total,
                    message: message.to_string(),
                });
            },
        )?;
        let timestamp = Utc::now().to_rfc3339();
        let config = InstanceConfig {
            schema_version: SCHEMA_VERSION,
            id: id.clone(),
            name,
            description: request.description.trim().chars().take(500).collect(),
            created_at: timestamp.clone(),
            updated_at: timestamp,
            image: DOCKUR_IMAGE.into(),
            compose_project: format!("{runtime_prefix}-{short_id}"),
            container_name: format!("{runtime_prefix}-{short_id}"),
            disk_gb: request.disk_gb,
            ram_gb: request.ram_gb,
            cpu_cores: request.cpu_cores,
            username: request.username,
            network_mode: request.network_mode,
            bind_address,
            web_port,
            rdp_port,
            web_protected,
            iso_filename: imported.iso_filename,
            iso_bytes: imported.iso_bytes,
            iso_sha256: imported.iso_sha256,
            payload: imported.payload,
            windows_edition: "Windows 11 Pro".into(),
            provisioning_finalized: false,
            iso_media_id: request.iso_media_id,
            package_media_id: request.package_media_id,
        };
        let credentials = Credentials {
            windows_password: request.windows_password,
            web_password,
        };
        docker::write_runtime_files(&staging, &config, &credentials)?;
        if dispatcher_mode {
            docker::write_dispatcher_runtime_files(&staging, &config)?;
        }
        storage::write_instance(&staging, &config)?;

        if staging.join("oem/install.bat").exists() || staging.join("oem/install.ps1").exists() {
            return Err(AppError::Config(
                "unexpected automatic installation script in OEM directory".into(),
            ));
        }

        progress(EngineProgress {
            phase: "committing".into(),
            current: 1,
            total: 1,
            message: "Finalizing instance".into(),
        });
        fs::rename(&staging, &destination).map_err(|error| AppError::io(&destination, error))?;
        for warning in storage::perform_move_cleanup(&imported.cleanup_after_commit) {
            progress(EngineProgress {
                phase: "warning".into(),
                current: 1,
                total: 1,
                message: warning,
            });
        }
        let _ = storage::append_audit(
            &destination,
            "created",
            "Instance media imported and configuration committed",
        );
        summarize(&destination, config)
    })();
    if creation.is_err() && staging.exists() {
        let _ = fs::remove_dir_all(&staging);
    }
    creation
}

pub fn update_instance(
    root: &Path,
    request: UpdateInstanceRequest,
    dispatcher_mode: bool,
) -> AppResult<InstanceSummary> {
    let path = storage::instance_path(root, &request.instance_id)?;
    let _instance_lock = storage::lock_instance(&path)?;
    let mut config = storage::read_instance(&path)?;
    let (runtime, detail) = docker::runtime_state(&path, &config);
    if matches!(runtime, RuntimeState::Running | RuntimeState::Paused) {
        return Err(AppError::InvalidState(format!(
            "{detail}; stop it before changing resources or networking"
        )));
    }
    validate_resources(root, request.disk_gb, request.ram_gb, request.cpu_cores)?;
    if request.disk_gb < config.disk_gb {
        return Err(AppError::Validation(format!(
            "virtual disks cannot be shrunk; choose at least {} GB",
            config.disk_gb
        )));
    }
    let name = storage::validate_display_name(&request.name, "instance name")?;
    ensure_unique_name(root, &name, Some(&config.id))?;
    let bind_address =
        docker::resolve_bind_address(&request.network_mode, request.bind_address.as_deref())?;
    let (web_port, rdp_port) = allocate_ports(
        root,
        &bind_address,
        Some(request.web_port),
        Some(request.rdp_port),
        Some(&config.id),
    )?;
    let mut credentials = docker::read_credentials(&path)?;
    if let Some(password) = request.web_password {
        if !password.is_empty() {
            credentials.web_password = password;
        }
    }
    let web_protected =
        request.network_mode != NetworkMode::Local || !credentials.web_password.is_empty();
    if request.network_mode != NetworkMode::Local && credentials.web_password.len() < 8 {
        return Err(AppError::Validation(
            "LAN access requires a web console password of at least 8 characters".into(),
        ));
    }

    config.name = name;
    config.description = request.description.trim().chars().take(500).collect();
    config.disk_gb = request.disk_gb;
    config.ram_gb = request.ram_gb;
    config.cpu_cores = request.cpu_cores;
    config.network_mode = request.network_mode;
    config.bind_address = bind_address;
    config.web_port = web_port;
    config.rdp_port = rdp_port;
    config.web_protected = web_protected;
    config.updated_at = Utc::now().to_rfc3339();
    docker::write_runtime_files(&path, &config, &credentials)?;
    if dispatcher_mode {
        docker::write_dispatcher_runtime_files(&path, &config)?;
    }
    storage::write_instance(&path, &config)?;
    let _ = storage::append_audit(&path, "settings", "Instance settings updated");
    summarize(&path, config)
}

pub fn finalize_provisioning(root: &Path, instance_id: &str) -> AppResult<InstanceSummary> {
    let path = storage::instance_path(root, instance_id)?;
    let _instance_lock = storage::lock_instance(&path)?;
    let mut config = storage::read_instance(&path)?;
    let (runtime, detail) = docker::runtime_state(&path, &config);
    if runtime != RuntimeState::Stopped {
        return Err(AppError::InvalidState(format!(
            "{detail}; stop the VM before finalizing installation media"
        )));
    }
    if config.payload.kind != crate::models::PayloadKind::File {
        return Err(AppError::Validation(
            "the selected application package was not staged for this VM".into(),
        ));
    }

    let package_name = config.payload.source_name.as_deref().ok_or_else(|| {
        AppError::Validation("the staged application package filename is missing".into())
    })?;
    let package_name_path = Path::new(package_name);
    if package_name_path
        .file_name()
        .and_then(|value| value.to_str())
        != Some(package_name)
    {
        return Err(AppError::Validation(
            "the staged application package filename is unsafe".into(),
        ));
    }
    let package_path = path.join("oem/Payload").join(package_name);
    let package_metadata =
        fs::symlink_metadata(&package_path).map_err(|error| AppError::io(&package_path, error))?;
    if !package_metadata.file_type().is_file() {
        return Err(AppError::Validation(
            "the staged application package is not a regular file".into(),
        ));
    }
    if package_metadata.len() != config.payload.total_bytes {
        return Err(AppError::Validation(
            "the staged application package size no longer matches its import manifest".into(),
        ));
    }
    if let Some(expected_hash) = config.payload.sha256.as_deref() {
        let actual_hash = storage::hash_file(&package_path, |_| {})?;
        if actual_hash != expected_hash {
            return Err(AppError::Validation(
                "the staged application package no longer matches its import manifest".into(),
            ));
        }
    }

    config.provisioning_finalized = true;
    config.updated_at = Utc::now().to_rfc3339();
    // Rewriting the finalized topology and removing the ISO are deliberately
    // idempotent. If a later database update fails, the administrator can retry
    // finalization without recreating or weakening the protected baseline.
    docker::write_dispatcher_runtime_files(&path, &config)?;
    storage::write_instance(&path, &config)?;
    let iso_link = path.join("media/windows.iso");
    match fs::symlink_metadata(&iso_link) {
        Ok(_) => fs::remove_file(&iso_link).map_err(|error| AppError::io(&iso_link, error))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(AppError::io(&iso_link, error)),
    }
    let _ = storage::append_audit(
        &path,
        "provisioning-finalized",
        "Installation ISO and one-time OEM mount removed from the runtime",
    );
    summarize(&path, config)
}

pub fn lifecycle(
    root: &Path,
    instance_id: &str,
    action: &str,
    dispatcher_mode: bool,
) -> AppResult<InstanceEventResult> {
    let path = storage::instance_path(root, instance_id)?;
    let _instance_lock = storage::lock_instance(&path)?;
    let config = storage::read_instance(&path)?;
    if dispatcher_mode && matches!(action, "start" | "restart") {
        docker::write_dispatcher_runtime_files(&path, &config)?;
    }
    let result = match action {
        "start" => docker::start(&path, &config),
        "stop" => docker::stop(&path, &config),
        // Dispatcher Compose topology is security-sensitive. A plain Compose
        // restart does not apply changed networks, mounts, labels, or relays, so
        // recreate the project whenever the server-side Restart control is used.
        "restart" if dispatcher_mode => {
            docker::stop(&path, &config)?;
            docker::start(&path, &config)
        }
        "restart" => docker::restart(&path, &config),
        "pause" => docker::pause(&path, &config),
        "resume" => docker::resume(&path, &config),
        _ => Err(AppError::Validation("unknown lifecycle action".into())),
    };
    let _ = storage::append_audit(
        &path,
        action,
        &result
            .as_ref()
            .map(|value| format!("Runtime state: {:?}", value.state))
            .unwrap_or_else(|error| format!("Failed: {error}")),
    );
    result
}

pub fn delete_instance(root: &Path, instance_id: &str) -> AppResult<()> {
    let _library_lock = storage::lock_library(root)?;
    let path = storage::instance_path(root, instance_id)?;
    let _instance_lock = storage::lock_instance(&path)?;
    let config = storage::read_instance(&path)?;
    let (runtime, _) = docker::runtime_state(&path, &config);
    if runtime != RuntimeState::Stopped {
        return Err(AppError::InvalidState(
            "not confirmed stopped; stop the instance before deleting it".into(),
        ));
    }
    let trash = root.join(".trash").join(format!(
        "{}-{}",
        instance_id,
        Utc::now().format("%Y%m%dT%H%M%SZ")
    ));
    fs::create_dir_all(root.join(".trash"))
        .map_err(|error| AppError::io(root.join(".trash"), error))?;
    fs::rename(&path, &trash).map_err(|error| AppError::io(&path, error))?;
    fs::remove_dir_all(&trash).map_err(|error| AppError::io(&trash, error))?;
    Ok(())
}

pub fn diagnostics(root: &Path, instance_id: Option<String>) -> AppResult<DiagnosticReport> {
    let host = docker::host_info(root);
    let mut report = DiagnosticReport {
        generated_at: Utc::now().to_rfc3339(),
        host,
        instance_id: instance_id.clone(),
        compose_config_valid: None,
        compose_output: None,
        container_logs: None,
        operation_log: None,
        notes: Vec::new(),
    };
    if !report.host.kvm_available {
        report
            .notes
            .push("KVM is unavailable; enable virtualization and grant access to /dev/kvm.".into());
    }
    if !report.host.docker_accessible {
        report.notes.push(report.host.docker_detail.clone());
    }
    if let Some(id) = instance_id {
        let path = storage::instance_path(root, &id)?;
        let config = storage::read_instance(&path)?;
        match docker::compose_config_valid(&path, &config) {
            Ok(()) => {
                report.compose_config_valid = Some(true);
                report.compose_output = Some("Compose configuration is valid".into());
            }
            Err(error) => {
                report.compose_config_valid = Some(false);
                report.compose_output = Some(error.to_string());
            }
        }
        report.container_logs = Some(docker::container_logs(&path, &config, 300));
    }
    Ok(report)
}

fn validate_resources(root: &Path, disk_gb: u16, ram_gb: u16, cpu_cores: u16) -> AppResult<()> {
    if !(MIN_DISK_GB..=MAX_DISK_GB).contains(&disk_gb) {
        return Err(AppError::Validation(format!(
            "disk size must be between {MIN_DISK_GB} and {MAX_DISK_GB} GB (default {DEFAULT_DISK_GB} GB)"
        )));
    }
    if !(2..=128).contains(&ram_gb) {
        return Err(AppError::Validation(
            "RAM must be between 2 and 128 GB".into(),
        ));
    }
    if !(1..=128).contains(&cpu_cores) {
        return Err(AppError::Validation(
            "CPU allocation must be between 1 and 128 logical processors".into(),
        ));
    }
    let host = docker::host_info(root);
    let host_ram_gb = host.memory_bytes / (1024 * 1024 * 1024);
    if host_ram_gb > 0 && u64::from(ram_gb) > host_ram_gb.saturating_sub(1).max(2) {
        return Err(AppError::Validation(format!(
            "this host has about {host_ram_gb} GB of RAM; leave at least 1 GB for Linux"
        )));
    }
    if host.cpu_threads > 0 && usize::from(cpu_cores) > host.cpu_threads {
        return Err(AppError::Validation(format!(
            "this host exposes only {} logical processors",
            host.cpu_threads
        )));
    }
    const HOST_RESERVE_BYTES: u64 = 100 * 1024 * 1024 * 1024;
    if host.storage_free_bytes < HOST_RESERVE_BYTES {
        return Err(AppError::Validation(
            "the server has less than the required 100 GB host-storage reserve".into(),
        ));
    }
    Ok(())
}

fn ensure_unique_name(root: &Path, name: &str, exclude_id: Option<&str>) -> AppResult<()> {
    for instance in list_instances(root)? {
        if exclude_id == Some(instance.config.id.as_str()) {
            continue;
        }
        if instance.config.name.eq_ignore_ascii_case(name) {
            return Err(AppError::Validation(format!(
                "an instance named “{name}” already exists"
            )));
        }
    }
    Ok(())
}

fn allocate_ports(
    root: &Path,
    bind_address: &str,
    requested_web: Option<u16>,
    requested_rdp: Option<u16>,
    exclude_id: Option<&str>,
) -> AppResult<(u16, u16)> {
    let mut reserved = Vec::<(String, u16)>::new();
    for instance in list_instances(root)? {
        if exclude_id == Some(instance.config.id.as_str()) {
            continue;
        }
        reserved.push((
            instance.config.bind_address.clone(),
            instance.config.web_port,
        ));
        reserved.push((instance.config.bind_address, instance.config.rdp_port));
    }
    let choose = |requested: Option<u16>, start: u16, udp: bool, other: Option<u16>| {
        let candidates: Box<dyn Iterator<Item = u16>> = match requested {
            Some(port) => Box::new(std::iter::once(port)),
            None => Box::new(start.max(1024)..=65535),
        };
        for port in candidates {
            if other == Some(port) {
                continue;
            }
            let conflict = reserved.iter().any(|(reserved_bind, reserved_port)| {
                *reserved_port == port && bind_addresses_overlap(bind_address, reserved_bind)
            });
            if conflict {
                if requested.is_some() {
                    return Err(AppError::Validation(format!(
                        "port {port} is reserved by another managed instance on {bind_address}"
                    )));
                }
                continue;
            }
            match docker::validate_port(bind_address, port, udp) {
                Ok(()) => return Ok(port),
                Err(error) if requested.is_some() => return Err(error),
                Err(_) => continue,
            }
        }
        Err(AppError::Validation(
            "no available host port could be found".into(),
        ))
    };
    let web = choose(requested_web, 8006, false, None)?;
    let rdp = choose(requested_rdp, 3389, true, Some(web))?;
    Ok((web, rdp))
}

fn bind_addresses_overlap(left: &str, right: &str) -> bool {
    left == right || left == "0.0.0.0" || right == "0.0.0.0"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcard_bind_overlaps_every_address() {
        assert!(bind_addresses_overlap("0.0.0.0", "192.168.1.20"));
        assert!(!bind_addresses_overlap("127.0.0.1", "192.168.1.20"));
    }
}
