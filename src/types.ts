export type TransferMode = "copy" | "move" | "reference";
export type PayloadKind = "none" | "file" | "folder";
export type NetworkMode = "local" | "lan" | "allInterfaces";
export type RuntimeState =
  | "running"
  | "paused"
  | "stopped"
  | "creating"
  | "missing"
  | "error";

export interface NetworkInterface {
  name: string;
  address: string;
}

export interface HostInfo {
  instancesRoot: string;
  dockerInstalled: boolean;
  dockerAccessible: boolean;
  dockerVersion?: string;
  dockerDetail: string;
  composeAvailable: boolean;
  composeVersion?: string;
  kvmAvailable: boolean;
  cpuThreads: number;
  memoryBytes: number;
  storageFreeBytes: number;
  interfaces: NetworkInterface[];
}

export interface PayloadManifest {
  kind: PayloadKind;
  sourceName?: string;
  fileCount: number;
  totalBytes: number;
  sha256?: string;
}

export interface InstanceConfig {
  schemaVersion: number;
  id: string;
  name: string;
  description: string;
  createdAt: string;
  updatedAt: string;
  image: string;
  composeProject: string;
  containerName: string;
  diskGb: number;
  ramGb: number;
  cpuCores: number;
  username: string;
  networkMode: NetworkMode;
  bindAddress: string;
  webPort: number;
  rdpPort: number;
  webProtected: boolean;
  isoFilename: string;
  isoBytes: number;
  isoSha256: string;
  payload: PayloadManifest;
  windowsEdition: string;
  provisioningFinalized: boolean;
  isoMediaId?: string;
  packageMediaId?: string;
}

export interface InstanceSummary extends InstanceConfig {
  runtimeState: RuntimeState;
  runtimeDetail: string;
  diskBytesUsed: number;
  snapshotCount: number;
  consoleUrl: string;
  rdpAddress: string;
}

export interface CreateInstanceRequest {
  name: string;
  description: string;
  isoPath: string;
  isoTransfer: TransferMode;
  payloadKind: PayloadKind;
  payloadPath?: string;
  payloadTransfer: TransferMode;
  diskGb: number;
  ramGb: number;
  cpuCores: number;
  username: string;
  windowsPassword: string;
  networkMode: NetworkMode;
  bindAddress?: string;
  webPort?: number;
  rdpPort?: number;
  webPassword?: string;
  isoMediaId?: string;
  packageMediaId?: string;
}

export interface UpdateInstanceRequest {
  instanceId: string;
  name: string;
  description: string;
  diskGb: number;
  ramGb: number;
  cpuCores: number;
  networkMode: NetworkMode;
  bindAddress?: string;
  webPort: number;
  rdpPort: number;
  webPassword?: string;
}

export interface SnapshotMetadata {
  schemaVersion: number;
  id: string;
  instanceId: string;
  name: string;
  note: string;
  createdAt: string;
  diskGb: number;
  archiveFilename: string;
  archiveBytes: number;
  archiveSha256: string;
  archiveFormat: "tarGzip" | "tarZstd";
  compressionLevel?: number;
  sourceAllocatedBytes: number;
  owner: "admin" | "fellow";
  protected: boolean;
  fellowVisible: boolean;
  createdBy: string;
  credentialRevision?: string;
}

export interface AbandonedSnapshotPartial {
  id: string;
  filename: string;
  bytes: number;
  modifiedAt: string;
  active: boolean;
}

export interface OperationProgress {
  operationId: string;
  phase: string;
  current: number;
  total: number;
  message: string;
  outputBytes: number;
  bytesPerSecond: number;
  etaSeconds?: number | null;
  cancellable: boolean;
}

export interface DiagnosticReport {
  generatedAt: string;
  host: HostInfo;
  instanceId?: string;
  composeConfigValid?: boolean;
  composeOutput?: string;
  containerLogs?: string;
  operationLog?: string;
  notes: string[];
}

export interface InstanceEventResult {
  instanceId: string;
  state: RuntimeState;
  detail: string;
}
