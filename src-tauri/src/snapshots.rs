use crate::{
    docker,
    error::{AppError, AppResult},
    models::{
        AbandonedSnapshotPartial, CreateSnapshotRequest, InstanceConfig, RestoreSnapshotRequest,
        RollbackMetadata, RuntimeState, SnapshotArchiveFormat, SnapshotMetadata, SnapshotOwner,
        SNAPSHOT_SCHEMA_VERSION,
    },
    storage,
};
use chrono::{DateTime, Utc};
use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufReader, Read, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant, SystemTime},
};
use uuid::Uuid;

const ZSTD_LEVEL: i32 = 6;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(250);
const BUFFER_SIZE: usize = 1024 * 1024;

#[derive(Clone, Default)]
pub struct CancellationToken(Arc<AtomicBool>);

impl CancellationToken {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    fn check(&self) -> AppResult<()> {
        if self.0.load(Ordering::Acquire) {
            Err(AppError::Cancelled)
        } else {
            Ok(())
        }
    }

    fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

#[derive(Debug, Clone)]
pub struct SnapshotProgress {
    pub phase: &'static str,
    pub current: u64,
    pub total: u64,
    pub message: String,
    pub output_bytes: u64,
    pub bytes_per_second: u64,
    pub eta_seconds: Option<u64>,
    pub cancellable: bool,
}

impl SnapshotProgress {
    fn simple(phase: &'static str, message: impl Into<String>, cancellable: bool) -> Self {
        Self {
            phase,
            current: 0,
            total: 0,
            message: message.into(),
            output_bytes: 0,
            bytes_per_second: 0,
            eta_seconds: None,
            cancellable,
        }
    }
}

pub fn list(instance_path: &Path) -> AppResult<Vec<SnapshotMetadata>> {
    let directory = instance_path.join("snapshots");
    fs::create_dir_all(&directory).map_err(|error| AppError::io(&directory, error))?;
    let mut snapshots = Vec::new();
    for entry in fs::read_dir(&directory).map_err(|error| AppError::io(&directory, error))? {
        let entry = entry.map_err(|error| AppError::io(&directory, error))?;
        let path = entry.path();
        if path.extension().and_then(|value| value.to_str()) == Some("json") {
            let mut snapshot = storage::read_snapshot(&path)?;
            // The format field was added after v1 shipped. Filename inference also lets an
            // interrupted metadata migration remain readable.
            if snapshot.archive_filename.ends_with(".tar.zst") {
                snapshot.archive_format = SnapshotArchiveFormat::TarZstd;
            }
            snapshots.push(snapshot);
        }
    }
    snapshots.sort_by(|left, right| right.created_at.cmp(&left.created_at));
    Ok(snapshots)
}

pub fn list_partials(instance_path: &Path) -> AppResult<Vec<AbandonedSnapshotPartial>> {
    let directory = instance_path.join("snapshots");
    fs::create_dir_all(&directory).map_err(|error| AppError::io(&directory, error))?;
    let mut partials = Vec::new();
    for entry in fs::read_dir(&directory).map_err(|error| AppError::io(&directory, error))? {
        let entry = entry.map_err(|error| AppError::io(&directory, error))?;
        let filename = entry.file_name().to_string_lossy().to_string();
        let Some(id) = filename
            .strip_prefix('.')
            .and_then(|value| value.strip_suffix(".partial"))
        else {
            continue;
        };
        if Uuid::parse_str(id).is_err() {
            continue;
        }
        let metadata = entry
            .metadata()
            .map_err(|error| AppError::io(entry.path(), error))?;
        if !metadata.is_file() {
            continue;
        }
        let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        partials.push(AbandonedSnapshotPartial {
            id: id.to_string(),
            filename,
            bytes: metadata.len(),
            modified_at: DateTime::<Utc>::from(modified).to_rfc3339(),
            active: false,
        });
    }
    partials.sort_by(|left, right| right.modified_at.cmp(&left.modified_at));
    Ok(partials)
}

pub fn delete_partial(instance_path: &Path, partial_id: &str) -> AppResult<()> {
    validate_snapshot_id(partial_id)?;
    let path = instance_path
        .join("snapshots")
        .join(format!(".{partial_id}.partial"));
    if !path.is_file() {
        return Err(AppError::SnapshotNotFound(format!(
            "{partial_id} (incomplete archive)"
        )));
    }
    fs::remove_file(&path).map_err(|error| AppError::io(&path, error))?;
    let _ = storage::append_audit(instance_path, "snapshot-partial-deleted", partial_id);
    Ok(())
}

pub fn create<F>(
    instance_path: &Path,
    config: &InstanceConfig,
    request: &CreateSnapshotRequest,
    cancellation: &CancellationToken,
    mut progress: F,
) -> AppResult<SnapshotMetadata>
where
    F: FnMut(SnapshotProgress),
{
    let name = storage::validate_display_name(&request.name, "snapshot name")?;
    if request.note.chars().count() > 500 {
        return Err(AppError::Validation(
            "snapshot notes cannot exceed 500 characters".into(),
        ));
    }
    let windows = instance_path.join("windows");
    if !windows.is_dir()
        || fs::read_dir(&windows)
            .map_err(|error| AppError::io(&windows, error))?
            .next()
            .is_none()
    {
        return Err(AppError::Validation(
            "start the instance and let Windows create its virtual disk before saving a snapshot"
                .into(),
        ));
    }
    let allocated = storage::allocated_directory_size(&windows);
    let required = allocated
        .saturating_add(512 * 1024 * 1024)
        .saturating_add(100 * 1024 * 1024 * 1024);
    let free =
        fs2::available_space(instance_path).map_err(|error| AppError::io(instance_path, error))?;
    if free < required {
        return Err(AppError::Validation(format!(
            "not enough free host storage for a safe snapshot (need about {}, have {})",
            storage::human_bytes(required),
            storage::human_bytes(free)
        )));
    }

    cancellation.check()?;
    let (initial_state, _) = docker::runtime_state(instance_path, config);
    if matches!(initial_state, RuntimeState::Missing | RuntimeState::Error) {
        return Err(AppError::InvalidState(
            "unknown; Docker must be accessible before a disk snapshot can be taken".into(),
        ));
    }
    let was_running = matches!(initial_state, RuntimeState::Running | RuntimeState::Paused);
    if was_running {
        progress(SnapshotProgress::simple(
            "stopping",
            "Stopping Windows cleanly before snapshotting",
            true,
        ));
        docker::stop(instance_path, config)?;
    }

    let snapshot_id = Uuid::new_v4().to_string();
    let directory = instance_path.join("snapshots");
    fs::create_dir_all(&directory).map_err(|error| AppError::io(&directory, error))?;
    let archive_filename = format!("{snapshot_id}.tar.zst");
    let archive = directory.join(&archive_filename);
    let partial = directory.join(format!(".{snapshot_id}.partial"));

    let archive_result = (|| {
        cancellation.check()?;
        let (archive_bytes, archive_sha256) = stream_zstd_archive(
            instance_path,
            &partial,
            allocated,
            cancellation,
            &mut progress,
        )?;
        cancellation.check()?;
        progress(SnapshotProgress {
            phase: "committing",
            current: allocated,
            total: allocated,
            message: "Committing the completed snapshot".into(),
            output_bytes: archive_bytes,
            bytes_per_second: 0,
            eta_seconds: Some(0),
            cancellable: false,
        });
        fs::rename(&partial, &archive).map_err(|error| AppError::io(&archive, error))?;
        let snapshot = SnapshotMetadata {
            schema_version: SNAPSHOT_SCHEMA_VERSION,
            id: snapshot_id.clone(),
            instance_id: config.id.clone(),
            name,
            note: request.note.trim().to_string(),
            created_at: Utc::now().to_rfc3339(),
            disk_gb: config.disk_gb,
            archive_filename,
            archive_bytes,
            archive_sha256,
            archive_format: SnapshotArchiveFormat::TarZstd,
            compression_level: Some(ZSTD_LEVEL),
            source_allocated_bytes: allocated,
            owner: SnapshotOwner::Admin,
            protected: true,
            fellow_visible: false,
            created_by: "desktop".into(),
            credential_revision: None,
        };
        storage::write_snapshot(&directory.join(format!("{snapshot_id}.json")), &snapshot)?;
        let _ = storage::append_audit(
            instance_path,
            "snapshot-created",
            &format!("{} ({})", snapshot.name, snapshot.id),
        );
        Ok(snapshot)
    })();

    if archive_result.is_err() {
        // Cooperative cancellation is clean. Crash- or failure-created non-empty partials
        // remain visible for explicit cleanup on the next launch.
        if matches!(&archive_result, Err(AppError::Cancelled))
            || fs::metadata(&partial).map(|value| value.len()).unwrap_or(0) == 0
        {
            let _ = fs::remove_file(&partial);
        }
        let _ = fs::remove_file(&archive);
    }

    let should_restart = was_running && request.restart_after;
    if should_restart {
        progress(SnapshotProgress::simple(
            "restarting",
            "Restarting Windows",
            false,
        ));
        if let Err(error) = docker::start(instance_path, config) {
            return match archive_result {
                Ok(_) => Err(AppError::Command(format!(
                    "the snapshot was saved, but Windows could not be restarted: {error}"
                ))),
                Err(archive_error) => Err(AppError::Command(format!(
                    "snapshot failed ({archive_error}); Windows also could not restart ({error})"
                ))),
            };
        }
    }
    archive_result
}

pub fn rename(
    instance_path: &Path,
    snapshot_id: &str,
    name: &str,
    note: &str,
) -> AppResult<SnapshotMetadata> {
    validate_snapshot_id(snapshot_id)?;
    let name = storage::validate_display_name(name, "snapshot name")?;
    if note.chars().count() > 500 {
        return Err(AppError::Validation(
            "snapshot notes cannot exceed 500 characters".into(),
        ));
    }
    let metadata_path = instance_path
        .join("snapshots")
        .join(format!("{snapshot_id}.json"));
    if !metadata_path.is_file() {
        return Err(AppError::SnapshotNotFound(snapshot_id.into()));
    }
    let mut snapshot = storage::read_snapshot(&metadata_path)?;
    snapshot.name = name;
    snapshot.note = note.trim().to_string();
    storage::write_snapshot(&metadata_path, &snapshot)?;
    let _ = storage::append_audit(
        instance_path,
        "snapshot-renamed",
        &format!("{} ({})", snapshot.name, snapshot.id),
    );
    Ok(snapshot)
}

pub fn delete(instance_path: &Path, snapshot_id: &str) -> AppResult<()> {
    validate_snapshot_id(snapshot_id)?;
    let directory = instance_path.join("snapshots");
    let metadata_path = directory.join(format!("{snapshot_id}.json"));
    if !metadata_path.is_file() {
        return Err(AppError::SnapshotNotFound(snapshot_id.into()));
    }
    let snapshot = storage::read_snapshot(&metadata_path)?;
    let archive = checked_archive_path(&directory, &snapshot)?;
    if archive.is_file() {
        fs::remove_file(&archive).map_err(|error| AppError::io(&archive, error))?;
    }
    fs::remove_file(&metadata_path).map_err(|error| AppError::io(&metadata_path, error))?;
    let _ = storage::append_audit(
        instance_path,
        "snapshot-deleted",
        &format!("{} ({})", snapshot.name, snapshot.id),
    );
    Ok(())
}

#[cfg(feature = "server")]
pub fn update_metadata(
    instance_path: &Path,
    snapshot_id: &str,
    owner: SnapshotOwner,
    protected: bool,
    fellow_visible: bool,
    created_by: &str,
    credential_revision: Option<String>,
) -> AppResult<SnapshotMetadata> {
    validate_snapshot_id(snapshot_id)?;
    let metadata_path = instance_path
        .join("snapshots")
        .join(format!("{snapshot_id}.json"));
    if !metadata_path.is_file() {
        return Err(AppError::SnapshotNotFound(snapshot_id.into()));
    }
    let mut snapshot = storage::read_snapshot(&metadata_path)?;
    snapshot.schema_version = SNAPSHOT_SCHEMA_VERSION;
    snapshot.owner = owner;
    snapshot.protected = protected;
    snapshot.fellow_visible = fellow_visible;
    snapshot.created_by = created_by.to_string();
    snapshot.credential_revision = credential_revision;
    storage::write_snapshot(&metadata_path, &snapshot)?;
    Ok(snapshot)
}

pub fn restore<F>(
    instance_path: &Path,
    config: &InstanceConfig,
    request: &RestoreSnapshotRequest,
    cancellation: &CancellationToken,
    progress: F,
) -> AppResult<()>
where
    F: FnMut(SnapshotProgress),
{
    restore_preserving_rollback(
        instance_path,
        config,
        request,
        None,
        "desktop",
        cancellation,
        progress,
    )
    .map(|_| ())
}

pub fn restore_preserving_rollback<F>(
    instance_path: &Path,
    config: &InstanceConfig,
    request: &RestoreSnapshotRequest,
    current_credential_revision: Option<String>,
    created_by: &str,
    cancellation: &CancellationToken,
    mut progress: F,
) -> AppResult<RollbackMetadata>
where
    F: FnMut(SnapshotProgress),
{
    validate_snapshot_id(&request.snapshot_id)?;
    let directory = instance_path.join("snapshots");
    let metadata_path = directory.join(format!("{}.json", request.snapshot_id));
    if !metadata_path.is_file() {
        return Err(AppError::SnapshotNotFound(request.snapshot_id.clone()));
    }
    let mut snapshot = storage::read_snapshot(&metadata_path)?;
    if snapshot.archive_filename.ends_with(".tar.zst") {
        snapshot.archive_format = SnapshotArchiveFormat::TarZstd;
    }
    if snapshot.instance_id != config.id {
        return Err(AppError::Validation(
            "snapshot metadata does not belong to this instance".into(),
        ));
    }
    let archive = checked_archive_path(&directory, &snapshot)?;
    if !archive.is_file() {
        return Err(AppError::SnapshotNotFound(format!(
            "{} (archive missing)",
            request.snapshot_id
        )));
    }

    // Extraction needs a second disk tree alongside the current one until the
    // atomic rename. New metadata records actual allocated source bytes. Very old
    // metadata lacks that value, so reserve the full configured virtual capacity
    // rather than risking a host-wide ENOSPC condition during restore.
    let restore_bytes = if snapshot.source_allocated_bytes > 0 {
        snapshot.source_allocated_bytes
    } else {
        u64::from(snapshot.disk_gb) * 1024 * 1024 * 1024
    };
    let required = restore_bytes
        .saturating_add(512 * 1024 * 1024)
        .saturating_add(100 * 1024 * 1024 * 1024);
    let free =
        fs2::available_space(instance_path).map_err(|error| AppError::io(instance_path, error))?;
    if free < required {
        return Err(AppError::Validation(format!(
            "not enough free host storage for a safe restore (need about {}, have {})",
            storage::human_bytes(required),
            storage::human_bytes(free)
        )));
    }

    cancellation.check()?;
    let (initial_state, _) = docker::runtime_state(instance_path, config);
    if matches!(initial_state, RuntimeState::Missing | RuntimeState::Error) {
        return Err(AppError::InvalidState(
            "unknown; Docker must be accessible before a disk snapshot can be restored".into(),
        ));
    }
    let was_running = matches!(initial_state, RuntimeState::Running | RuntimeState::Paused);
    if was_running {
        progress(SnapshotProgress::simple(
            "stopping",
            "Stopping Windows cleanly before restore",
            true,
        ));
        docker::stop(instance_path, config)?;
    }

    let restore_tmp = instance_path.join(format!(".restore-{}", Uuid::new_v4()));
    let restore_result = (|| {
        progress(SnapshotProgress::simple(
            "verifying",
            "Verifying snapshot integrity",
            true,
        ));
        let actual_hash = sha256_with_progress(
            &archive,
            snapshot.archive_bytes,
            cancellation,
            "verifying",
            "Verifying snapshot integrity",
            &mut progress,
        )?;
        if actual_hash != snapshot.archive_sha256 {
            return Err(AppError::Validation(
                "snapshot integrity check failed; the archive may be damaged or modified".into(),
            ));
        }
        validate_archive_paths(
            &archive,
            snapshot.archive_format,
            snapshot.archive_bytes,
            cancellation,
            &mut progress,
        )?;

        fs::create_dir(&restore_tmp).map_err(|error| AppError::io(&restore_tmp, error))?;
        extract_archive(
            &archive,
            snapshot.archive_format,
            snapshot.archive_bytes,
            &restore_tmp,
            cancellation,
            &mut progress,
        )?;
        let extracted = restore_tmp.join("windows");
        if !extracted.is_dir() {
            return Err(AppError::Validation(
                "snapshot archive does not contain a Windows storage directory".into(),
            ));
        }

        progress(SnapshotProgress::simple(
            "committing",
            "Replacing the current disk and preserving a rollback",
            false,
        ));
        let current = instance_path.join("windows");
        let rollback = RollbackMetadata {
            id: Uuid::new_v4().to_string(),
            instance_id: config.id.clone(),
            created_at: Utc::now().to_rfc3339(),
            source_snapshot_id: snapshot.id.clone(),
            credential_revision: current_credential_revision.clone(),
            created_by: created_by.to_string(),
        };
        let rollback_directory = instance_path.join("rollbacks").join(&rollback.id);
        fs::create_dir_all(&rollback_directory)
            .map_err(|error| AppError::io(&rollback_directory, error))?;
        let rollback_disk = rollback_directory.join("windows");
        if !current.is_dir() {
            let _ = fs::remove_dir_all(&rollback_directory);
            return Err(AppError::InvalidState(
                "the current Windows disk directory is missing".into(),
            ));
        }
        // Commit recovery metadata before changing either disk path. Once the
        // first rename happens, no later fallible metadata write can strand an
        // otherwise recoverable disk without a rollback description.
        storage::atomic_json(&rollback_directory.join("rollback.json"), &rollback)?;
        if let Err(error) = fs::rename(&current, &rollback_disk) {
            let _ = fs::remove_dir_all(&rollback_directory);
            return Err(AppError::io(&current, error));
        }
        if let Err(error) = fs::rename(&extracted, &current) {
            if rollback_disk.exists() {
                let _ = fs::rename(&rollback_disk, &current);
            }
            let _ = fs::remove_dir_all(&rollback_directory);
            return Err(AppError::io(&current, error));
        }
        let _ = fs::remove_dir_all(&restore_tmp);
        prune_rollbacks(&instance_path.join("rollbacks"), 3);
        let _ = storage::append_audit(
            instance_path,
            "snapshot-restored",
            &format!("{} ({})", snapshot.name, snapshot.id),
        );
        Ok(rollback)
    })();

    if restore_result.is_err() {
        let _ = fs::remove_dir_all(&restore_tmp);
    }
    // A successful restore deliberately remains stopped so the restored disk can be
    // inspected or explicitly undone before it is booted. The legacy restart flag is
    // honored only after a pre-commit failure, where the current disk was untouched.
    let should_restart = was_running && restore_result.is_err() && request.restart_after;
    if should_restart {
        progress(SnapshotProgress::simple(
            "restarting",
            "Starting Windows",
            false,
        ));
        if let Err(error) = docker::start(instance_path, config) {
            return match restore_result {
                Ok(_) => Err(AppError::Command(format!(
                    "the snapshot was restored and left stopped, but an unexpected start was attempted: {error}"
                ))),
                Err(restore_error) => Err(AppError::Command(format!(
                    "restore failed ({restore_error}); Windows also could not restart ({error})"
                ))),
            };
        }
    }
    restore_result
}

#[cfg(feature = "server")]
pub fn list_rollbacks(instance_path: &Path) -> AppResult<Vec<RollbackMetadata>> {
    let directory = instance_path.join("rollbacks");
    fs::create_dir_all(&directory).map_err(|error| AppError::io(&directory, error))?;
    let mut rollbacks: Vec<RollbackMetadata> = Vec::new();
    for entry in fs::read_dir(&directory).map_err(|error| AppError::io(&directory, error))? {
        let entry = entry.map_err(|error| AppError::io(&directory, error))?;
        if !entry.path().is_dir() {
            continue;
        }
        let metadata = entry.path().join("rollback.json");
        if metadata.is_file() {
            let rollback: RollbackMetadata = storage::read_json(&metadata)?;
            rollbacks.push(rollback);
        }
    }
    rollbacks.sort_by(|left, right| right.created_at.cmp(&left.created_at));
    Ok(rollbacks)
}

#[cfg(feature = "server")]
pub fn undo_restore<F>(
    instance_path: &Path,
    config: &InstanceConfig,
    rollback_id: &str,
    current_credential_revision: Option<String>,
    created_by: &str,
    mut progress: F,
) -> AppResult<RollbackMetadata>
where
    F: FnMut(SnapshotProgress),
{
    validate_snapshot_id(rollback_id)?;
    let (state, detail) = docker::runtime_state(instance_path, config);
    if matches!(state, RuntimeState::Missing | RuntimeState::Error) {
        return Err(AppError::InvalidState(detail));
    }
    if matches!(state, RuntimeState::Running | RuntimeState::Paused) {
        progress(SnapshotProgress::simple(
            "stopping",
            "Stopping Windows cleanly before undo",
            false,
        ));
        docker::stop(instance_path, config)?;
    }

    let directory = instance_path.join("rollbacks").join(rollback_id);
    let metadata_path = directory.join("rollback.json");
    let rollback: RollbackMetadata = storage::read_json(&metadata_path)?;
    if rollback.instance_id != config.id {
        return Err(AppError::Validation(
            "rollback metadata does not belong to this instance".into(),
        ));
    }
    let rollback_disk = directory.join("windows");
    if !rollback_disk.is_dir() {
        return Err(AppError::Validation(
            "the rollback disk is missing or incomplete".into(),
        ));
    }

    progress(SnapshotProgress::simple(
        "committing",
        "Restoring the previous disk and preserving the current disk",
        false,
    ));
    let reverse = RollbackMetadata {
        id: Uuid::new_v4().to_string(),
        instance_id: config.id.clone(),
        created_at: Utc::now().to_rfc3339(),
        source_snapshot_id: rollback.source_snapshot_id.clone(),
        credential_revision: current_credential_revision,
        created_by: created_by.to_string(),
    };
    let reverse_directory = instance_path.join("rollbacks").join(&reverse.id);
    fs::create_dir_all(&reverse_directory)
        .map_err(|error| AppError::io(&reverse_directory, error))?;
    let current = instance_path.join("windows");
    let reverse_disk = reverse_directory.join("windows");
    if !current.is_dir() {
        let _ = fs::remove_dir_all(&reverse_directory);
        return Err(AppError::InvalidState(
            "the current Windows disk directory is missing".into(),
        ));
    }
    storage::atomic_json(&reverse_directory.join("rollback.json"), &reverse)?;
    if let Err(error) = fs::rename(&current, &reverse_disk) {
        let _ = fs::remove_dir_all(&reverse_directory);
        return Err(AppError::io(&current, error));
    }
    if let Err(error) = fs::rename(&rollback_disk, &current) {
        let _ = fs::rename(&reverse_disk, &current);
        let _ = fs::remove_dir_all(&reverse_directory);
        return Err(AppError::io(&current, error));
    }
    // The old rollback directory now contains metadata only. Its cleanup is not
    // part of the disk commit and must not turn a successful, recoverable swap
    // into a failed job with a stale undo record.
    let _ = fs::remove_dir_all(&directory);
    prune_rollbacks(&instance_path.join("rollbacks"), 3);
    let _ = storage::append_audit(
        instance_path,
        "restore-undone",
        &format!("rollback {rollback_id}; reverse rollback {}", reverse.id),
    );
    Ok(reverse)
}

fn stream_zstd_archive<F>(
    instance_path: &Path,
    partial: &Path,
    total: u64,
    cancellation: &CancellationToken,
    progress: &mut F,
) -> AppResult<(u64, String)>
where
    F: FnMut(SnapshotProgress),
{
    let file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(partial)
        .map_err(|error| AppError::io(partial, error))?;
    let writer = HashingWriter::new(file);
    let mut encoder = zstd::stream::write::Encoder::new(writer, ZSTD_LEVEL)
        .map_err(|error| AppError::io(partial, error))?;
    let workers = std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(2)
        .saturating_sub(1)
        .clamp(1, 4) as u32;
    encoder
        .multithread(workers)
        .map_err(|error| AppError::io(partial, error))?;
    encoder
        .include_checksum(true)
        .map_err(|error| AppError::io(partial, error))?;

    let mut child = Command::new("tar")
        .args(["--sparse", "--numeric-owner", "--format=posix", "-C"])
        .arg(instance_path)
        .args(["-cf", "-", "windows"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| AppError::Command(format!("could not start tar: {error}")))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| AppError::Command("tar did not provide an archive stream".into()))?;
    let stderr = child.stderr.take().expect("piped tar stderr");
    let stderr_thread = thread::spawn(move || {
        let mut reader = BufReader::new(stderr);
        let mut output = String::new();
        let _ = reader.read_to_string(&mut output);
        output
    });

    let start = Instant::now();
    let mut last_emit = Instant::now() - PROGRESS_INTERVAL;
    let mut input_bytes = 0_u64;
    let mut buffer = vec![0_u8; BUFFER_SIZE];
    let mut stream_error = None;
    loop {
        if cancellation.is_cancelled() {
            stream_error = Some(AppError::Cancelled);
            break;
        }
        match stdout.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                if let Err(error) = encoder.write_all(&buffer[..read]) {
                    stream_error = Some(AppError::io(partial, error));
                    break;
                }
                input_bytes = input_bytes.saturating_add(read as u64);
                if last_emit.elapsed() >= PROGRESS_INTERVAL {
                    let elapsed = start.elapsed().as_secs_f64().max(0.001);
                    let rate = (input_bytes as f64 / elapsed) as u64;
                    let display_total = total.max(1);
                    let display_current = input_bytes.min(display_total.saturating_sub(1));
                    let eta = (rate > 0 && total > input_bytes)
                        .then(|| (total - input_bytes).div_ceil(rate));
                    progress(SnapshotProgress {
                        phase: "compressing",
                        current: display_current,
                        total: display_total,
                        message: "Compressing the stopped Windows disk".into(),
                        output_bytes: encoder.get_ref().bytes,
                        bytes_per_second: rate,
                        eta_seconds: eta,
                        cancellable: true,
                    });
                    last_emit = Instant::now();
                }
            }
            Err(error) => {
                stream_error = Some(AppError::io(instance_path, error));
                break;
            }
        }
    }
    if stream_error.is_some() {
        let _ = child.kill();
    }
    let status = child.wait();
    let stderr = stderr_thread.join().unwrap_or_default();
    if let Some(error) = stream_error {
        return Err(error);
    }
    let status = status.map_err(|error| AppError::Command(format!("tar failed: {error}")))?;
    if !status.success() {
        return Err(AppError::Command(format!(
            "snapshot archive failed: {}",
            stderr.trim()
        )));
    }
    let writer = encoder
        .finish()
        .map_err(|error| AppError::io(partial, error))?;
    let (archive_bytes, archive_sha256) = writer.finish(partial)?;
    progress(SnapshotProgress {
        phase: "compressing",
        current: total,
        total,
        message: "Compression complete".into(),
        output_bytes: archive_bytes,
        bytes_per_second: (input_bytes as f64 / start.elapsed().as_secs_f64().max(0.001)) as u64,
        eta_seconds: Some(0),
        cancellable: true,
    });
    Ok((archive_bytes, archive_sha256))
}

fn sha256_with_progress<F>(
    path: &Path,
    expected_bytes: u64,
    cancellation: &CancellationToken,
    phase: &'static str,
    message: &str,
    progress: &mut F,
) -> AppResult<String>
where
    F: FnMut(SnapshotProgress),
{
    let mut file = File::open(path).map_err(|error| AppError::io(path, error))?;
    let actual_bytes = file
        .metadata()
        .map_err(|error| AppError::io(path, error))?
        .len();
    let total = expected_bytes.max(actual_bytes).max(1);
    let start = Instant::now();
    let mut last_emit = Instant::now() - PROGRESS_INTERVAL;
    let mut current = 0_u64;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; BUFFER_SIZE];
    loop {
        cancellation.check()?;
        let read = file
            .read(&mut buffer)
            .map_err(|error| AppError::io(path, error))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        current += read as u64;
        if last_emit.elapsed() >= PROGRESS_INTERVAL {
            let rate = (current as f64 / start.elapsed().as_secs_f64().max(0.001)) as u64;
            progress(SnapshotProgress {
                phase,
                current: current.min(total),
                total,
                message: message.into(),
                output_bytes: actual_bytes,
                bytes_per_second: rate,
                eta_seconds: (rate > 0 && total > current)
                    .then(|| (total - current).div_ceil(rate)),
                cancellable: true,
            });
            last_emit = Instant::now();
        }
    }
    progress(SnapshotProgress {
        phase,
        current: total,
        total,
        message: message.into(),
        output_bytes: actual_bytes,
        bytes_per_second: 0,
        eta_seconds: Some(0),
        cancellable: true,
    });
    Ok(hex::encode(hasher.finalize()))
}

fn validate_archive_paths<F>(
    archive_path: &Path,
    format: SnapshotArchiveFormat,
    archive_bytes: u64,
    cancellation: &CancellationToken,
    progress: &mut F,
) -> AppResult<()>
where
    F: FnMut(SnapshotProgress),
{
    progress(SnapshotProgress::simple(
        "validating",
        "Checking snapshot paths and file types",
        true,
    ));
    let reader = open_reporting_archive_reader(
        archive_path,
        format,
        archive_bytes,
        cancellation,
        "validating",
        "Checking snapshot paths and file types",
        progress,
    )?;
    let mut archive = tar::Archive::new(reader);
    let mut saw_windows = false;
    let entries = archive.entries().map_err(|error| {
        AppError::Validation(format!("snapshot archive cannot be read: {error}"))
    })?;
    for entry in entries {
        cancellation.check()?;
        let entry = entry.map_err(|error| archive_read_error(error, cancellation))?;
        let path = entry
            .path()
            .map_err(|error| AppError::Validation(format!("invalid archive path: {error}")))?;
        let normalized = path.strip_prefix("./").unwrap_or(&path);
        if normalized.to_str().is_none()
            || normalized.is_absolute()
            || normalized.components().any(|component| {
                matches!(
                    component,
                    Component::ParentDir | Component::RootDir | Component::Prefix(_)
                )
            })
            || !(normalized == Path::new("windows") || normalized.starts_with(Path::new("windows")))
        {
            return Err(AppError::Validation(format!(
                "snapshot archive contains an unsafe path: {}",
                path.to_string_lossy()
            )));
        }
        let entry_type = entry.header().entry_type();
        if !entry_type.is_file() && !entry_type.is_dir() {
            return Err(AppError::Validation(
                "snapshot archive contains links or special files and cannot be restored safely"
                    .into(),
            ));
        }
        saw_windows = true;
    }
    if !saw_windows {
        return Err(AppError::Validation(
            "snapshot archive is empty or malformed".into(),
        ));
    }
    Ok(())
}

fn extract_archive<F>(
    archive_path: &Path,
    format: SnapshotArchiveFormat,
    archive_bytes: u64,
    destination: &Path,
    cancellation: &CancellationToken,
    progress: &mut F,
) -> AppResult<()>
where
    F: FnMut(SnapshotProgress),
{
    let mut reader = open_reporting_archive_reader(
        archive_path,
        format,
        archive_bytes,
        cancellation,
        "extracting",
        "Extracting snapshot to a temporary location",
        progress,
    )?;
    let mut child = Command::new("tar")
        .args(["-xf", "-", "--no-same-owner", "--no-same-permissions", "-C"])
        .arg(destination)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| AppError::Command(format!("could not start tar: {error}")))?;
    let mut stdin = child.stdin.take().expect("piped tar stdin");
    let stderr = child.stderr.take().expect("piped tar stderr");
    let stderr_thread = thread::spawn(move || {
        let mut output = String::new();
        let _ = BufReader::new(stderr).read_to_string(&mut output);
        output
    });
    let mut buffer = vec![0_u8; BUFFER_SIZE];
    let mut stream_error = None;
    loop {
        if cancellation.is_cancelled() {
            stream_error = Some(AppError::Cancelled);
            break;
        }
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                if let Err(error) = stdin.write_all(&buffer[..read]) {
                    stream_error = Some(AppError::Command(format!(
                        "snapshot extraction stream failed: {error}"
                    )));
                    break;
                }
            }
            Err(error) => {
                stream_error = Some(if cancellation.is_cancelled() {
                    AppError::Cancelled
                } else {
                    AppError::Validation(format!("snapshot decompression failed: {error}"))
                });
                break;
            }
        }
    }
    drop(reader);
    drop(stdin);
    if stream_error.is_some() {
        let _ = child.kill();
    }
    let status = child.wait();
    let stderr = stderr_thread.join().unwrap_or_default();
    if let Some(error) = stream_error {
        return Err(error);
    }
    let status = status.map_err(|error| AppError::Command(format!("tar failed: {error}")))?;
    if !status.success() {
        return Err(AppError::Command(format!(
            "snapshot extraction failed: {}",
            stderr.trim()
        )));
    }
    progress(SnapshotProgress {
        phase: "extracting",
        current: archive_bytes,
        total: archive_bytes,
        message: "Snapshot extracted safely".into(),
        output_bytes: archive_bytes,
        bytes_per_second: 0,
        eta_seconds: Some(0),
        cancellable: true,
    });
    Ok(())
}

fn open_reporting_archive_reader<'a, F>(
    path: &Path,
    format: SnapshotArchiveFormat,
    total: u64,
    cancellation: &'a CancellationToken,
    phase: &'static str,
    message: &'static str,
    progress: &'a mut F,
) -> AppResult<Box<dyn Read + 'a>>
where
    F: FnMut(SnapshotProgress),
{
    let file = File::open(path).map_err(|error| AppError::io(path, error))?;
    let reporting = ReportingReader::new(file, total, cancellation, phase, message, progress);
    match format {
        SnapshotArchiveFormat::TarGzip => Ok(Box::new(GzDecoder::new(reporting))),
        SnapshotArchiveFormat::TarZstd => zstd::stream::read::Decoder::new(reporting)
            .map(|reader| Box::new(reader) as Box<dyn Read + 'a>)
            .map_err(|error| AppError::io(path, error)),
    }
}

fn archive_read_error(error: io::Error, cancellation: &CancellationToken) -> AppError {
    if cancellation.is_cancelled() {
        AppError::Cancelled
    } else {
        AppError::Validation(format!("snapshot archive cannot be read: {error}"))
    }
}

fn checked_archive_path(directory: &Path, snapshot: &SnapshotMetadata) -> AppResult<PathBuf> {
    let filename = Path::new(&snapshot.archive_filename);
    if filename.components().count() != 1
        || filename.file_name().and_then(|value| value.to_str())
            != Some(snapshot.archive_filename.as_str())
        || !(snapshot.archive_filename == format!("{}.tar.gz", snapshot.id)
            || snapshot.archive_filename == format!("{}.tar.zst", snapshot.id))
    {
        return Err(AppError::Validation(
            "snapshot metadata contains an unsafe archive filename".into(),
        ));
    }
    Ok(directory.join(filename))
}

fn validate_snapshot_id(id: &str) -> AppResult<()> {
    Uuid::parse_str(id)
        .map(|_| ())
        .map_err(|_| AppError::Validation("invalid snapshot identifier".into()))
}

fn prune_rollbacks(directory: &Path, keep: usize) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    let mut rollbacks = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Ok(metadata) = storage::read_json::<RollbackMetadata>(&path.join("rollback.json"))
        else {
            // Preserve unknown directories for deliberate administrator recovery.
            continue;
        };
        if !path.join("windows").is_dir() {
            let _ = fs::remove_dir_all(&path);
            continue;
        }
        rollbacks.push((metadata.created_at, path));
    }
    rollbacks.sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(&right.1)));
    let remove_count = rollbacks.len().saturating_sub(keep);
    for (_, path) in rollbacks.into_iter().take(remove_count) {
        let _ = fs::remove_dir_all(path);
    }
}

struct HashingWriter {
    file: File,
    hasher: Sha256,
    bytes: u64,
}

impl HashingWriter {
    fn new(file: File) -> Self {
        Self {
            file,
            hasher: Sha256::new(),
            bytes: 0,
        }
    }

    fn finish(mut self, path: &Path) -> AppResult<(u64, String)> {
        self.file
            .flush()
            .and_then(|_| self.file.sync_all())
            .map_err(|error| AppError::io(path, error))?;
        Ok((self.bytes, hex::encode(self.hasher.finalize())))
    }
}

impl Write for HashingWriter {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let written = self.file.write(buffer)?;
        self.hasher.update(&buffer[..written]);
        self.bytes += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

struct ReportingReader<'a, R, F>
where
    F: FnMut(SnapshotProgress),
{
    inner: R,
    current: u64,
    total: u64,
    cancellation: &'a CancellationToken,
    phase: &'static str,
    message: &'static str,
    progress: &'a mut F,
    started: Instant,
    last_emit: Instant,
}

impl<'a, R, F> ReportingReader<'a, R, F>
where
    F: FnMut(SnapshotProgress),
{
    fn new(
        inner: R,
        total: u64,
        cancellation: &'a CancellationToken,
        phase: &'static str,
        message: &'static str,
        progress: &'a mut F,
    ) -> Self {
        Self {
            inner,
            current: 0,
            total: total.max(1),
            cancellation,
            phase,
            message,
            progress,
            started: Instant::now(),
            last_emit: Instant::now() - PROGRESS_INTERVAL,
        }
    }
}

impl<R: Read, F> Read for ReportingReader<'_, R, F>
where
    F: FnMut(SnapshotProgress),
{
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.cancellation.is_cancelled() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "operation cancelled",
            ));
        }
        let read = self.inner.read(buffer)?;
        self.current = self.current.saturating_add(read as u64);
        if read == 0 || self.last_emit.elapsed() >= PROGRESS_INTERVAL {
            let rate =
                (self.current as f64 / self.started.elapsed().as_secs_f64().max(0.001)) as u64;
            (self.progress)(SnapshotProgress {
                phase: self.phase,
                current: self.current.min(self.total),
                total: self.total,
                message: self.message.into(),
                output_bytes: self.total,
                bytes_per_second: rate,
                eta_seconds: (rate > 0 && self.total > self.current)
                    .then(|| (self.total - self.current).div_ceil(rate)),
                cancellable: true,
            });
            self.last_emit = Instant::now();
        }
        Ok(read)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_archive(path: &Path, format: SnapshotArchiveFormat, source: &Path) {
        let file = File::create(path).unwrap();
        let writer: Box<dyn Write> = match format {
            SnapshotArchiveFormat::TarGzip => Box::new(flate2::write::GzEncoder::new(
                file,
                flate2::Compression::default(),
            )),
            SnapshotArchiveFormat::TarZstd => Box::new(
                zstd::stream::write::Encoder::new(file, 1)
                    .unwrap()
                    .auto_finish(),
            ),
        };
        let mut archive = tar::Builder::new(writer);
        archive.append_dir_all("windows", source).unwrap();
        archive.finish().unwrap();
    }

    fn validate(path: &Path, format: SnapshotArchiveFormat) -> AppResult<()> {
        validate_archive_paths(
            path,
            format,
            fs::metadata(path).unwrap().len(),
            &CancellationToken::default(),
            &mut |_| {},
        )
    }

    #[test]
    fn accepts_gzip_and_zstd_windows_archives() {
        for (filename, format) in [
            ("snapshot.tar.gz", SnapshotArchiveFormat::TarGzip),
            ("snapshot.tar.zst", SnapshotArchiveFormat::TarZstd),
        ] {
            let directory = tempfile::tempdir().unwrap();
            let windows = directory.path().join("source");
            fs::create_dir(&windows).unwrap();
            fs::write(windows.join("data.img"), b"disk").unwrap();
            let archive = directory.path().join(filename);
            write_archive(&archive, format, &windows);
            validate(&archive, format).unwrap();
            let extracted = directory.path().join("extracted");
            fs::create_dir(&extracted).unwrap();
            extract_archive(
                &archive,
                format,
                fs::metadata(&archive).unwrap().len(),
                &extracted,
                &CancellationToken::default(),
                &mut |_| {},
            )
            .unwrap();
            assert_eq!(
                fs::read(extracted.join("windows/data.img")).unwrap(),
                b"disk"
            );
        }
    }

    #[test]
    fn streaming_pipeline_preserves_sparse_disk_and_reports_monotonic_progress() {
        use std::io::{Seek, SeekFrom};

        let directory = tempfile::tempdir().unwrap();
        let windows = directory.path().join("windows");
        fs::create_dir(&windows).unwrap();
        let disk_path = windows.join("disk.raw");
        let mut disk = File::create(&disk_path).unwrap();
        disk.set_len(32 * 1024 * 1024).unwrap();
        disk.seek(SeekFrom::Start(31 * 1024 * 1024)).unwrap();
        disk.write_all(b"sparse-tail").unwrap();
        disk.sync_all().unwrap();

        let allocated = storage::allocated_directory_size(&windows).max(1);
        let partial = directory.path().join(".snapshot.partial");
        let mut updates = Vec::new();
        let (archive_bytes, _) = stream_zstd_archive(
            directory.path(),
            &partial,
            allocated,
            &CancellationToken::default(),
            &mut |update| updates.push(update),
        )
        .unwrap();
        assert_eq!(archive_bytes, fs::metadata(&partial).unwrap().len());
        assert!(updates
            .windows(2)
            .all(|pair| pair[0].current <= pair[1].current));
        assert_eq!(updates.last().unwrap().current, allocated);
        validate(&partial, SnapshotArchiveFormat::TarZstd).unwrap();

        let extracted = directory.path().join("roundtrip");
        fs::create_dir(&extracted).unwrap();
        extract_archive(
            &partial,
            SnapshotArchiveFormat::TarZstd,
            archive_bytes,
            &extracted,
            &CancellationToken::default(),
            &mut |_| {},
        )
        .unwrap();
        let restored = extracted.join("windows/disk.raw");
        assert_eq!(fs::metadata(&restored).unwrap().len(), 32 * 1024 * 1024);
        let mut restored = File::open(restored).unwrap();
        restored.seek(SeekFrom::Start(31 * 1024 * 1024)).unwrap();
        let mut tail = [0_u8; 11];
        restored.read_exact(&mut tail).unwrap();
        assert_eq!(&tail, b"sparse-tail");
    }

    #[test]
    fn rejects_parent_directory_traversal() {
        let directory = tempfile::tempdir().unwrap();
        let archive = directory.path().join("unsafe.tar.zst");
        let file = File::create(&archive).unwrap();
        let writer = zstd::stream::write::Encoder::new(file, 1)
            .unwrap()
            .auto_finish();
        let mut builder = tar::Builder::new(writer);
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_mode(0o600);
        header.set_size(1);
        let name = b"../outside";
        header.as_mut_bytes()[..name.len()].copy_from_slice(name);
        header.set_cksum();
        builder.append(&header, &b"x"[..]).unwrap();
        builder.finish().unwrap();
        drop(builder);
        assert!(validate(&archive, SnapshotArchiveFormat::TarZstd).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn rejects_archives_with_symbolic_links() {
        let directory = tempfile::tempdir().unwrap();
        let archive = directory.path().join("snapshot.tar.zst");
        let file = File::create(&archive).unwrap();
        let writer = zstd::stream::write::Encoder::new(file, 1)
            .unwrap()
            .auto_finish();
        let mut builder = tar::Builder::new(writer);
        let mut directory_header = tar::Header::new_gnu();
        directory_header.set_entry_type(tar::EntryType::Directory);
        directory_header.set_mode(0o755);
        directory_header.set_size(0);
        directory_header.set_cksum();
        builder
            .append_data(&mut directory_header, "windows", io::empty())
            .unwrap();
        let mut link_header = tar::Header::new_gnu();
        link_header.set_entry_type(tar::EntryType::Symlink);
        link_header.set_mode(0o777);
        link_header.set_size(0);
        link_header.set_link_name("/tmp").unwrap();
        link_header.set_cksum();
        builder
            .append_data(&mut link_header, "windows/link", io::empty())
            .unwrap();
        builder.finish().unwrap();
        drop(builder);
        assert!(validate(&archive, SnapshotArchiveFormat::TarZstd).is_err());
    }

    #[test]
    fn legacy_metadata_defaults_to_gzip() {
        let value = serde_json::json!({
            "schemaVersion": 1,
            "id": Uuid::new_v4().to_string(),
            "instanceId": Uuid::new_v4().to_string(),
            "name": "Legacy",
            "note": "",
            "createdAt": Utc::now().to_rfc3339(),
            "diskGb": 64,
            "archiveFilename": "legacy.tar.gz",
            "archiveBytes": 10,
            "archiveSha256": "abc"
        });
        let metadata: SnapshotMetadata = serde_json::from_value(value).unwrap();
        assert_eq!(metadata.archive_format, SnapshotArchiveFormat::TarGzip);
        assert_eq!(metadata.compression_level, None);
        assert_eq!(metadata.source_allocated_bytes, 0);
    }

    #[test]
    fn cancellation_token_is_observable() {
        let token = CancellationToken::default();
        assert!(token.check().is_ok());
        token.cancel();
        assert!(matches!(token.check(), Err(AppError::Cancelled)));
    }

    #[test]
    fn rollback_pruning_keeps_the_three_newest_timestamps() {
        let directory = tempfile::tempdir().unwrap();
        let rollbacks = directory.path().join("rollbacks");
        fs::create_dir(&rollbacks).unwrap();
        let instance_id = Uuid::new_v4().to_string();
        let mut ids = Vec::new();
        for day in [4, 1, 3, 2] {
            let id = Uuid::new_v4().to_string();
            let path = rollbacks.join(&id);
            fs::create_dir(&path).unwrap();
            fs::create_dir(path.join("windows")).unwrap();
            storage::atomic_json(
                &path.join("rollback.json"),
                &RollbackMetadata {
                    id: id.clone(),
                    instance_id: instance_id.clone(),
                    created_at: format!("2026-07-{day:02}T12:00:00Z"),
                    source_snapshot_id: Uuid::new_v4().to_string(),
                    credential_revision: None,
                    created_by: "test".into(),
                },
            )
            .unwrap();
            ids.push((day, id));
        }

        prune_rollbacks(&rollbacks, 3);

        for (day, id) in ids {
            assert_eq!(
                rollbacks.join(id).exists(),
                day != 1,
                "retention should be based on created_at"
            );
        }
    }
}
