import type { InstanceSummary, SnapshotMetadata, UpdateInstanceRequest } from "./types";

export interface SessionInfo {
  role: "admin" | "fellow";
  instanceId?: string;
  csrfToken: string;
  expiresAt: number;
}

export interface InstancePolicy {
  instanceId: string;
  fellowSnapshotQuota: number;
  maxSnapshotBytes?: number | null;
  fellowCanStart: boolean;
  fellowCanStop: boolean;
  fellowCanRestart: boolean;
  fellowCanSnapshot: boolean;
  autoStopMinutes?: number | null;
  updatedAt: string;
}

export interface AutoStopStatus {
  configuredMinutes?: number | null;
  deadline?: string | null;
  remainingSeconds?: number | null;
}

export interface AccessGrant {
  id: string;
  instanceId: string;
  publicId: string;
  username: string;
  enabled: boolean;
  expiresAt?: number;
  credentialRevision: string;
  createdAt: string;
  updatedAt: string;
}

export interface RestoreRecord {
  id: string;
  instanceId: string;
  rollbackId: string;
  actorKind: string;
  actorId: string;
  sourceSnapshotId: string;
  previousCredentialRevision?: string;
  used: boolean;
  createdAt: string;
}

export interface AdminInstance {
  instance: InstanceSummary;
  policy: InstancePolicy;
  autoStop: AutoStopStatus;
  access?: AccessGrant;
  undo?: RestoreRecord;
  activeJob?: JobRecord;
}

export interface JobRecord {
  id: string;
  kind: string;
  instanceId?: string;
  actorKind: string;
  actorId: string;
  status: "queued" | "running" | "succeeded" | "failed" | "cancelled" | "interrupted";
  phase: string;
  current: number;
  total: number;
  outputBytes: number;
  bytesPerSecond: number;
  etaSeconds?: number;
  message: string;
  restartAfter: boolean;
  cancellable: boolean;
  integrityUncertain: boolean;
  error?: string;
  result?: unknown;
  createdAt: string;
  startedAt?: string;
  finishedAt?: string;
}

export interface FellowSnapshot extends SnapshotMetadata {
  ownerKind: "admin" | "fellow";
  protected: boolean;
  fellowVisible: boolean;
  canEdit: boolean;
  canDelete: boolean;
  reference: string;
}

export interface FellowWorkspace {
  instance: InstanceSummary;
  policy: InstancePolicy;
  autoStop: AutoStopStatus;
  snapshots: FellowSnapshot[];
  undo?: RestoreRecord;
  desktopAvailable: boolean;
  activeJob?: JobRecord;
}

export interface UploadResult {
  id: string;
  kind: "iso" | "payload-file" | "payload-folder";
  bytes: number;
  fileCount: number;
  displayName: string;
}

export interface AdminCreateRequest {
  name: string;
  description: string;
  isoUploadId: string;
  payloadUploadId?: string;
  diskGb: number;
  ramGb: number;
  cpuCores: number;
  windowsUsername: string;
  windowsPassword: string;
}

let csrfToken = "";

async function request<T>(path: string, init: RequestInit = {}): Promise<T> {
  const method = init.method?.toUpperCase() ?? "GET";
  const headers = new Headers(init.headers);
  if (init.body && !(init.body instanceof FormData)) headers.set("content-type", "application/json");
  if (!["GET", "HEAD", "OPTIONS"].includes(method) && csrfToken) headers.set("x-windocker-csrf", csrfToken);
  const response = await fetch(`/api/v1${path}`, { ...init, headers, credentials: "same-origin" });
  if (!response.ok) {
    const body = await response.json().catch(() => undefined) as { error?: { message?: string } } | undefined;
    throw new Error(body?.error?.message ?? `${response.status} ${response.statusText}`);
  }
  if (response.status === 204) return undefined as T;
  return response.json() as Promise<T>;
}

async function session(): Promise<SessionInfo> {
  const value = await request<SessionInfo>("/auth/session");
  csrfToken = value.csrfToken;
  return value;
}

async function login(path: string, body: object): Promise<SessionInfo> {
  const value = await request<SessionInfo>(path, { method: "POST", body: JSON.stringify(body) });
  csrfToken = value.csrfToken;
  return value;
}

export const webApi = {
  session,
  adminLogin: (username: string, password: string) => login("/auth/admin/login", { username, password }),
  fellowLogin: (publicId: string, username: string, password: string) => login("/auth/fellow/login", { publicId, username, password }),
  logout: async () => { await request<void>("/auth/logout", { method: "POST" }); csrfToken = ""; },
  adminInstances: () => request<AdminInstance[]>("/admin/instances"),
  adminInstance: (id: string) => request<AdminInstance>(`/admin/instances/${id}`),
  adminCreate: (body: AdminCreateRequest) => request<JobRecord>("/admin/instances", { method: "POST", body: JSON.stringify(body) }),
  adminUpdate: (id: string, body: UpdateInstanceRequest) => request<InstanceSummary>(`/admin/instances/${id}`, { method: "PATCH", body: JSON.stringify(body) }),
  adminDelete: (id: string) => request<JobRecord>(`/admin/instances/${id}`, { method: "DELETE" }),
  lifecycle: (scope: "admin" | "fellow", id: string | undefined, action: "start" | "stop" | "restart") => request<JobRecord>(scope === "admin" ? `/admin/instances/${id}/lifecycle/${action}` : `/fellow/lifecycle/${action}`, { method: "POST" }),
  adminPolicy: (id: string, body: Omit<InstancePolicy, "instanceId" | "updatedAt">) => request<InstancePolicy>(`/admin/instances/${id}/policy`, { method: "PUT", body: JSON.stringify(body) }),
  rotateAccess: (id: string, username?: string, expiresAt?: number) => request<{ grant: AccessGrant; password: string; workspaceUrl: string; shownOnce: boolean }>(`/admin/instances/${id}/access`, { method: "POST", body: JSON.stringify({ username, expiresAt }) }),
  revokeAccess: (id: string) => request<void>(`/admin/instances/${id}/access`, { method: "DELETE" }),
  adminSnapshots: (id: string) => request<SnapshotMetadata[]>(`/admin/instances/${id}/snapshots`),
  createSnapshot: (scope: "admin" | "fellow", id: string | undefined, body: { name: string; note: string; restartAfter: boolean; protected?: boolean; fellowVisible?: boolean }) => request<JobRecord>(scope === "admin" ? `/admin/instances/${id}/snapshots` : "/fellow/snapshots", { method: "POST", body: JSON.stringify(body) }),
  updateSnapshot: (scope: "admin" | "fellow", id: string | undefined, snapshotId: string, body: object) => request<SnapshotMetadata>(scope === "admin" ? `/admin/instances/${id}/snapshots/${snapshotId}` : `/fellow/snapshots/${snapshotId}`, { method: "PATCH", body: JSON.stringify(body) }),
  deleteSnapshot: (scope: "admin" | "fellow", id: string | undefined, snapshotId: string) => request<void>(scope === "admin" ? `/admin/instances/${id}/snapshots/${snapshotId}` : `/fellow/snapshots/${snapshotId}`, { method: "DELETE" }),
  restoreSnapshot: (scope: "admin" | "fellow", id: string | undefined, snapshotId: string) => request<JobRecord>(scope === "admin" ? `/admin/instances/${id}/snapshots/${snapshotId}/restore` : `/fellow/snapshots/${snapshotId}/restore`, { method: "POST" }),
  undoRestore: (scope: "admin" | "fellow", id?: string) => request<JobRecord>(scope === "admin" ? `/admin/instances/${id}/undo-restore` : "/fellow/undo-restore", { method: "POST" }),
  desktop: (scope: "admin" | "fellow", id?: string, protocol = "rdp") => request<{ url: string }>(scope === "admin" ? `/admin/instances/${id}/desktop?protocol=${protocol}` : "/fellow/desktop", { method: "POST" }),
  fellowWorkspace: () => request<FellowWorkspace>("/fellow/workspace"),
  job: (id: string) => request<JobRecord>(`/jobs/${id}`),
  activeJob: () => request<JobRecord | null>("/jobs-active"),
  cancelJob: (id: string) => request<void>(`/jobs/${id}/cancel`, { method: "POST" }),
  setJobRestart: (id: string, restartAfter: boolean) => request<void>(`/jobs/${id}/restart-after`, { method: "PUT", body: JSON.stringify({ restartAfter }) }),
  audit: (instanceId?: string) => request<Array<{ id: number; createdAt: string; actorKind: string; actorId: string; instanceId?: string; action: string; outcome: string; detail: string }>>(`/admin/audit${instanceId ? `?instance_id=${encodeURIComponent(instanceId)}` : ""}`),
};

export function uploadMedia(
  kind: UploadResult["kind"],
  files: File[],
  onProgress: (percent: number) => void,
): Promise<UploadResult> {
  const paths = uploadPaths(kind, files);
  const form = new FormData();
  form.append("manifest", JSON.stringify({ kind, paths }));
  files.forEach((file) => form.append("files", file));
  return new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    xhr.open("POST", "/api/v1/admin/media");
    if (csrfToken) xhr.setRequestHeader("x-windocker-csrf", csrfToken);
    xhr.upload.onprogress = (event) => event.lengthComputable && onProgress(Math.round((event.loaded / event.total) * 100));
    xhr.onerror = () => reject(new Error("media upload was interrupted"));
    xhr.onload = () => {
      let body: UploadResult & { error?: { message?: string } };
      try {
        body = JSON.parse(xhr.responseText || "{}") as UploadResult & { error?: { message?: string } };
      } catch {
        reject(new Error(`upload returned an invalid response (${xhr.status})`));
        return;
      }
      if (xhr.status >= 200 && xhr.status < 300) resolve(body);
      else reject(new Error(body.error?.message ?? `upload failed (${xhr.status})`));
    };
    xhr.send(form);
  });
}

function uploadPaths(kind: UploadResult["kind"], files: File[]) {
  if (kind !== "payload-folder") return files.map((file) => file.name);
  const values = files.map((file) => file.webkitRelativePath || file.name);
  const firstRoot = values[0]?.split("/")[0];
  return values.map((value) => value.startsWith(`${firstRoot}/`) ? value.slice((firstRoot?.length ?? -1) + 1) : value);
}
