use crate::storage;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};
use walkdir::WalkDir;

const INDEX_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MediaKind {
    Iso,
    Package,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaItem {
    pub id: String,
    pub kind: MediaKind,
    pub filename: String,
    pub relative_path: String,
    pub bytes: u64,
    pub sha256: String,
    pub modified_at: String,
    pub version_label: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaIndex {
    pub version: u32,
    pub scanned_at: String,
    pub items: Vec<MediaItem>,
}

#[derive(Clone)]
pub struct MediaCatalog {
    root: PathBuf,
    index_path: PathBuf,
}

impl MediaCatalog {
    pub fn new(root: PathBuf, data_root: &Path) -> Result<Self, String> {
        if !root.is_absolute() {
            return Err("WINDOCKER_MEDIA_ROOT must be an absolute path".into());
        }
        Ok(Self {
            root,
            index_path: data_root.join("media-index.json"),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn read(&self) -> Result<MediaIndex, String> {
        if !self.index_path.exists() {
            return Ok(MediaIndex {
                version: INDEX_VERSION,
                scanned_at: String::new(),
                items: Vec::new(),
            });
        }
        let bytes = fs::read(&self.index_path)
            .map_err(|error| format!("could not read media catalog: {error}"))?;
        let index: MediaIndex = serde_json::from_slice(&bytes)
            .map_err(|error| format!("media catalog is invalid: {error}"))?;
        if index.version != INDEX_VERSION {
            return Err("media catalog version is not supported; rescan media".into());
        }
        Ok(index)
    }

    pub fn rescan(&self) -> Result<MediaIndex, String> {
        let canonical_root = self.root.canonicalize().map_err(|error| {
            format!("could not open media root {}: {error}", self.root.display())
        })?;
        let mut items = Vec::new();
        for entry in WalkDir::new(&canonical_root).follow_links(false) {
            let entry = entry.map_err(|error| format!("could not scan media root: {error}"))?;
            if entry.depth() == 0 || entry.file_type().is_dir() {
                continue;
            }
            if entry.file_type().is_symlink() || !entry.file_type().is_file() {
                continue;
            }
            let path = entry.path();
            let filename = path
                .file_name()
                .and_then(|value| value.to_str())
                .ok_or_else(|| "media filename is not valid UTF-8".to_string())?
                .to_string();
            let lowercase = filename.to_ascii_lowercase();
            let kind = if lowercase.ends_with(".iso") {
                MediaKind::Iso
            } else if lowercase.ends_with(".msix") {
                MediaKind::Package
            } else {
                continue;
            };
            let canonical = path.canonicalize().map_err(|error| {
                format!("could not resolve media file {}: {error}", path.display())
            })?;
            if !canonical.starts_with(&canonical_root) {
                return Err(format!(
                    "media file escapes the configured root: {}",
                    path.display()
                ));
            }
            let metadata = canonical.metadata().map_err(|error| {
                format!("could not inspect media file {}: {error}", path.display())
            })?;
            if kind == MediaKind::Iso {
                storage::validate_iso(&canonical).map_err(|error| error.to_string())?;
            }
            if kind == MediaKind::Package && metadata.len() == 0 {
                return Err(format!("application package is empty: {}", path.display()));
            }
            let relative = canonical
                .strip_prefix(&canonical_root)
                .map_err(|_| "media file is outside the configured root".to_string())?;
            let relative_path = relative.to_string_lossy().into_owned();
            let sha256 = hash_file(&canonical)?;
            let modified_at = metadata
                .modified()
                .ok()
                .map(chrono::DateTime::<Utc>::from)
                .unwrap_or_else(Utc::now)
                .to_rfc3339();
            items.push(MediaItem {
                id: catalog_item_id(kind, &relative_path, &sha256),
                kind,
                filename: filename.clone(),
                relative_path,
                bytes: metadata.len(),
                sha256,
                modified_at,
                version_label: (kind == MediaKind::Package)
                    .then(|| package_version_label(&filename)),
            });
        }
        items.sort_by(|left, right| {
            left.kind.cmp(&right.kind).then_with(|| {
                left.filename
                    .to_ascii_lowercase()
                    .cmp(&right.filename.to_ascii_lowercase())
            })
        });
        let index = MediaIndex {
            version: INDEX_VERSION,
            scanned_at: Utc::now().to_rfc3339(),
            items,
        };
        let bytes = serde_json::to_vec_pretty(&index)
            .map_err(|error| format!("could not serialize media catalog: {error}"))?;
        storage::atomic_write(&self.index_path, &bytes, true).map_err(|error| error.to_string())?;
        Ok(index)
    }

    pub fn resolve(&self, id: &str, kind: MediaKind) -> Result<(MediaItem, PathBuf), String> {
        let index = self.read()?;
        let item = index
            .items
            .into_iter()
            .find(|item| item.id == id && item.kind == kind)
            .ok_or_else(|| "selected media is not in the current server catalog".to_string())?;
        let canonical_root = self
            .root
            .canonicalize()
            .map_err(|error| format!("could not open media root: {error}"))?;
        let path = canonical_root.join(&item.relative_path);
        let metadata = fs::symlink_metadata(&path)
            .map_err(|_| "selected media no longer exists; rescan media".to_string())?;
        if metadata.file_type().is_symlink() || !metadata.is_file() || metadata.len() != item.bytes
        {
            return Err("selected media changed after it was indexed; rescan media".into());
        }
        let canonical = path
            .canonicalize()
            .map_err(|_| "selected media could not be resolved; rescan media".to_string())?;
        if !canonical.starts_with(&canonical_root) {
            return Err("selected media escapes the configured server media root".into());
        }
        if hash_file(&canonical)? != item.sha256 {
            return Err("selected media content changed after it was indexed; rescan media".into());
        }
        Ok((item, canonical))
    }
}

fn catalog_item_id(kind: MediaKind, relative_path: &str, content_sha256: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(match kind {
        MediaKind::Iso => b"iso".as_slice(),
        MediaKind::Package => b"package".as_slice(),
    });
    digest.update([0]);
    digest.update(relative_path.as_bytes());
    digest.update([0]);
    digest.update(content_sha256.as_bytes());
    format!(
        "{}:{}",
        match kind {
            MediaKind::Iso => "iso",
            MediaKind::Package => "package",
        },
        hex::encode(digest.finalize())
    )
}

fn hash_file(path: &Path) -> Result<String, String> {
    let mut file = File::open(path)
        .map_err(|error| format!("could not open media file {}: {error}", path.display()))?;
    let mut digest = Sha256::new();
    let mut buffer = vec![0_u8; 1024 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| format!("could not read media file {}: {error}", path.display()))?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    Ok(hex::encode(digest.finalize()))
}

fn package_version_label(filename: &str) -> String {
    let stem = filename
        .rsplit_once('.')
        .filter(|(_, extension)| extension.eq_ignore_ascii_case("msix"))
        .map(|(stem, _)| stem)
        .unwrap_or(filename);
    let candidate = stem
        .split(|character: char| !(character.is_ascii_digit() || character == '.'))
        .filter(|value| {
            value.matches('.').count() >= 1 && value.chars().any(|c| c.is_ascii_digit())
        })
        .max_by_key(|value| value.len());
    candidate
        .unwrap_or("Version in package manifest")
        .to_string()
}

impl Ord for MediaKind {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (*self as u8).cmp(&(*other as u8))
    }
}

impl PartialOrd for MediaKind {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_readable_version_hint_without_changing_filename() {
        assert_eq!(package_version_label("Example_2.15.7_x64.msix"), "2.15.7");
        assert_eq!(
            package_version_label("Example.msix"),
            "Version in package manifest"
        );
        assert_eq!(package_version_label("Example_3.1.4_x64.MSIX"), "3.1.4");
    }

    #[test]
    fn catalog_ids_distinguish_identical_files_at_different_paths() {
        assert_ne!(
            catalog_item_id(MediaKind::Package, "a/Example.msix", "same"),
            catalog_item_id(MediaKind::Package, "b/Example.msix", "same")
        );
    }
}
