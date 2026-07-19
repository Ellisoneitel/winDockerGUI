import { invoke } from "@tauri-apps/api/core";
import type {
  CreateInstanceRequest,
  AbandonedSnapshotPartial,
  DiagnosticReport,
  HostInfo,
  InstanceEventResult,
  InstanceSummary,
  SnapshotMetadata,
  UpdateInstanceRequest,
} from "./types";

export const api = {
  hostInfo: () => invoke<HostInfo>("get_host_info"),
  setInstancesRoot: (path: string) =>
    invoke<HostInfo>("set_instances_root", { path }),
  listInstances: () => invoke<InstanceSummary[]>("list_instances"),
  createInstance: (request: CreateInstanceRequest) =>
    invoke<InstanceSummary>("create_instance", { request }),
  updateInstance: (request: UpdateInstanceRequest) =>
    invoke<InstanceSummary>("update_instance", { request }),
  deleteInstance: (instanceId: string) =>
    invoke<void>("delete_instance", { instanceId }),
  start: (instanceId: string) =>
    invoke<InstanceEventResult>("start_instance", { instanceId }),
  stop: (instanceId: string) =>
    invoke<InstanceEventResult>("stop_instance", { instanceId }),
  restart: (instanceId: string) =>
    invoke<InstanceEventResult>("restart_instance", { instanceId }),
  pause: (instanceId: string) =>
    invoke<InstanceEventResult>("pause_instance", { instanceId }),
  resume: (instanceId: string) =>
    invoke<InstanceEventResult>("resume_instance", { instanceId }),
  pullImage: () => invoke<string>("pull_runtime_image"),
  listSnapshots: (instanceId: string) =>
    invoke<SnapshotMetadata[]>("list_snapshots", { instanceId }),
  listSnapshotPartials: (instanceId: string) =>
    invoke<AbandonedSnapshotPartial[]>("list_snapshot_partials", { instanceId }),
  createSnapshot: (
    instanceId: string,
    name: string,
    note: string,
    restartAfter: boolean,
  ) =>
    invoke<SnapshotMetadata>("create_snapshot", {
      request: { instanceId, name, note, restartAfter },
    }),
  restoreSnapshot: (
    instanceId: string,
    snapshotId: string,
    restartAfter: boolean,
  ) =>
    invoke<void>("restore_snapshot", {
      request: { instanceId, snapshotId, restartAfter },
    }),
  renameSnapshot: (
    instanceId: string,
    snapshotId: string,
    name: string,
    note: string,
  ) =>
    invoke<SnapshotMetadata>("rename_snapshot", {
      instanceId,
      snapshotId,
      name,
      note,
    }),
  deleteSnapshot: (instanceId: string, snapshotId: string) =>
    invoke<void>("delete_snapshot", { instanceId, snapshotId }),
  deleteSnapshotPartial: (instanceId: string, partialId: string) =>
    invoke<void>("delete_snapshot_partial", { instanceId, partialId }),
  cancelOperation: (operationId: string) =>
    invoke<void>("cancel_operation", { operationId }),
  diagnostics: (instanceId?: string) =>
    invoke<DiagnosticReport>("get_diagnostics", { instanceId }),
  launchRdp: (instanceId: string) =>
    invoke<string>("launch_rdp", { instanceId }),
  instancePath: (instanceId: string) =>
    invoke<string>("get_instance_path", { instanceId }),
};
