use serde::{Deserialize, Serialize};

pub const SCHEMA_VERSION: u32 = 2;
pub const SNAPSHOT_SCHEMA_VERSION: u32 = 3;
pub const DEFAULT_DISK_GB: u16 = 64;
pub const MIN_DISK_GB: u16 = 64;
pub const MAX_DISK_GB: u16 = 2048;
pub const DOCKUR_IMAGE: &str =
    "dockurr/windows:5.15@sha256:09492bed67ec22998fd7dbebcf0b9fca2bb2eab5850c5617f84e3d8ecb7ddebf";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum TransferMode {
    Copy,
    Move,
    Reference,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum PayloadKind {
    None,
    File,
    Folder,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum NetworkMode {
    Local,
    Lan,
    AllInterfaces,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateInstanceRequest {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub iso_path: String,
    pub iso_transfer: TransferMode,
    pub payload_kind: PayloadKind,
    pub payload_path: Option<String>,
    pub payload_transfer: TransferMode,
    pub disk_gb: u16,
    pub ram_gb: u16,
    pub cpu_cores: u16,
    pub username: String,
    pub windows_password: String,
    pub network_mode: NetworkMode,
    pub bind_address: Option<String>,
    pub web_port: Option<u16>,
    pub rdp_port: Option<u16>,
    pub web_password: Option<String>,
    #[serde(default)]
    pub iso_media_id: Option<String>,
    #[serde(default)]
    pub package_media_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInstanceRequest {
    pub instance_id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub disk_gb: u16,
    pub ram_gb: u16,
    pub cpu_cores: u16,
    pub network_mode: NetworkMode,
    pub bind_address: Option<String>,
    pub web_port: u16,
    pub rdp_port: u16,
    pub web_password: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PayloadManifest {
    pub kind: PayloadKind,
    pub source_name: Option<String>,
    pub file_count: u64,
    pub total_bytes: u64,
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceConfig {
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    pub description: String,
    pub created_at: String,
    pub updated_at: String,
    pub image: String,
    pub compose_project: String,
    pub container_name: String,
    pub disk_gb: u16,
    pub ram_gb: u16,
    pub cpu_cores: u16,
    pub username: String,
    pub network_mode: NetworkMode,
    pub bind_address: String,
    pub web_port: u16,
    pub rdp_port: u16,
    pub web_protected: bool,
    pub iso_filename: String,
    pub iso_bytes: u64,
    pub iso_sha256: String,
    pub payload: PayloadManifest,
    #[serde(default = "default_windows_edition")]
    pub windows_edition: String,
    #[serde(default)]
    pub provisioning_finalized: bool,
    #[serde(default)]
    pub iso_media_id: Option<String>,
    #[serde(default)]
    pub package_media_id: Option<String>,
}

fn default_windows_edition() -> String {
    "Windows 11 Pro".into()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum RuntimeState {
    Running,
    Paused,
    Stopped,
    Creating,
    Missing,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceSummary {
    #[serde(flatten)]
    pub config: InstanceConfig,
    pub runtime_state: RuntimeState,
    pub runtime_detail: String,
    pub disk_bytes_used: u64,
    pub snapshot_count: usize,
    pub console_url: String,
    pub rdp_address: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotMetadata {
    pub schema_version: u32,
    pub id: String,
    pub instance_id: String,
    pub name: String,
    pub note: String,
    pub created_at: String,
    pub disk_gb: u16,
    pub archive_filename: String,
    pub archive_bytes: u64,
    pub archive_sha256: String,
    #[serde(default)]
    pub archive_format: SnapshotArchiveFormat,
    #[serde(default)]
    pub compression_level: Option<i32>,
    #[serde(default)]
    pub source_allocated_bytes: u64,
    #[serde(default)]
    pub owner: SnapshotOwner,
    #[serde(default = "default_true")]
    pub protected: bool,
    #[serde(default)]
    pub fellow_visible: bool,
    #[serde(default)]
    pub created_by: String,
    #[serde(default)]
    pub credential_revision: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum SnapshotOwner {
    Admin,
    Fellow,
}

impl Default for SnapshotOwner {
    fn default() -> Self {
        Self::Admin
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum SnapshotArchiveFormat {
    TarGzip,
    TarZstd,
}

impl Default for SnapshotArchiveFormat {
    fn default() -> Self {
        Self::TarGzip
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AbandonedSnapshotPartial {
    pub id: String,
    pub filename: String,
    pub bytes: u64,
    pub modified_at: String,
    #[serde(default)]
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateSnapshotRequest {
    pub instance_id: String,
    pub name: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub restart_after: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreSnapshotRequest {
    pub instance_id: String,
    pub snapshot_id: String,
    #[serde(default)]
    pub restart_after: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RollbackMetadata {
    pub id: String,
    pub instance_id: String,
    pub created_at: String,
    pub source_snapshot_id: String,
    #[serde(default)]
    pub credential_revision: Option<String>,
    #[serde(default)]
    pub created_by: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkInterface {
    pub name: String,
    pub address: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostInfo {
    pub instances_root: String,
    pub docker_installed: bool,
    pub docker_accessible: bool,
    pub docker_version: Option<String>,
    pub docker_detail: String,
    pub compose_available: bool,
    pub compose_version: Option<String>,
    pub kvm_available: bool,
    pub cpu_threads: usize,
    pub memory_bytes: u64,
    pub storage_free_bytes: u64,
    pub interfaces: Vec<NetworkInterface>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationProgress {
    pub operation_id: String,
    pub phase: String,
    pub current: u64,
    pub total: u64,
    pub message: String,
    #[serde(default)]
    pub output_bytes: u64,
    #[serde(default)]
    pub bytes_per_second: u64,
    pub eta_seconds: Option<u64>,
    #[serde(default)]
    pub cancellable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticReport {
    pub generated_at: String,
    pub host: HostInfo,
    pub instance_id: Option<String>,
    pub compose_config_valid: Option<bool>,
    pub compose_output: Option<String>,
    pub container_logs: Option<String>,
    pub operation_log: Option<String>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceEventResult {
    pub instance_id: String,
    pub state: RuntimeState,
    pub detail: String,
}
