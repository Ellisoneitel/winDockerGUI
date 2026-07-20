use crate::{
    docker::{self, Credentials},
    error::{command_result, AppError, AppResult},
    models::{
        AbandonedSnapshotPartial, CreateInstanceRequest, CreateSnapshotRequest, DiagnosticReport,
        HostInfo, InstanceConfig, InstanceEventResult, InstanceSummary, NetworkMode,
        OperationProgress, RestoreSnapshotRequest, RuntimeState, SnapshotMetadata,
        UpdateInstanceRequest, DEFAULT_DISK_GB, DOCKUR_IMAGE, MAX_DISK_GB, MIN_DISK_GB,
        SCHEMA_VERSION,
    },
    snapshots, storage,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex},
};
use tauri::{AppHandle, Emitter, State};
use uuid::Uuid;

#[derive(Clone)]
struct AppState {
    instances_root: Arc<Mutex<PathBuf>>,
    operation: Arc<Mutex<()>>,
    instance_operations: Arc<Mutex<HashMap<String, Arc<Mutex<()>>>>>,
    cancellations: Arc<Mutex<HashMap<String, snapshots::CancellationToken>>>,
    settings_file: PathBuf,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Settings {
    instances_root: String,
}

#[tauri::command]
fn get_host_info(state: State<'_, AppState>) -> Result<HostInfo, String> {
    let root = current_root(&state);
    command_result(storage::ensure_root(&root).map(|_| docker::host_info(&root)))
}

#[tauri::command]
fn set_instances_root(path: String, state: State<'_, AppState>) -> Result<HostInfo, String> {
    let _operation = state.operation.lock().unwrap();
    command_result((|| {
        let requested = PathBuf::from(path.trim());
        if requested.as_os_str().is_empty() {
            return Err(AppError::Validation(
                "choose a directory for managed instances".into(),
            ));
        }
        storage::ensure_root(&requested)?;
        let root = requested
            .canonicalize()
            .map_err(|error| AppError::io(&requested, error))?;
        if root.parent().is_none() {
            return Err(AppError::Validation(
                "the filesystem root cannot be used as the instances directory".into(),
            ));
        }
        let settings = Settings {
            instances_root: root.to_string_lossy().to_string(),
        };
        storage::atomic_json(&state.settings_file, &settings)?;
        *state.instances_root.lock().unwrap() = root.clone();
        Ok(docker::host_info(&root))
    })())
}

#[tauri::command]
fn list_instances(state: State<'_, AppState>) -> Result<Vec<InstanceSummary>, String> {
    command_result(list_instance_summaries(&current_root(&state)))
}

#[tauri::command]
async fn create_instance(
    request: CreateInstanceRequest,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<InstanceSummary, String> {
    let state = state.inner().clone();
    run_blocking(move || {
        let _operation = state.operation.lock().unwrap();
        let root = current_root_inner(&state);
        let _library_lock = command_result(storage::lock_library(&root))?;
        command_result(create_instance_impl(&root, request, &app))
    })
    .await
}

#[tauri::command]
fn update_instance(
    request: UpdateInstanceRequest,
    state: State<'_, AppState>,
) -> Result<InstanceSummary, String> {
    let _operation = state.operation.lock().unwrap();
    let root = current_root(&state);
    let _library_lock = command_result(storage::lock_library(&root))?;
    let instance_operation = instance_operation(state.inner(), &request.instance_id);
    let _instance_operation = instance_operation.lock().unwrap();
    let path = command_result(storage::instance_path(&root, &request.instance_id))?;
    let _instance_lock = command_result(storage::lock_instance(&path))?;
    command_result(update_instance_impl(&root, request))
}

#[tauri::command]
async fn delete_instance(
    instance_id: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let state = state.inner().clone();
    run_blocking(move || {
        let _operation = state.operation.lock().unwrap();
        let instance_operation = instance_operation(&state, &instance_id);
        let _instance_operation = instance_operation.lock().unwrap();
        let root = current_root_inner(&state);
        let _library_lock = command_result(storage::lock_library(&root))?;
        command_result((|| {
            let path = storage::instance_path(&root, &instance_id)?;
            let _instance_lock = storage::lock_instance(&path)?;
            let config = storage::read_instance(&path)?;
            let (runtime, _) = docker::runtime_state(&path, &config);
            if runtime != RuntimeState::Stopped {
                return Err(AppError::InvalidState(
                    "not confirmed stopped; make Docker accessible and stop it before deleting it"
                        .into(),
                ));
            }
            let trash = root.join(".trash").join(format!(
                "{}-{}",
                instance_id,
                Utc::now().format("%Y%m%dT%H%M%SZ")
            ));
            emit_progress(
                &app,
                &format!("delete:{instance_id}"),
                "deleting",
                0,
                0,
                "Permanently deleting instance files",
            );
            fs::rename(&path, &trash).map_err(|error| AppError::io(&path, error))?;
            fs::remove_dir_all(&trash).map_err(|error| AppError::io(&trash, error))?;
            Ok(())
        })())
    })
    .await
}

#[tauri::command]
async fn start_instance(
    instance_id: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<InstanceEventResult, String> {
    lifecycle(
        state.inner().clone(),
        instance_id,
        docker::start,
        app,
        "starting",
        "Starting the Windows instance",
    )
    .await
}

#[tauri::command]
async fn stop_instance(
    instance_id: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<InstanceEventResult, String> {
    lifecycle(
        state.inner().clone(),
        instance_id,
        docker::stop,
        app,
        "stopping",
        "Requesting a clean Windows shutdown",
    )
    .await
}

#[tauri::command]
async fn restart_instance(
    instance_id: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<InstanceEventResult, String> {
    lifecycle(
        state.inner().clone(),
        instance_id,
        docker::restart,
        app,
        "restarting",
        "Restarting the Windows instance",
    )
    .await
}

#[tauri::command]
async fn pause_instance(
    instance_id: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<InstanceEventResult, String> {
    lifecycle(
        state.inner().clone(),
        instance_id,
        docker::pause,
        app,
        "pausing",
        "Pausing the Windows instance",
    )
    .await
}

#[tauri::command]
async fn resume_instance(
    instance_id: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<InstanceEventResult, String> {
    lifecycle(
        state.inner().clone(),
        instance_id,
        docker::resume,
        app,
        "resuming",
        "Resuming the Windows instance",
    )
    .await
}

#[tauri::command]
async fn pull_runtime_image(app: AppHandle, state: State<'_, AppState>) -> Result<String, String> {
    let state = state.inner().clone();
    run_blocking(move || {
        let _operation = state.operation.lock().unwrap();
        emit_progress(
            &app,
            "runtime:pull",
            "pulling",
            0,
            0,
            "Pulling the pinned Dockur runtime image",
        );
        command_result(docker::pull_image())
    })
    .await
}

#[tauri::command]
fn list_snapshots(
    instance_id: String,
    state: State<'_, AppState>,
) -> Result<Vec<SnapshotMetadata>, String> {
    let root = current_root(&state);
    command_result(
        storage::instance_path(&root, &instance_id).and_then(|path| snapshots::list(&path)),
    )
}

#[tauri::command]
fn list_snapshot_partials(
    instance_id: String,
    state: State<'_, AppState>,
) -> Result<Vec<AbandonedSnapshotPartial>, String> {
    let root = current_root(&state);
    let operation = instance_operation(state.inner(), &instance_id);
    let active = operation.try_lock().is_err();
    command_result(
        storage::instance_path(&root, &instance_id)
            .and_then(|path| snapshots::list_partials(&path))
            .map(|mut partials| {
                for partial in &mut partials {
                    partial.active = active;
                }
                partials
            }),
    )
}

#[tauri::command]
async fn create_snapshot(
    request: CreateSnapshotRequest,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<SnapshotMetadata, String> {
    let state = state.inner().clone();
    run_blocking(move || {
        let instance_id = request.instance_id.clone();
        let instance_operation = instance_operation(&state, &instance_id);
        let _instance_operation = instance_operation.lock().unwrap();
        let root = current_root_inner(&state);
        let operation_id = format!("snapshot:{instance_id}:{}", Uuid::new_v4());
        let cancellation = snapshots::CancellationToken::default();
        state
            .cancellations
            .lock()
            .unwrap()
            .insert(operation_id.clone(), cancellation.clone());
        let result = command_result((|| {
            let path = storage::instance_path(&root, &instance_id)?;
            let _instance_lock = storage::lock_instance(&path)?;
            let config = storage::read_instance(&path)?;
            snapshots::create(&path, &config, &request, &cancellation, |update| {
                emit_snapshot_progress(&app, &operation_id, update)
            })
        })());
        state.cancellations.lock().unwrap().remove(&operation_id);
        result
    })
    .await
}

#[tauri::command]
async fn restore_snapshot(
    request: RestoreSnapshotRequest,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let state = state.inner().clone();
    run_blocking(move || {
        let instance_id = request.instance_id.clone();
        let instance_operation = instance_operation(&state, &instance_id);
        let _instance_operation = instance_operation.lock().unwrap();
        let root = current_root_inner(&state);
        let operation_id = format!("restore:{instance_id}:{}", Uuid::new_v4());
        let cancellation = snapshots::CancellationToken::default();
        state
            .cancellations
            .lock()
            .unwrap()
            .insert(operation_id.clone(), cancellation.clone());
        let result = command_result((|| {
            let path = storage::instance_path(&root, &instance_id)?;
            let _instance_lock = storage::lock_instance(&path)?;
            let config = storage::read_instance(&path)?;
            snapshots::restore(&path, &config, &request, &cancellation, |update| {
                emit_snapshot_progress(&app, &operation_id, update)
            })
        })());
        state.cancellations.lock().unwrap().remove(&operation_id);
        result
    })
    .await
}

#[tauri::command]
fn cancel_operation(operation_id: String, state: State<'_, AppState>) -> Result<(), String> {
    let cancellation = state
        .cancellations
        .lock()
        .unwrap()
        .get(&operation_id)
        .cloned()
        .ok_or_else(|| "this operation has already finished or cannot be cancelled".to_string())?;
    cancellation.cancel();
    Ok(())
}

#[tauri::command]
fn rename_snapshot(
    instance_id: String,
    snapshot_id: String,
    name: String,
    note: String,
    state: State<'_, AppState>,
) -> Result<SnapshotMetadata, String> {
    let instance_operation = instance_operation(state.inner(), &instance_id);
    let _instance_operation = instance_operation.lock().unwrap();
    let root = current_root(&state);
    command_result(
        storage::instance_path(&root, &instance_id).and_then(|path| {
            let _instance_lock = storage::lock_instance(&path)?;
            snapshots::rename(&path, &snapshot_id, &name, &note)
        }),
    )
}

#[tauri::command]
fn delete_snapshot(
    instance_id: String,
    snapshot_id: String,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let instance_operation = instance_operation(state.inner(), &instance_id);
    let _instance_operation = instance_operation.lock().unwrap();
    let root = current_root(&state);
    command_result(
        storage::instance_path(&root, &instance_id).and_then(|path| {
            let _instance_lock = storage::lock_instance(&path)?;
            snapshots::delete(&path, &snapshot_id)
        }),
    )
}

#[tauri::command]
fn delete_snapshot_partial(
    instance_id: String,
    partial_id: String,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let instance_operation = instance_operation(state.inner(), &instance_id);
    let _instance_operation = instance_operation.lock().unwrap();
    let root = current_root(&state);
    command_result(
        storage::instance_path(&root, &instance_id).and_then(|path| {
            let _instance_lock = storage::lock_instance(&path)?;
            snapshots::delete_partial(&path, &partial_id)
        }),
    )
}

#[tauri::command]
fn get_diagnostics(
    instance_id: Option<String>,
    state: State<'_, AppState>,
) -> Result<DiagnosticReport, String> {
    let root = current_root(&state);
    command_result((|| {
        let host = docker::host_info(&root);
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
            report.notes.push(
                "KVM is unavailable; enable virtualization and grant access to /dev/kvm.".into(),
            );
        }
        if !report.host.docker_accessible {
            report.notes.push(report.host.docker_detail.clone());
        }
        if let Some(id) = instance_id {
            let path = storage::instance_path(&root, &id)?;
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
            let audit_path = path.join("logs/operations.log");
            if let Ok(contents) = fs::read_to_string(&audit_path) {
                let lines = contents.lines().rev().take(200).collect::<Vec<_>>();
                report.operation_log = Some(lines.into_iter().rev().collect::<Vec<_>>().join("\n"));
            }
        }
        Ok(report)
    })())
}

#[tauri::command]
fn launch_rdp(instance_id: String, state: State<'_, AppState>) -> Result<String, String> {
    let root = current_root(&state);
    command_result((|| {
        let path = storage::instance_path(&root, &instance_id)?;
        let config = storage::read_instance(&path)?;
        let address = format!("{}:{}", docker::console_host(&config), config.rdp_port);
        for program in ["xfreerdp3", "xfreerdp"] {
            if command_exists(program) {
                Command::new(program)
                    .arg(format!("/v:{address}"))
                    .arg(format!("/u:{}", config.username))
                    .args(["/dynamic-resolution", "/cert:tofu"])
                    .spawn()
                    .map_err(|error| AppError::Command(format!("could not open RDP: {error}")))?;
                return Ok(format!("Opened {address}"));
            }
        }
        Err(AppError::Command(format!(
            "FreeRDP is not installed. Connect an RDP client to {address} as {}.",
            config.username
        )))
    })())
}

#[tauri::command]
fn get_instance_path(instance_id: String, state: State<'_, AppState>) -> Result<String, String> {
    let root = current_root(&state);
    command_result(
        storage::instance_path(&root, &instance_id).map(|path| path.to_string_lossy().to_string()),
    )
}

fn create_instance_impl(
    root: &Path,
    request: CreateInstanceRequest,
    app: &AppHandle,
) -> AppResult<InstanceSummary> {
    storage::ensure_root(root)?;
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
    let staging = root.join(format!(".creating-{id}"));
    let destination = root.join(&id);
    fs::create_dir(&staging).map_err(|error| AppError::io(&staging, error))?;
    let operation_id = format!("create:{id}");

    let creation = (|| {
        let imported = storage::import_sources(
            &request,
            &staging,
            root,
            |phase, current, total, message| {
                emit_progress(app, &operation_id, phase, current, total, message)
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
            compose_project: format!("windocker-{short_id}"),
            container_name: format!("windocker-{short_id}"),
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
        storage::write_instance(&staging, &config)?;

        // This invariant is deliberate: Dockur executes top-level OEM scripts, so this
        // application only creates the nested Payload directory.
        if staging.join("oem/install.bat").exists() || staging.join("oem/install.ps1").exists() {
            return Err(AppError::Config(
                "unexpected automatic installation script in OEM directory".into(),
            ));
        }

        emit_progress(
            app,
            &operation_id,
            "committing",
            1,
            1,
            "Finalizing instance",
        );
        fs::rename(&staging, &destination).map_err(|error| AppError::io(&destination, error))?;
        for warning in storage::perform_move_cleanup(&imported.cleanup_after_commit) {
            emit_progress(app, &operation_id, "warning", 1, 1, &warning);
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

fn update_instance_impl(root: &Path, request: UpdateInstanceRequest) -> AppResult<InstanceSummary> {
    let path = storage::instance_path(root, &request.instance_id)?;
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
    storage::write_instance(&path, &config)?;
    let _ = storage::append_audit(&path, "settings", "Instance settings updated");
    summarize(&path, config)
}

fn list_instance_summaries(root: &Path) -> AppResult<Vec<InstanceSummary>> {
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

fn summarize(path: &Path, config: InstanceConfig) -> AppResult<InstanceSummary> {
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

async fn lifecycle(
    state: AppState,
    instance_id: String,
    action: fn(&Path, &InstanceConfig) -> AppResult<InstanceEventResult>,
    app: AppHandle,
    phase: &'static str,
    message: &'static str,
) -> Result<InstanceEventResult, String> {
    run_blocking(move || {
        let instance_operation = instance_operation(&state, &instance_id);
        let _instance_operation = instance_operation.lock().unwrap();
        let root = current_root_inner(&state);
        emit_progress(
            &app,
            &format!("lifecycle:{instance_id}"),
            phase,
            0,
            0,
            message,
        );
        command_result((|| {
            let path = storage::instance_path(&root, &instance_id)?;
            let _instance_lock = storage::lock_instance(&path)?;
            let config = storage::read_instance(&path)?;
            let result = action(&path, &config);
            match &result {
                Ok(value) => {
                    let _ = storage::append_audit(
                        &path,
                        phase,
                        &format!("Runtime state: {:?}", value.state),
                    );
                }
                Err(error) => {
                    let _ = storage::append_audit(&path, phase, &format!("Failed: {error}"));
                }
            }
            result
        })())
    })
    .await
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
    Ok(())
}

fn ensure_unique_name(root: &Path, name: &str, exclude_id: Option<&str>) -> AppResult<()> {
    for instance in list_instance_summaries(root)? {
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
    for instance in list_instance_summaries(root)? {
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
            let configured_conflict = reserved.iter().any(|(reserved_bind, reserved_port)| {
                *reserved_port == port && bind_addresses_overlap(bind_address, reserved_bind)
            });
            if configured_conflict {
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

fn current_root(state: &State<'_, AppState>) -> PathBuf {
    current_root_inner(state.inner())
}

fn current_root_inner(state: &AppState) -> PathBuf {
    state.instances_root.lock().unwrap().clone()
}

fn instance_operation(state: &AppState, instance_id: &str) -> Arc<Mutex<()>> {
    state
        .instance_operations
        .lock()
        .unwrap()
        .entry(instance_id.to_string())
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

async fn run_blocking<T, F>(operation: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(operation)
        .await
        .map_err(|error| format!("background operation failed: {error}"))?
}

fn emit_progress(
    app: &AppHandle,
    operation_id: &str,
    phase: &str,
    current: u64,
    total: u64,
    message: &str,
) {
    let _ = app.emit(
        "operation-progress",
        OperationProgress {
            operation_id: operation_id.into(),
            phase: phase.into(),
            current,
            total,
            message: message.into(),
            output_bytes: 0,
            bytes_per_second: 0,
            eta_seconds: None,
            cancellable: false,
        },
    );
}

fn emit_snapshot_progress(
    app: &AppHandle,
    operation_id: &str,
    update: snapshots::SnapshotProgress,
) {
    let _ = app.emit(
        "operation-progress",
        OperationProgress {
            operation_id: operation_id.into(),
            phase: update.phase.into(),
            current: update.current,
            total: update.total,
            message: update.message,
            output_bytes: update.output_bytes,
            bytes_per_second: update.bytes_per_second,
            eta_seconds: update.eta_seconds,
            cancellable: update.cancellable,
        },
    );
}

fn command_exists(program: &str) -> bool {
    std::env::var_os("PATH")
        .map(|path| {
            std::env::split_paths(&path)
                .map(|directory| directory.join(program))
                .any(|candidate| candidate.is_file())
        })
        .unwrap_or(false)
}

fn initial_state() -> AppState {
    let settings_file = dirs::config_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("windocker-studio")
        .join("settings.json");
    let configured = storage::read_json::<Settings>(&settings_file)
        .ok()
        .map(|settings| PathBuf::from(settings.instances_root));
    let root = configured.unwrap_or_else(storage::default_instances_root);
    let _ = storage::ensure_root(&root);
    AppState {
        instances_root: Arc::new(Mutex::new(root)),
        operation: Arc::new(Mutex::new(())),
        instance_operations: Arc::new(Mutex::new(HashMap::new())),
        cancellations: Arc::new(Mutex::new(HashMap::new())),
        settings_file,
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .manage(initial_state())
        .invoke_handler(tauri::generate_handler![
            get_host_info,
            set_instances_root,
            list_instances,
            create_instance,
            update_instance,
            delete_instance,
            start_instance,
            stop_instance,
            restart_instance,
            pause_instance,
            resume_instance,
            pull_runtime_image,
            list_snapshots,
            list_snapshot_partials,
            create_snapshot,
            restore_snapshot,
            cancel_operation,
            rename_snapshot,
            delete_snapshot,
            delete_snapshot_partial,
            get_diagnostics,
            launch_rdp,
            get_instance_path,
        ])
        .run(tauri::generate_context!())
        .expect("error while running WinDocker Studio");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcard_bind_overlaps_every_address() {
        assert!(bind_addresses_overlap("0.0.0.0", "192.168.1.20"));
        assert!(bind_addresses_overlap("127.0.0.1", "127.0.0.1"));
        assert!(!bind_addresses_overlap("127.0.0.1", "192.168.1.20"));
    }
}
