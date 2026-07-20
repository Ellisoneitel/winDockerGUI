use crate::{
    error::{AppError, AppResult},
    models::{
        CreateInstanceRequest, InstanceConfig, PayloadKind, PayloadManifest, SnapshotMetadata,
        TransferMode,
    },
};
use chrono::Utc;
use fs2::FileExt;
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    env,
    ffi::OsStr,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Component, Path, PathBuf},
};
use uuid::Uuid;
use walkdir::WalkDir;

pub const CONFIG_FILE: &str = "instance.json";
pub const ENV_FILE: &str = ".env";
pub const COMPOSE_FILE: &str = "compose.yaml";

pub struct LibraryLock(File);

impl Drop for LibraryLock {
    fn drop(&mut self) {
        let _ = FileExt::unlock(&self.0);
    }
}

pub struct ImportedSources {
    pub iso_filename: String,
    pub iso_bytes: u64,
    pub iso_sha256: String,
    pub payload: PayloadManifest,
    pub cleanup_after_commit: Vec<PathBuf>,
}

pub fn default_instances_root() -> PathBuf {
    if let Some(value) = env::var_os("WINDOCKER_GUI_INSTANCES") {
        return PathBuf::from(value);
    }

    if let Ok(current) = env::current_dir() {
        if current.join("package.json").is_file() && current.join("src-tauri").is_dir() {
            return current.join("instances");
        }
    }

    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("windocker-studio")
        .join("instances")
}

pub fn ensure_root(root: &Path) -> AppResult<()> {
    fs::create_dir_all(root).map_err(|error| AppError::io(root, error))?;
    fs::create_dir_all(root.join(".trash"))
        .map_err(|error| AppError::io(root.join(".trash"), error))?;
    Ok(())
}

pub fn lock_library(root: &Path) -> AppResult<LibraryLock> {
    ensure_root(root)?;
    let path = root.join(".windocker.lock");
    let mut options = OpenOptions::new();
    options.create(true).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options
        .open(&path)
        .map_err(|error| AppError::io(&path, error))?;
    file.try_lock_exclusive().map_err(|_| {
        AppError::InvalidState(
            "another WinDocker Studio process is modifying this instances directory".into(),
        )
    })?;
    Ok(LibraryLock(file))
}

pub fn lock_instance(instance_path: &Path) -> AppResult<LibraryLock> {
    let path = instance_path.join(".windocker-instance.lock");
    let mut options = OpenOptions::new();
    options.create(true).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options
        .open(&path)
        .map_err(|error| AppError::io(&path, error))?;
    file.try_lock_exclusive().map_err(|_| {
        AppError::InvalidState(
            "another WinDocker Studio process is already modifying this instance".into(),
        )
    })?;
    Ok(LibraryLock(file))
}

pub fn append_audit(instance_path: &Path, event: &str, detail: &str) -> AppResult<()> {
    let logs = instance_path.join("logs");
    fs::create_dir_all(&logs).map_err(|error| AppError::io(&logs, error))?;
    let path = logs.join("operations.log");
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&path)
        .map_err(|error| AppError::io(&path, error))?;
    let safe_event = event
        .chars()
        .map(|character| {
            if matches!(character, '\n' | '\r' | '\t') {
                ' '
            } else {
                character
            }
        })
        .collect::<String>();
    let safe_detail = detail
        .chars()
        .map(|character| {
            if matches!(character, '\n' | '\r' | '\t') {
                ' '
            } else {
                character
            }
        })
        .collect::<String>();
    writeln!(
        file,
        "{}\t{}\t{}",
        Utc::now().to_rfc3339(),
        safe_event,
        safe_detail
    )
    .map_err(|error| AppError::io(&path, error))?;
    Ok(())
}

pub fn validate_instance_id(id: &str) -> AppResult<()> {
    Uuid::parse_str(id)
        .map(|_| ())
        .map_err(|_| AppError::Validation("invalid instance identifier".into()))
}

pub fn instance_path(root: &Path, id: &str) -> AppResult<PathBuf> {
    validate_instance_id(id)?;
    let path = root.join(id);
    if !path.is_dir() {
        return Err(AppError::InstanceNotFound(id.to_string()));
    }
    Ok(path)
}

pub fn read_instance(path: &Path) -> AppResult<InstanceConfig> {
    read_json(&path.join(CONFIG_FILE))
}

pub fn write_instance(path: &Path, config: &InstanceConfig) -> AppResult<()> {
    atomic_json(&path.join(CONFIG_FILE), config)
}

pub fn read_snapshot(path: &Path) -> AppResult<SnapshotMetadata> {
    read_json(path)
}

pub fn write_snapshot(path: &Path, snapshot: &SnapshotMetadata) -> AppResult<()> {
    atomic_json(path, snapshot)
}

pub fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> AppResult<T> {
    let bytes = fs::read(path).map_err(|error| AppError::io(path, error))?;
    serde_json::from_slice(&bytes).map_err(Into::into)
}

pub fn atomic_json<T: serde::Serialize>(path: &Path, value: &T) -> AppResult<()> {
    let bytes = serde_json::to_vec_pretty(value)?;
    atomic_write(path, &bytes, false)
}

pub fn atomic_write(path: &Path, bytes: &[u8], private: bool) -> AppResult<()> {
    let parent = path
        .parent()
        .ok_or_else(|| AppError::Config(format!("invalid path: {}", path.display())))?;
    fs::create_dir_all(parent).map_err(|error| AppError::io(parent, error))?;
    let temporary = parent.join(format!(
        ".{}.{}.tmp",
        path.file_name().and_then(OsStr::to_str).unwrap_or("write"),
        Uuid::new_v4()
    ));

    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        if private {
            options.mode(0o600);
        }
    }
    let mut file = options
        .open(&temporary)
        .map_err(|error| AppError::io(&temporary, error))?;
    file.write_all(bytes)
        .map_err(|error| AppError::io(&temporary, error))?;
    file.sync_all()
        .map_err(|error| AppError::io(&temporary, error))?;
    drop(file);
    fs::rename(&temporary, path).map_err(|error| AppError::io(path, error))?;
    Ok(())
}

pub fn validate_iso(path: &Path) -> AppResult<(String, u64)> {
    let canonical = path
        .canonicalize()
        .map_err(|error| AppError::io(path, error))?;
    let metadata = fs::metadata(&canonical).map_err(|error| AppError::io(&canonical, error))?;
    if !metadata.is_file() {
        return Err(AppError::Validation(
            "the selected Windows ISO is not a regular file".into(),
        ));
    }
    if metadata.len() < 100 * 1024 * 1024 {
        return Err(AppError::Validation(
            "the selected ISO is smaller than 100 MB and does not look like Windows installation media"
                .into(),
        ));
    }
    let name = canonical
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or_else(|| AppError::Validation("the ISO filename is not valid UTF-8".into()))?
        .to_string();
    if !name.to_ascii_lowercase().ends_with(".iso") {
        return Err(AppError::Validation(
            "select a Windows installation file with an .iso extension".into(),
        ));
    }

    // ISO-9660 volume descriptors begin at sector 16. Windows media normally contains
    // the CD001 standard identifier there even when UDF is also present.
    let mut file = File::open(&canonical).map_err(|error| AppError::io(&canonical, error))?;
    let mut header = vec![0_u8; 32_768 + 7];
    file.read_exact(&mut header)
        .map_err(|error| AppError::io(&canonical, error))?;
    if &header[32_769..32_774] != b"CD001" {
        return Err(AppError::Validation(
            "the selected file does not contain a recognizable ISO-9660 volume descriptor".into(),
        ));
    }
    Ok((name, metadata.len()))
}

pub fn validate_display_name(value: &str, field: &str) -> AppResult<String> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > 80 {
        return Err(AppError::Validation(format!(
            "{field} must contain between 1 and 80 characters"
        )));
    }
    if value.chars().any(char::is_control) {
        return Err(AppError::Validation(format!(
            "{field} cannot contain control characters"
        )));
    }
    Ok(value.to_string())
}

pub fn validate_windows_identity(username: &str) -> AppResult<()> {
    let identity = regex::Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,19}$").unwrap();
    if !identity.is_match(username) {
        return Err(AppError::Validation(
            "the Windows username must be 1-20 letters, numbers, dots, underscores, or hyphens"
                .into(),
        ));
    }
    Ok(())
}

pub fn import_sources<F>(
    request: &CreateInstanceRequest,
    staging: &Path,
    root: &Path,
    mut progress: F,
) -> AppResult<ImportedSources>
where
    F: FnMut(&str, u64, u64, &str),
{
    let iso_source = PathBuf::from(&request.iso_path);
    let iso_canonical = iso_source
        .canonicalize()
        .map_err(|error| AppError::io(&iso_source, error))?;
    reject_source_inside_root(&iso_canonical, root)?;
    let (iso_filename, iso_bytes) = validate_iso(&iso_canonical)?;

    let payload_source = match request.payload_kind {
        PayloadKind::None => None,
        _ => {
            let source = request.payload_path.as_ref().ok_or_else(|| {
                AppError::Validation("choose a payload file or folder, or select no payload".into())
            })?;
            let canonical = PathBuf::from(source)
                .canonicalize()
                .map_err(|error| AppError::io(source, error))?;
            reject_source_inside_root(&canonical, root)?;
            Some(canonical)
        }
    };

    let payload_bytes = match (&request.payload_kind, &payload_source) {
        (PayloadKind::None, _) => 0,
        (PayloadKind::File, Some(path)) => {
            if !path.is_file() {
                return Err(AppError::Validation(
                    "the payload must be a regular file".into(),
                ));
            }
            fs::metadata(path)
                .map_err(|error| AppError::io(path, error))?
                .len()
        }
        (PayloadKind::Folder, Some(path)) => {
            if !path.is_dir() {
                return Err(AppError::Validation("the payload must be a folder".into()));
            }
            scan_payload(path)?.0
        }
        _ => {
            return Err(AppError::Validation(
                "the selected payload type does not match the selected path".into(),
            ))
        }
    };

    let iso_required = if request.iso_transfer == TransferMode::Reference {
        0
    } else {
        iso_bytes
    };
    let dispatcher_reserve = if request.iso_transfer == TransferMode::Reference {
        100 * 1024 * 1024 * 1024
    } else {
        0
    };
    let required = iso_required
        .saturating_add(payload_bytes)
        .saturating_add(512 * 1024 * 1024)
        .saturating_add(dispatcher_reserve);
    let free = fs2::available_space(root).map_err(|error| AppError::io(root, error))?;
    if free < required {
        return Err(AppError::Validation(format!(
            "not enough free space to import the selected media (need at least {}, have {})",
            human_bytes(required),
            human_bytes(free)
        )));
    }

    fs::create_dir_all(staging.join("media"))
        .map_err(|error| AppError::io(staging.join("media"), error))?;
    fs::create_dir_all(staging.join("oem/Payload"))
        .map_err(|error| AppError::io(staging.join("oem/Payload"), error))?;
    fs::create_dir_all(staging.join("windows"))
        .map_err(|error| AppError::io(staging.join("windows"), error))?;
    fs::create_dir_all(staging.join("snapshots"))
        .map_err(|error| AppError::io(staging.join("snapshots"), error))?;
    fs::create_dir_all(staging.join("logs"))
        .map_err(|error| AppError::io(staging.join("logs"), error))?;
    fs::create_dir_all(staging.join("rollbacks"))
        .map_err(|error| AppError::io(staging.join("rollbacks"), error))?;

    let iso_destination = staging.join("media/windows.iso");
    let iso_hash = if request.iso_transfer == TransferMode::Reference {
        progress("iso", 0, iso_bytes, "Referencing the central Windows ISO");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&iso_canonical, &iso_destination)
            .map_err(|error| AppError::io(&iso_destination, error))?;
        #[cfg(not(unix))]
        fs::hard_link(&iso_canonical, &iso_destination)
            .map_err(|error| AppError::io(&iso_destination, error))?;
        hash_file(&iso_canonical, |current| {
            progress(
                "iso",
                current,
                iso_bytes,
                "Verifying the central Windows ISO",
            )
        })?
    } else {
        progress("iso", 0, iso_bytes, "Copying Windows ISO");
        copy_file_hashed(&iso_canonical, &iso_destination, |current| {
            progress("iso", current, iso_bytes, "Copying Windows ISO")
        })?
    };

    let mut cleanup_after_commit = Vec::new();
    if request.iso_transfer == TransferMode::Move {
        cleanup_after_commit.push(iso_canonical);
    }

    let payload = match (&request.payload_kind, payload_source.as_ref()) {
        (PayloadKind::None, _) => PayloadManifest {
            kind: PayloadKind::None,
            source_name: None,
            file_count: 0,
            total_bytes: 0,
            sha256: None,
        },
        (PayloadKind::File, Some(source)) => {
            let filename = safe_filename(source)?;
            validate_windows_component(&filename)?;
            progress("payload", 0, payload_bytes, "Copying payload file");
            let hash = copy_file_hashed(
                source,
                &staging.join("oem/Payload").join(&filename),
                |current| progress("payload", current, payload_bytes, "Copying payload file"),
            )?;
            if request.payload_transfer == TransferMode::Move {
                cleanup_after_commit.push(source.clone());
            }
            PayloadManifest {
                kind: PayloadKind::File,
                source_name: Some(filename),
                file_count: 1,
                total_bytes: payload_bytes,
                sha256: Some(hash),
            }
        }
        (PayloadKind::Folder, Some(source)) => {
            progress("payload", 0, payload_bytes, "Copying payload folder");
            let (count, bytes, hash) =
                copy_payload_folder(source, &staging.join("oem/Payload"), |current| {
                    progress("payload", current, payload_bytes, "Copying payload folder")
                })?;
            if request.payload_transfer == TransferMode::Move {
                cleanup_after_commit.push(source.clone());
            }
            PayloadManifest {
                kind: PayloadKind::Folder,
                source_name: source
                    .file_name()
                    .and_then(OsStr::to_str)
                    .map(str::to_string),
                file_count: count,
                total_bytes: bytes,
                sha256: Some(hash),
            }
        }
        _ => unreachable!(),
    };

    Ok(ImportedSources {
        iso_filename,
        iso_bytes,
        iso_sha256: iso_hash,
        payload,
        cleanup_after_commit,
    })
}

pub fn perform_move_cleanup(paths: &[PathBuf]) -> Vec<String> {
    let mut warnings = Vec::new();
    for path in paths {
        let result = if path.is_dir() {
            fs::remove_dir_all(path)
        } else {
            fs::remove_file(path)
        };
        if let Err(error) = result {
            warnings.push(format!(
                "the instance was created, but the original {} could not be removed: {error}",
                path.display()
            ));
        }
    }
    warnings
}

fn reject_source_inside_root(source: &Path, root: &Path) -> AppResult<()> {
    let canonical_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    if source.starts_with(&canonical_root) {
        return Err(AppError::Validation(
            "source media cannot be selected from inside the managed instances directory".into(),
        ));
    }
    Ok(())
}

fn scan_payload(source: &Path) -> AppResult<(u64, u64)> {
    let mut total = 0_u64;
    let mut count = 0_u64;
    let mut collisions = HashSet::new();
    for entry in WalkDir::new(source).follow_links(false) {
        let entry = entry.map_err(|error| AppError::Validation(error.to_string()))?;
        if entry.path() == source {
            continue;
        }
        let relative = entry
            .path()
            .strip_prefix(source)
            .map_err(|_| AppError::Validation("invalid payload path".into()))?;
        validate_relative_payload_path(relative)?;
        let folded = relative.to_string_lossy().replace('\\', "/").to_lowercase();
        if !collisions.insert(folded) {
            return Err(AppError::Validation(format!(
                "the payload has paths that collide on Windows: {}",
                relative.display()
            )));
        }
        let file_type = entry.file_type();
        if file_type.is_dir() {
            continue;
        }
        if file_type.is_symlink() {
            let target = entry
                .path()
                .canonicalize()
                .map_err(|error| AppError::io(entry.path(), error))?;
            if !target.starts_with(source) || !target.is_file() {
                return Err(AppError::Validation(format!(
                    "payload symlink must point to a file inside the selected folder: {}",
                    relative.display()
                )));
            }
            total = total.saturating_add(
                fs::metadata(&target)
                    .map_err(|error| AppError::io(&target, error))?
                    .len(),
            );
            count += 1;
        } else if file_type.is_file() {
            total = total.saturating_add(
                entry
                    .metadata()
                    .map_err(|e| {
                        AppError::Validation(format!(
                            "cannot inspect {}: {e}",
                            entry.path().display()
                        ))
                    })?
                    .len(),
            );
            count += 1;
        } else {
            return Err(AppError::Validation(format!(
                "payload contains an unsupported special file: {}",
                relative.display()
            )));
        }
    }
    Ok((total, count))
}

fn copy_payload_folder<F>(
    source: &Path,
    destination: &Path,
    mut progress: F,
) -> AppResult<(u64, u64, String)>
where
    F: FnMut(u64),
{
    let (total, expected_count) = scan_payload(source)?;
    let mut copied = 0_u64;
    let mut count = 0_u64;
    let mut manifest_hash = Sha256::new();

    let mut entries = WalkDir::new(source)
        .follow_links(false)
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| AppError::Validation(error.to_string()))?;
    entries.sort_by_key(|entry| entry.path().to_path_buf());

    for entry in entries {
        if entry.path() == source {
            continue;
        }
        let relative = entry.path().strip_prefix(source).unwrap();
        let target = destination.join(relative);
        if entry.file_type().is_dir() {
            fs::create_dir_all(&target).map_err(|error| AppError::io(&target, error))?;
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|error| AppError::io(parent, error))?;
        }
        let actual_source = if entry.file_type().is_symlink() {
            entry
                .path()
                .canonicalize()
                .map_err(|error| AppError::io(entry.path(), error))?
        } else {
            entry.path().to_path_buf()
        };
        let before = copied;
        let file_hash = copy_file_hashed(&actual_source, &target, |file_bytes| {
            copied = before.saturating_add(file_bytes);
            progress(copied);
        })?;
        manifest_hash.update(relative.to_string_lossy().replace('\\', "/").as_bytes());
        manifest_hash.update([0]);
        manifest_hash.update(file_hash.as_bytes());
        manifest_hash.update([0]);
        count += 1;
    }
    progress(total);
    debug_assert_eq!(count, expected_count);
    Ok((count, total, hex::encode(manifest_hash.finalize())))
}

pub fn copy_file_hashed<F>(source: &Path, destination: &Path, mut progress: F) -> AppResult<String>
where
    F: FnMut(u64),
{
    let mut input = File::open(source).map_err(|error| AppError::io(source, error))?;
    let mut output = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(destination)
        .map_err(|error| AppError::io(destination, error))?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0_u8; 1024 * 1024];
    let mut copied = 0_u64;
    loop {
        let read = input
            .read(&mut buffer)
            .map_err(|error| AppError::io(source, error))?;
        if read == 0 {
            break;
        }
        output
            .write_all(&buffer[..read])
            .map_err(|error| AppError::io(destination, error))?;
        hash.update(&buffer[..read]);
        copied = copied.saturating_add(read as u64);
        progress(copied);
    }
    output
        .sync_all()
        .map_err(|error| AppError::io(destination, error))?;
    Ok(hex::encode(hash.finalize()))
}

pub fn hash_file<F>(source: &Path, mut progress: F) -> AppResult<String>
where
    F: FnMut(u64),
{
    let mut input = File::open(source).map_err(|error| AppError::io(source, error))?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0_u8; 1024 * 1024];
    let mut read_total = 0_u64;
    loop {
        let read = input
            .read(&mut buffer)
            .map_err(|error| AppError::io(source, error))?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
        read_total = read_total.saturating_add(read as u64);
        progress(read_total);
    }
    Ok(hex::encode(hash.finalize()))
}

fn safe_filename(path: &Path) -> AppResult<String> {
    path.file_name()
        .and_then(OsStr::to_str)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .ok_or_else(|| AppError::Validation("payload filename is not valid UTF-8".into()))
}

fn validate_relative_payload_path(path: &Path) -> AppResult<()> {
    if path.as_os_str().to_string_lossy().chars().count() > 220 {
        return Err(AppError::Validation(format!(
            "payload path is too long for reliable use in Windows: {}",
            path.display()
        )));
    }
    for component in path.components() {
        match component {
            Component::Normal(value) => {
                let value = value.to_str().ok_or_else(|| {
                    AppError::Validation(format!(
                        "payload path is not valid UTF-8: {}",
                        path.display()
                    ))
                })?;
                validate_windows_component(value)?;
            }
            _ => {
                return Err(AppError::Validation(format!(
                    "payload contains an unsafe path: {}",
                    path.display()
                )))
            }
        }
    }
    Ok(())
}

fn validate_windows_component(value: &str) -> AppResult<()> {
    if value.is_empty()
        || value.ends_with(' ')
        || value.ends_with('.')
        || value.chars().any(|character| {
            character < ' '
                || matches!(
                    character,
                    '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'
                )
        })
    {
        return Err(AppError::Validation(format!(
            "payload name is not valid on Windows: {value}"
        )));
    }
    let stem = value
        .split('.')
        .next()
        .unwrap_or(value)
        .to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit()
            && stem.as_bytes()[3] != b'0');
    if reserved {
        return Err(AppError::Validation(format!(
            "payload uses a Windows reserved name: {value}"
        )));
    }
    Ok(())
}

pub fn allocated_directory_size(path: &Path) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        WalkDir::new(path)
            .follow_links(false)
            .into_iter()
            .filter_map(Result::ok)
            .filter_map(|entry| entry.metadata().ok())
            .map(|metadata| metadata.blocks().saturating_mul(512))
            .fold(0_u64, u64::saturating_add)
    }
    #[cfg(not(unix))]
    {
        WalkDir::new(path)
            .follow_links(false)
            .into_iter()
            .filter_map(Result::ok)
            .filter_map(|entry| entry.metadata().ok())
            .filter(|metadata| metadata.is_file())
            .map(|metadata| metadata.len())
            .fold(0_u64, u64::saturating_add)
    }
}

pub fn human_bytes(bytes: u64) -> String {
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    if bytes as f64 >= GIB {
        format!("{:.1} GiB", bytes as f64 / GIB)
    } else {
        format!("{:.1} MiB", bytes as f64 / MIB)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Seek, SeekFrom};

    #[test]
    fn rejects_windows_reserved_names() {
        assert!(validate_windows_component("CON.txt").is_err());
        assert!(validate_windows_component("LPT1").is_err());
        assert!(validate_windows_component("setup.msix").is_ok());
    }

    #[test]
    fn validates_ids_before_joining_paths() {
        assert!(validate_instance_id("../../etc").is_err());
        assert!(validate_instance_id(&Uuid::new_v4().to_string()).is_ok());
    }

    #[test]
    fn recognizes_iso_volume_descriptor() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Windows.iso");
        let mut file = File::create(&path).unwrap();
        file.set_len(101 * 1024 * 1024).unwrap();
        file.seek(SeekFrom::Start(32_769)).unwrap();
        file.write_all(b"CD001").unwrap();
        let (name, bytes) = validate_iso(&path).unwrap();
        assert_eq!(name, "Windows.iso");
        assert_eq!(bytes, 101 * 1024 * 1024);
    }

    #[test]
    fn folder_import_copies_contents_without_outer_folder() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("payload-source");
        let destination = directory.path().join("Payload");
        fs::create_dir_all(source.join("tools")).unwrap();
        fs::create_dir_all(&destination).unwrap();
        fs::write(source.join("Example.msix"), b"installer").unwrap();
        fs::write(source.join("tools/readme.txt"), b"instructions").unwrap();

        let (count, bytes, hash) = copy_payload_folder(&source, &destination, |_| {}).unwrap();
        assert_eq!(count, 2);
        assert_eq!(bytes, 21);
        assert_eq!(hash.len(), 64);
        assert_eq!(
            fs::read(destination.join("Example.msix")).unwrap(),
            b"installer"
        );
        assert!(destination.join("tools/readme.txt").is_file());
        assert!(!destination.join("payload-source").exists());
    }

    #[test]
    fn rejects_case_collisions_that_windows_cannot_represent() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(directory.path().join("Readme.txt"), b"one").unwrap();
        fs::write(directory.path().join("README.TXT"), b"two").unwrap();
        let error = scan_payload(directory.path()).unwrap_err().to_string();
        assert!(error.contains("collide on Windows"));
    }

    #[cfg(unix)]
    #[test]
    fn rejects_payload_symlinks_outside_selected_folder() {
        use std::os::unix::fs::symlink;
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("payload");
        fs::create_dir(&source).unwrap();
        let outside = directory.path().join("outside.txt");
        fs::write(&outside, b"secret").unwrap();
        symlink(&outside, source.join("link.txt")).unwrap();
        assert!(scan_payload(&source).is_err());
    }

    #[test]
    fn library_lock_prevents_concurrent_writers() {
        let directory = tempfile::tempdir().unwrap();
        let first = lock_library(directory.path()).unwrap();
        assert!(lock_library(directory.path()).is_err());
        drop(first);
        assert!(lock_library(directory.path()).is_ok());
    }

    #[test]
    fn audit_log_is_single_line_and_contains_no_injected_fields() {
        let directory = tempfile::tempdir().unwrap();
        append_audit(directory.path(), "start\nspoof", "detail\tvalue").unwrap();
        let path = directory.path().join("logs/operations.log");
        let contents = fs::read_to_string(&path).unwrap();
        assert_eq!(contents.lines().count(), 1);
        assert!(contents.contains("start spoof\tdetail value"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }
}
