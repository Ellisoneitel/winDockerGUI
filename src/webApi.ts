import type { InstanceSummary, SnapshotMetadata, UpdateInstanceRequest } from "./types";

export interface SessionInfo {
  role: "admin" | "fellow";
  instanceId?: string;
  identityEmail?: string;
  adminOverride: boolean;
  mustChangePassword: boolean;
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
  clipboardAllowed: boolean;
  clipboardDefault: boolean;
  autoStopMinutes?: number | null;
  updatedAt: string;
}

export interface InstanceReadiness {
  instanceId: string;
  state: "draft" | "installing" | "preparing" | "ready" | "assigned" | "needs-attention";
  packageStaged: boolean;
  rdpVerified: boolean;
  mediaDetached: boolean;
  baselineSnapshotId?: string;
  finalizedAt?: string;
  assignmentOverrideReason?: string;
  assignmentOverrideAt?: string;
  assignmentOverrideBy?: string;
  updatedAt: string;
}

export interface FinalizeConfirmations {
  confirmWindows11Pro: boolean;
  confirmPacificTime: boolean;
  confirmPackagePresent: boolean;
  confirmRdpDesktop: boolean;
}

export interface PresenceRecord {
  sessionId: string;
  instanceId: string;
  actorKind: "admin" | "fellow";
  email: string;
  workspaceOpen: boolean;
  desktopConnected: boolean;
  connectedAt?: string;
  lastSeenAt: string;
}

export interface MediaItem {
  id: string;
  kind: "iso" | "package";
  filename: string;
  relativePath: string;
  bytes: number;
  sha256: string;
  modifiedAt: string;
  versionLabel?: string;
}

export interface MediaIndex {
  version: number;
  scannedAt: string;
  items: MediaItem[];
}

export interface AdminAccount {
  id: string;
  email: string;
  displayName: string;
  active: boolean;
  mustChangePassword: boolean;
  createdAt: string;
  lastLoginAt?: string;
  cloudflareStatus: CloudflareMembershipStatus;
}

export type CloudflareMembershipStatus = "not-required" | "disabled" | "manual" | "observing" | "synced" | "pending" | "syncing" | "retrying" | "paused" | "error";

export interface CloudflarePolicyPreview {
  applicationName: string;
  hostname: string;
  applicationId: string;
  policyId: string;
  policyKind: "application" | "reusable";
  currentName: string;
  proposedName: string;
  currentEmails: string[];
  desiredEmails: string[];
  additions: string[];
  removals: string[];
}

export interface CloudflareSyncPreview {
  safeToManage: boolean;
  warnings: string[];
  admin: CloudflarePolicyPreview;
  fellow: CloudflarePolicyPreview;
}

export interface CloudflareSyncOverview {
  mode: "disabled" | "observe" | "manage";
  status: "disabled" | "pending" | "syncing" | "observing" | "synced" | "retrying" | "paused" | "error";
  pending: boolean;
  reason: string;
  attemptCount: number;
  nextAttemptAt?: number | null;
  lastAttemptAt?: string | null;
  lastSuccessAt?: string | null;
  lastObservedAt?: string | null;
  lastError?: string | null;
  accountId?: string | null;
  adminApplicationId?: string | null;
  adminPolicyId?: string | null;
  adminPolicyKind?: string | null;
  fellowApplicationId?: string | null;
  fellowPolicyId?: string | null;
  fellowPolicyKind?: string | null;
  desiredAdminCount: number;
  desiredFellowCount: number;
  lastBackupAt?: string | null;
  adoptedAt?: string | null;
  updatedAt: string;
  configured: boolean;
  adminHostname: string;
  fellowHostname: string;
  membershipReady: boolean;
}

export interface AccessGrant {
  id: string;
  instanceId: string;
  publicId: string;
  username: string;
  assignedEmail: string;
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
  etaSeconds?: number | null;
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

export interface AutoStopStatus {
  configuredMinutes?: number | null;
  deadline?: string | null;
  remainingSeconds?: number | null;
}

export interface AdminInstance {
  instance: InstanceSummary;
  policy: InstancePolicy;
  readiness: InstanceReadiness;
  presence: PresenceRecord[];
  autoStop: AutoStopStatus;
  access?: AccessGrant;
  undo?: RestoreRecord;
  activeJob?: JobRecord;
  cloudflareAccessStatus: CloudflareMembershipStatus;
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
  readiness: InstanceReadiness;
  policy: InstancePolicy;
  autoStop: AutoStopStatus;
  snapshots: FellowSnapshot[];
  undo?: RestoreRecord;
  desktopAvailable: boolean;
  activeJob?: JobRecord;
  presence: PresenceRecord[];
  adminConnected: boolean;
}

export interface AdminCreateRequest {
  name: string;
  description: string;
  isoMediaId: string;
  packageMediaId: string;
  diskGb: number;
  ramGb: number;
  cpuCores: number;
}

let csrfToken = "";

async function request<T>(path: string, init: RequestInit = {}): Promise<T> {
  const method = init.method?.toUpperCase() ?? "GET";
  const headers = new Headers(init.headers);
  if (init.body) headers.set("content-type", "application/json");
  if (!["GET", "HEAD", "OPTIONS"].includes(method) && csrfToken) {
    headers.set("x-windocker-csrf", csrfToken);
  }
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

const acknowledgement = (value = false) => `?acknowledgeActiveSession=${value}`;

export const webApi = {
  session,
  adminLogin: (email: string, password: string) => login("/auth/admin/login", { email, password }),
  fellowLogin: (publicId: string, username: string, password: string) => login("/auth/fellow/login", { publicId, username, password }),
  changePassword: (currentPassword: string, newPassword: string) => request<void>("/auth/admin/change-password", { method: "POST", body: JSON.stringify({ currentPassword, newPassword }) }),
  logout: async () => { await request<void>("/auth/logout", { method: "POST" }); csrfToken = ""; },
  adminInstances: () => request<AdminInstance[]>("/admin/instances"),
  adminInstance: (id: string) => request<AdminInstance>(`/admin/instances/${id}`),
  adminCreate: (body: AdminCreateRequest) => request<JobRecord>("/admin/instances", { method: "POST", body: JSON.stringify(body) }),
  adminUpdate: (id: string, body: UpdateInstanceRequest) => request<InstanceSummary>(`/admin/instances/${id}`, { method: "PATCH", body: JSON.stringify(body) }),
  adminDelete: (id: string, acknowledge = false) => request<JobRecord>(`/admin/instances/${id}${acknowledgement(acknowledge)}`, { method: "DELETE" }),
  lifecycle: (scope: "admin" | "fellow", id: string | undefined, action: "start" | "stop" | "restart", acknowledge = false) => request<JobRecord>(scope === "admin" ? `/admin/instances/${id}/lifecycle/${action}${acknowledgement(acknowledge)}` : `/fellow/lifecycle/${action}`, { method: "POST" }),
  adminPolicy: (id: string, body: Omit<InstancePolicy, "instanceId" | "updatedAt">) => request<InstancePolicy>(`/admin/instances/${id}/policy`, { method: "PUT", body: JSON.stringify(body) }),
  rotateAccess: (id: string, assignedEmail: string, username?: string, expiresAt?: number, overrideReason?: string) => request<{ grant: AccessGrant; password: string; workspaceUrl: string; shownOnce: boolean; cloudflareAccessStatus: CloudflareMembershipStatus }>(`/admin/instances/${id}/access`, { method: "POST", body: JSON.stringify({ assignedEmail, username, expiresAt, overrideReason }) }),
  revokeAccess: (id: string) => request<void>(`/admin/instances/${id}/access`, { method: "DELETE" }),
  finalize: (id: string, confirmations: FinalizeConfirmations, acknowledge = false) => request<JobRecord>(`/admin/instances/${id}/finalize`, { method: "POST", body: JSON.stringify({ acknowledgeActiveSession: acknowledge, ...confirmations }) }),
  revealCredentials: (id: string, currentPassword: string) => request<{ username: string; password: string; shownOnce: boolean }>(`/admin/instances/${id}/credentials/reveal`, { method: "POST", body: JSON.stringify({ currentPassword }) }),
  adminPresence: (id: string, desktopConnected: boolean) => request<void>(`/admin/instances/${id}/presence`, { method: "POST", body: JSON.stringify({ desktopConnected }) }),
  media: () => request<MediaIndex>("/admin/media"),
  rescanMedia: () => request<MediaIndex>("/admin/media", { method: "POST" }),
  admins: () => request<AdminAccount[]>("/admin/admins"),
  createAdmin: (email: string, displayName: string) => request<{ account: AdminAccount; temporaryPassword: string; shownOnce: boolean }>("/admin/admins", { method: "POST", body: JSON.stringify({ email, displayName }) }),
  setAdminActive: (id: string, active: boolean) => request<AdminAccount>(`/admin/admins/${id}`, { method: "PATCH", body: JSON.stringify({ active }) }),
  resetAdminPassword: (id: string) => request<{ account: AdminAccount; temporaryPassword: string; shownOnce: boolean }>(`/admin/admins/${id}/reset-password`, { method: "POST" }),
  cloudflareSync: () => request<CloudflareSyncOverview>("/admin/cloudflare-sync"),
  testCloudflareSync: () => request<CloudflareSyncPreview>("/admin/cloudflare-sync/test", { method: "POST" }),
  retryCloudflareSync: () => request<CloudflareSyncOverview>("/admin/cloudflare-sync/retry", { method: "POST" }),
  adminSnapshots: (id: string) => request<SnapshotMetadata[]>(`/admin/instances/${id}/snapshots`),
  createSnapshot: (scope: "admin" | "fellow", id: string | undefined, body: { name: string; note: string; restartAfter: boolean; protected?: boolean; fellowVisible?: boolean; acknowledgeActiveSession?: boolean }) => request<JobRecord>(scope === "admin" ? `/admin/instances/${id}/snapshots` : "/fellow/snapshots", { method: "POST", body: JSON.stringify(body) }),
  updateSnapshot: (scope: "admin" | "fellow", id: string | undefined, snapshotId: string, body: object) => request<SnapshotMetadata>(scope === "admin" ? `/admin/instances/${id}/snapshots/${snapshotId}` : `/fellow/snapshots/${snapshotId}`, { method: "PATCH", body: JSON.stringify(body) }),
  deleteSnapshot: (scope: "admin" | "fellow", id: string | undefined, snapshotId: string) => request<void>(scope === "admin" ? `/admin/instances/${id}/snapshots/${snapshotId}` : `/fellow/snapshots/${snapshotId}`, { method: "DELETE" }),
  restoreSnapshot: (scope: "admin" | "fellow", id: string | undefined, snapshotId: string, acknowledge = false) => request<JobRecord>(scope === "admin" ? `/admin/instances/${id}/snapshots/${snapshotId}/restore${acknowledgement(acknowledge)}` : `/fellow/snapshots/${snapshotId}/restore`, { method: "POST" }),
  undoRestore: (scope: "admin" | "fellow", id?: string, acknowledge = false) => request<JobRecord>(scope === "admin" ? `/admin/instances/${id}/undo-restore${acknowledgement(acknowledge)}` : "/fellow/undo-restore", { method: "POST" }),
  desktop: (scope: "admin" | "fellow", id?: string, protocol = "rdp", clipboard = false) => request<{ url: string; clipboardEnabled: boolean }>(scope === "admin" ? `/admin/instances/${id}/desktop?protocol=${protocol}&clipboard=${clipboard}` : `/fellow/desktop?clipboard=${clipboard}`, { method: "POST" }),
  fellowWorkspace: () => request<FellowWorkspace>("/fellow/workspace"),
  fellowPresence: (desktopConnected: boolean) => request<void>("/fellow/presence", { method: "POST", body: JSON.stringify({ desktopConnected }) }),
  job: (id: string) => request<JobRecord>(`/jobs/${id}`),
  activeJob: () => request<JobRecord | null>("/jobs-active"),
  cancelJob: (id: string) => request<void>(`/jobs/${id}/cancel`, { method: "POST" }),
  setJobRestart: (id: string, restartAfter: boolean) => request<void>(`/jobs/${id}/restart-after`, { method: "PUT", body: JSON.stringify({ restartAfter }) }),
  audit: (instanceId?: string) => request<Array<{ id: number; createdAt: string; actorKind: string; actorId: string; instanceId?: string; action: string; outcome: string; detail: string }>>(`/admin/audit${instanceId ? `?instance_id=${encodeURIComponent(instanceId)}` : ""}`),
};
