import { useCallback, useEffect, useRef, useState } from "react";
import {
  Archive,
  Box,
  Check,
  CircleAlert,
  CircleStop,
  Copy,
  Cpu,
  ExternalLink,
  FileArchive,
  HardDrive,
  KeyRound,
  LockKeyhole,
  LogOut,
  MemoryStick,
  MonitorPlay,
  Pencil,
  Play,
  Plus,
  RefreshCw,
  RotateCcw,
  Save,
  Server,
  Settings,
  ShieldCheck,
  Square,
  Trash2,
  UserRound,
  Users,
  X,
} from "lucide-react";
import { Modal } from "./components/Modal";
import type { InstanceSummary, SnapshotMetadata, UpdateInstanceRequest } from "./types";
import {
  webApi,
  type AdminAccount,
  type AdminCreateRequest,
  type AdminInstance,
  type CloudflareMembershipStatus,
  type CloudflareSyncOverview,
  type CloudflareSyncPreview,
  type FellowSnapshot,
  type FellowWorkspace,
  type FinalizeConfirmations,
  type InstancePolicy,
  type JobRecord,
  type MediaIndex,
  type SessionInfo,
} from "./webApi";
import { errorMessage, formatBytes, formatDate } from "./utils";

type Toast = { kind: "success" | "error" | "info"; message: string };
type AdminView = "instance" | "media" | "admins" | "audit";

export default function WebApp() {
  const fellowPublicId = fellowIdFromPath();
  const [session, setSession] = useState<SessionInfo>();
  const [checking, setChecking] = useState(true);

  useEffect(() => {
    webApi.session().then(setSession).catch(() => undefined).finally(() => setChecking(false));
  }, []);

  if (checking) return <CenteredMessage title="Opening WinDocker" detail="Checking your session…" />;
  if (!session) return <Login fellowPublicId={fellowPublicId} onLogin={setSession} />;
  if (session.role === "admin" && session.mustChangePassword) {
    return <PasswordChange onChanged={() => webApi.session().then(setSession)} onLogout={() => webApi.logout().then(() => setSession(undefined))} />;
  }
  if (fellowPublicId && session.role !== "fellow") {
    return <CenteredMessage title="This is a fellow workspace link" detail="Sign out of the administrator console before opening this workspace." action={<button className="button primary" onClick={() => webApi.logout().then(() => setSession(undefined))}>Sign out</button>} />;
  }
  return session.role === "admin"
    ? <AdminConsole session={session} onLogout={() => setSession(undefined)} />
    : <FellowConsole session={session} onLogout={() => setSession(undefined)} />;
}

function Login({ fellowPublicId, onLogin }: { fellowPublicId?: string; onLogin: (session: SessionInfo) => void }) {
  const [identity, setIdentity] = useState(fellowPublicId ? "fellow" : "");
  const [password, setPassword] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  async function submit(event: React.FormEvent) {
    event.preventDefault();
    setBusy(true);
    setError("");
    try {
      onLogin(fellowPublicId
        ? await webApi.fellowLogin(fellowPublicId, identity, password)
        : await webApi.adminLogin(identity, password));
    } catch (reason) {
      setError(errorMessage(reason));
    } finally {
      setBusy(false);
    }
  }

  return <div className="web-login">
    <form className="web-login-card" onSubmit={submit}>
      <div className="login-logo"><MonitorPlay /></div>
      <span className="eyebrow">{fellowPublicId ? "Assigned Windows workspace" : "Private control plane"}</span>
      <h1>{fellowPublicId ? "Open your workspace" : "WinDocker Studio"}</h1>
      <p>{fellowPublicId ? "Your verified email and the credentials supplied with this link are both required." : "Sign in with the administrator email registered for this server."}</p>
      <label className="field"><span>{fellowPublicId ? "Workspace username" : "Administrator email"}</span><input type={fellowPublicId ? "text" : "email"} value={identity} onChange={(event) => setIdentity(event.target.value)} autoComplete="username" autoFocus /></label>
      <label className="field"><span>Password</span><input type="password" value={password} onChange={(event) => setPassword(event.target.value)} autoComplete="current-password" /></label>
      {error && <div className="form-error" role="alert">{error}</div>}
      <button className="button primary large full" disabled={busy || !identity || !password}>{busy ? "Signing in…" : "Sign in"}</button>
      <div className="notice subtle"><ShieldCheck size={17} /><span>Opening this page never starts the VM.</span></div>
    </form>
  </div>;
}

function PasswordChange({ onChanged, onLogout }: { onChanged: () => Promise<void>; onLogout: () => void }) {
  const [currentPassword, setCurrentPassword] = useState("");
  const [newPassword, setNewPassword] = useState("");
  const [confirmation, setConfirmation] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  async function submit(event: React.FormEvent) {
    event.preventDefault();
    if (newPassword !== confirmation) return setError("The new passwords do not match.");
    setBusy(true);
    setError("");
    try {
      await webApi.changePassword(currentPassword, newPassword);
      await onChanged();
    } catch (reason) {
      setError(errorMessage(reason));
    } finally {
      setBusy(false);
    }
  }
  return <div className="web-login"><form className="web-login-card" onSubmit={submit}>
    <div className="login-logo"><KeyRound /></div><span className="eyebrow">First sign-in</span><h1>Replace the temporary password</h1><p>The bootstrap or reset password cannot be used for administration until it is changed.</p>
    <label className="field"><span>Current password</span><input type="password" value={currentPassword} onChange={(event) => setCurrentPassword(event.target.value)} /></label>
    <label className="field"><span>New password</span><input type="password" value={newPassword} onChange={(event) => setNewPassword(event.target.value)} /><small>Use 12–256 characters.</small></label>
    <label className="field"><span>Confirm new password</span><input type="password" value={confirmation} onChange={(event) => setConfirmation(event.target.value)} /></label>
    {error && <div className="form-error">{error}</div>}
    <button className="button primary full" disabled={busy || !currentPassword || newPassword.length < 12}>{busy ? "Saving…" : "Change password"}</button>
    <button type="button" className="button ghost full" onClick={onLogout}>Sign out</button>
  </form></div>;
}

function AdminConsole({ session, onLogout }: { session: SessionInfo; onLogout: () => void }) {
  const [instances, setInstances] = useState<AdminInstance[]>([]);
  const [selectedId, setSelectedId] = useState<string>();
  const [view, setView] = useState<AdminView>("instance");
  const [createOpen, setCreateOpen] = useState(false);
  const [job, setJob] = useState<JobRecord>();
  const [toast, setToast] = useState<Toast>();
  const [error, setError] = useState("");
  const selected = instances.find((value) => value.instance.id === selectedId);

  const refresh = useCallback(async () => {
    const [values, activeJob] = await Promise.all([webApi.adminInstances(), webApi.activeJob()]);
    setInstances(values);
    setJob((current) => current ?? activeJob ?? values.find((value) => value.activeJob)?.activeJob);
    setSelectedId((current) => current && values.some((value) => value.instance.id === current) ? current : values[0]?.instance.id);
  }, []);

  useEffect(() => { refresh().catch((reason) => setError(errorMessage(reason))); }, [refresh]);
  useEffect(() => { const timer = window.setInterval(() => refresh().catch(() => undefined), 8000); return () => clearInterval(timer); }, [refresh]);
  useEffect(() => { if (!toast) return; const timer = window.setTimeout(() => setToast(undefined), 5000); return () => clearTimeout(timer); }, [toast]);

  async function logout() { await webApi.logout(); onLogout(); }
  return <div className="app-shell web-shell">
    <aside className="sidebar">
      <div className="brand"><span><MonitorPlay /></span><div><strong>WinDocker</strong><small>Server</small></div></div>
      <button className="button primary new-instance" onClick={() => setCreateOpen(true)}><Plus size={17} /> New instance</button>
      <div className="sidebar-label"><span>Instances</span><span>{instances.length}</span></div>
      <div className="instance-nav">{instances.length === 0 ? <div className="sidebar-empty"><Box /><span>No instances yet</span></div> : instances.map(({ instance, readiness }) => <button key={instance.id} className={view === "instance" && selectedId === instance.id ? "active" : ""} onClick={() => { setSelectedId(instance.id); setView("instance"); }}><span className={`nav-vm-icon ${instance.runtimeState}`}><MonitorPlay /></span><span><strong>{instance.name}</strong><small><i className={instance.runtimeState} />{instance.runtimeState} · {readiness.state}</small></span></button>)}</div>
      <nav className="sidebar-footer">
        <button className={view === "media" ? "active" : ""} onClick={() => setView("media")}><FileArchive size={17} /> Media catalog</button>
        <button className={view === "admins" ? "active" : ""} onClick={() => setView("admins")}><Users size={17} /> Administrators</button>
        <button className={view === "audit" ? "active" : ""} onClick={() => setView("audit")}><ShieldCheck size={17} /> Audit log</button>
        <button onClick={logout}><LogOut size={17} /> Sign out</button>
      </nav>
      <div className="runtime-chip ready"><i /><span><strong>Control plane online</strong><small>{session.identityEmail ?? "LAN fallback"}</small></span></div>
    </aside>
    <main className="main-content">
      {view === "audit" ? <AuditView /> : view === "media" ? <MediaView notify={setToast} /> : view === "admins" ? <AdminsView currentEmail={session.identityEmail} notify={setToast} /> : selected ? <AdminInstanceView value={selected} onRefresh={refresh} onJob={setJob} notify={setToast} /> : <EmptyAdmin onCreate={() => setCreateOpen(true)} />}
    </main>
    {createOpen && <CreateInstanceModal onClose={() => setCreateOpen(false)} onCreated={(nextJob) => { setCreateOpen(false); setJob(nextJob); }} />}
    {job && <JobOverlay initial={job} onClose={() => setJob(undefined)} onDone={() => { void refresh(); }} />}
    {toast && <ToastView toast={toast} onClose={() => setToast(undefined)} />}
    {error && <Modal title="Control plane unavailable" actions={<button className="button primary" onClick={() => { setError(""); void refresh(); }}>Try again</button>}><p>{error}</p></Modal>}
  </div>;
}

function AdminInstanceView({ value, onRefresh, onJob, notify }: { value: AdminInstance; onRefresh: () => Promise<void>; onJob: (job: JobRecord) => void; notify: (toast: Toast) => void }) {
  const { instance } = value;
  const [tab, setTab] = useState<"overview" | "snapshots" | "access" | "settings">("overview");
  const [snapshots, setSnapshots] = useState<SnapshotMetadata[]>([]);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [finalizeOpen, setFinalizeOpen] = useState(false);
  const [reveal, setReveal] = useState(false);
  const [credential, setCredential] = useState<{ username: string; password: string }>();
  const fellowPresent = value.presence.some((record) => record.actorKind === "fellow");
  const fellowDesktop = value.presence.some((record) => record.actorKind === "fellow" && record.desktopConnected);

  const refreshSnapshots = useCallback(() => webApi.adminSnapshots(instance.id).then(setSnapshots), [instance.id]);
  useEffect(() => { void refreshSnapshots(); }, [refreshSnapshots]);

  function acknowledge(operation: string) {
    if (!fellowPresent) return true;
    return window.confirm(`A fellow currently has this workspace ${fellowDesktop ? "desktop connected" : "open"}. Continue with ${operation}?`);
  }
  async function lifecycle(action: "start" | "stop" | "restart") {
    const disruptive = action !== "start";
    if (disruptive && !acknowledge(action)) return;
    onJob(await webApi.lifecycle("admin", instance.id, action, disruptive && fellowPresent));
  }
  async function desktop(protocol = "rdp") {
    const popup = window.open("about:blank", "_blank");
    try {
      const { url } = await webApi.desktop("admin", instance.id, protocol, true);
      if (popup) popup.location.href = url; else window.open(url, "_blank", "noopener");
      trackDesktopPresence(popup, (connected) => webApi.adminPresence(instance.id, connected));
    } catch (reason) {
      popup?.close();
      notify({ kind: "error", message: errorMessage(reason) });
    }
  }

  return <div className="instance-page">
    <header className="instance-hero"><div className="instance-title"><span className={`vm-glyph ${instance.runtimeState}`}><MonitorPlay /></span><div><div className="title-row"><h1>{instance.name}</h1><Status state={instance.runtimeState} /><span className={`readiness-pill ${value.readiness.state}`}>{value.readiness.state}</span></div><p>{instance.description || "Managed Windows workspace"}</p></div></div><div className="hero-actions">{instance.runtimeState === "running" ? <><button className="button secondary" onClick={() => desktop()}><ExternalLink size={16} /> Open desktop</button><button className="button secondary" onClick={() => lifecycle("restart")}><RefreshCw size={16} /> Restart</button><button className="button danger-subtle" onClick={() => lifecycle("stop")}><Square size={15} /> Stop</button></> : <button className="button primary" onClick={() => lifecycle("start")}><Play size={16} /> Start</button>}</div></header>
    {fellowPresent && <div className="notice warning presence-banner"><Users size={18} /><span><strong>{fellowDesktop ? "A fellow is connected to the desktop." : "A fellow has the workspace open."}</strong> Disruptive controls require an explicit confirmation.</span></div>}
    <div className="connect-strip"><div><span className="pulse-dot" /><div><strong>{instance.runtimeState === "running" ? "Ready for an encrypted browser desktop" : `Instance is ${instance.runtimeState}`}</strong><small>{instance.runtimeDetail}</small></div></div><div className="connect-actions"><button className="button secondary" disabled={instance.runtimeState !== "running" || instance.provisioningFinalized} onClick={() => desktop("vnc")}><MonitorPlay size={16} /> Installation console</button><button className="button secondary" onClick={() => setReveal(true)}><KeyRound size={16} /> Reveal Windows login</button></div></div>
    <nav className="tabs">{(["overview", "snapshots", "access", "settings"] as const).map((name) => <button key={name} className={tab === name ? "active" : ""} onClick={() => setTab(name)}>{name[0].toUpperCase() + name.slice(1)}{name === "snapshots" && <span>{instance.snapshotCount}</span>}</button>)}</nav>
    {tab === "overview" && <AdminOverview value={value} onFinalize={() => setFinalizeOpen(true)} onUndo={async () => { if (!acknowledge("restore rollback")) return; onJob(await webApi.undoRestore("admin", instance.id, fellowPresent)); }} />}
    {tab === "snapshots" && <AdminSnapshots value={value} snapshots={snapshots} onRefresh={async () => { await refreshSnapshots(); await onRefresh(); }} onJob={onJob} notify={notify} />}
    {tab === "access" && <AccessPanel value={value} onRefresh={onRefresh} notify={notify} />}
    {tab === "settings" && <AdminSettings value={value} onRefresh={onRefresh} onDelete={() => setConfirmDelete(true)} notify={notify} />}
    {confirmDelete && <Modal danger title="Delete this VM and every restore point?" onClose={() => setConfirmDelete(false)} actions={<><button className="button ghost" onClick={() => setConfirmDelete(false)}>Cancel</button><button className="button danger" onClick={async () => { if (!acknowledge("permanent deletion")) return; setConfirmDelete(false); onJob(await webApi.adminDelete(instance.id, fellowPresent)); }}><Trash2 size={15} /> Delete permanently</button></>}><p>This removes the Windows disk, imported package, access grant, snapshots, and rollback data. It cannot be undone.</p></Modal>}
    {finalizeOpen && <FinalizeConfirmation packageName={instance.payload.sourceName} onCancel={() => setFinalizeOpen(false)} onConfirm={async (confirmations) => { if (!acknowledge("finalization")) return false; const nextJob = await webApi.finalize(instance.id, confirmations, fellowPresent); setFinalizeOpen(false); onJob(nextJob); return true; }} />}
    {reveal && <CredentialRevealModal onClose={() => setReveal(false)} onReveal={async (password) => { const result = await webApi.revealCredentials(instance.id, password); setCredential(result); setReveal(false); }} />}
    {credential && <Modal title="Windows login" onClose={() => setCredential(undefined)} actions={<button className="button primary" onClick={() => setCredential(undefined)}>Done</button>}><p>This secret was revealed only after reauthentication. Do not share it with a fellow.</p><SecretRow label="Username" value={credential.username} notify={notify} /><SecretRow label="Password" value={credential.password} notify={notify} /></Modal>}
  </div>;
}

function AdminOverview({ value, onFinalize, onUndo }: { value: AdminInstance; onFinalize: () => void; onUndo: () => void }) {
  const instance = value.instance;
  const ready = instance.provisioningFinalized;
  return <div className="overview-layout">
    <section className="panel"><div className="panel-heading"><div><h2>Virtual hardware</h2><p>Configured capacity and current host allocation</p></div></div><div className="metric-grid"><Metric icon={<Cpu />} label="Processors" value={`${instance.cpuCores} vCPU`} /><Metric icon={<MemoryStick />} label="Memory" value={`${instance.ramGb} GB`} /><Metric icon={<HardDrive />} label="Virtual capacity" value={`${instance.diskGb} GB`} /><Metric icon={<Archive />} label="Host disk used" value={formatBytes(instance.diskBytesUsed)} /></div></section>
    <section className="panel"><div className="panel-heading"><div><h2>Provisioning media</h2><p>{ready ? "Detached after finalization" : "Read-only installation inputs"}</p></div></div><div className="media-list"><div><span className="media-icon"><FileArchive /></span><div><strong>{instance.isoFilename}</strong><small>{formatBytes(instance.isoBytes)}</small></div><span className="tag">{ready ? "Detached" : "Central ISO"}</span></div><div><span className="media-icon"><Box /></span><div><strong>{instance.payload.sourceName}</strong><small>{instance.payload.fileCount} file · {formatBytes(instance.payload.totalBytes)} · C:\OEM\Payload</small></div><span className="tag">{ready ? "Copied" : "One-time mount"}</span></div></div></section>
    <section className="panel readiness-panel"><div className="panel-heading"><div><h2>Readiness</h2><p>Assignment is blocked until the installation is finalized.</p></div><ShieldCheck className="safe-icon" /></div><dl className="detail-list"><div><dt>Package staged</dt><dd>{yesNo(value.readiness.packageStaged)}</dd></div><div><dt>Encrypted RDP confirmed</dt><dd>{yesNo(value.readiness.rdpVerified)}</dd></div><div><dt>Provisioning media detached</dt><dd>{yesNo(value.readiness.mediaDetached)}</dd></div><div><dt>Protected baseline</dt><dd>{value.readiness.baselineSnapshotId ?? "Pending"}</dd></div></dl>{!ready && <><div className="notice info"><CircleAlert size={17} /><span>Install Windows, successfully use the encrypted RDP desktop, stop the VM, then confirm that connection during finalization. Finalizing creates a protected baseline, detaches the ISO and OEM mount, and leaves the VM stopped.</span></div><button className="button primary full" disabled={instance.runtimeState !== "stopped" || !value.readiness.packageStaged} onClick={onFinalize}><ShieldCheck size={16} /> Finalize and mark Ready</button></>}</section>
    <section className="panel"><div className="panel-heading"><div><h2>Assignment and presence</h2><p>Verified identities currently associated with this VM</p></div><Users /></div><dl className="detail-list"><div><dt>Assigned email</dt><dd>{value.access?.assignedEmail ?? "Not assigned"}</dd></div><div><dt>Active workspace sessions</dt><dd>{value.presence.length || "None"}</dd></div><div><dt>Automatic stop</dt><dd>{value.policy.autoStopMinutes ? formatMinutes(value.policy.autoStopMinutes) : "Never"}</dd></div></dl>{value.presence.map((record) => <div className="presence-row" key={record.sessionId}><span className={`presence-dot ${record.desktopConnected ? "desktop" : "workspace"}`} /><span>{record.email}</span><small>{record.desktopConnected ? "Desktop connected" : "Workspace open"}</small></div>)}</section>
    <section className="panel snapshot-summary"><div><span className="media-icon"><RotateCcw /></span><div><h2>{value.undo ? "Undo available" : "No pending restore"}</h2><p>{value.undo ? `Previous disk retained since ${formatDate(value.undo.createdAt)}.` : "A successful restore creates a transactional rollback."}</p></div></div><button className="button secondary" disabled={!value.undo} onClick={onUndo}>Undo last restore</button></section>
  </div>;
}

function AdminSnapshots({ value, snapshots, onRefresh, onJob, notify }: { value: AdminInstance; snapshots: SnapshotMetadata[]; onRefresh: () => Promise<void>; onJob: (job: JobRecord) => void; notify: (toast: Toast) => void }) {
  const instance = value.instance;
  const fellowPresent = value.presence.some((record) => record.actorKind === "fellow");
  const [name, setName] = useState("");
  const [note, setNote] = useState("");
  const [confirmSave, setConfirmSave] = useState(false);
  const [restartAfter, setRestartAfter] = useState(true);
  const [restore, setRestore] = useState<SnapshotMetadata>();
  async function save() {
    if (fellowPresent && !window.confirm("A fellow currently has this workspace open. Continue saving a snapshot?")) return;
    const job = await webApi.createSnapshot("admin", instance.id, { name, note, restartAfter: instance.runtimeState === "running" && restartAfter, protected: true, fellowVisible: false, acknowledgeActiveSession: fellowPresent });
    setName(""); setNote(""); setConfirmSave(false); onJob(job);
  }
  function requestSave() { if (instance.runtimeState === "running") { setRestartAfter(true); setConfirmSave(true); } else void save().catch((reason) => notify({ kind: "error", message: errorMessage(reason) })); }
  async function update(snapshot: SnapshotMetadata, changes: object) { await webApi.updateSnapshot("admin", instance.id, snapshot.id, changes); await onRefresh(); }
  async function load(snapshot: SnapshotMetadata) {
    if (fellowPresent && !window.confirm("A fellow currently has this workspace open. Continue restoring the snapshot?")) return;
    onJob(await webApi.restoreSnapshot("admin", instance.id, snapshot.id, fellowPresent));
    setRestore(undefined);
  }
  return <div className="snapshots-layout">
    <section className="panel snapshot-create"><div className="panel-heading"><div><h2>Save a snapshot</h2><p>A cold, checksummed disk restore point</p></div><Archive /></div><label className="field"><span>Name</span><input value={name} onChange={(event) => setName(event.target.value)} maxLength={80} placeholder="Before a risky change" /></label><label className="field"><span>Notes <small>optional</small></span><textarea value={note} onChange={(event) => setNote(event.target.value)} maxLength={500} rows={3} /></label><button className="button primary full" disabled={!name.trim()} onClick={requestSave}><Save size={16} /> Save snapshot</button><div className="notice subtle">Saving from a running VM first performs a clean shutdown. You will confirm before that happens.</div></section>
    <section className="panel snapshot-list-panel"><div className="panel-heading"><div><h2>Restore points</h2><p>Protected snapshots can be published to the fellow workspace.</p></div></div>{snapshots.length === 0 ? <EmptySnapshots /> : <div className="snapshot-list">{snapshots.map((snapshot) => <article className="snapshot-row" key={snapshot.id}><span className="snapshot-icon"><Archive /></span><div className="snapshot-info"><div><strong>{snapshot.name}</strong><span className="tag">{snapshot.protected ? "Protected" : "Admin"}</span>{snapshot.fellowVisible && <span className="tag green">Published</span>}</div><small>{formatDate(snapshot.createdAt)} · {formatBytes(snapshot.archiveBytes)}</small>{snapshot.note && <p>{snapshot.note}</p>}<code>{snapshot.id}</code></div><div className="snapshot-actions"><button className="tiny-icon" title="Copy snapshot ID" onClick={() => copyText(snapshot.id, notify)}><Copy size={14} /></button><button className="button small secondary" onClick={() => { const next = window.prompt("Snapshot name", snapshot.name); if (next) void update(snapshot, { name: next, note: snapshot.note }); }}><Pencil size={13} /> Rename</button><button className="button small secondary" onClick={() => void update(snapshot, { fellowVisible: !snapshot.fellowVisible, protected: true })}>{snapshot.fellowVisible ? "Unpublish" : "Publish"}</button><button className="button small secondary" onClick={() => setRestore(snapshot)}><RotateCcw size={13} /> Restore</button><button className="icon-button danger-text" disabled={snapshot.id === value.readiness.baselineSnapshotId} title={snapshot.id === value.readiness.baselineSnapshotId ? "The protected readiness baseline cannot be deleted" : "Delete"} onClick={async () => { if (window.confirm(`Delete ${snapshot.name}?`)) { await webApi.deleteSnapshot("admin", instance.id, snapshot.id); await onRefresh(); } }}><Trash2 size={15} /></button></div></article>)}</div>}</section>
    {confirmSave && <SnapshotSaveConfirmation name={name} restartAfter={restartAfter} setRestartAfter={setRestartAfter} onCancel={() => setConfirmSave(false)} onConfirm={() => void save().catch((reason) => notify({ kind: "error", message: errorMessage(reason) }))} />}
    {restore && <Modal title="Restore this snapshot?" onClose={() => setRestore(undefined)} actions={<><button className="button ghost" onClick={() => setRestore(undefined)}>Cancel</button><button className="button primary" onClick={() => void load(restore)}><RotateCcw size={15} /> Restore and leave stopped</button></>}><p>The VM will shut down, its current disk will be retained as a rollback, and <strong>{restore.name}</strong> will be restored.</p><div className="notice info">The restored VM remains stopped. Use “Undo last restore” if the restored state is not useful.</div></Modal>}
  </div>;
}

function AccessPanel({ value, onRefresh, notify }: { value: AdminInstance; onRefresh: () => Promise<void>; notify: (toast: Toast) => void }) {
  const [secret, setSecret] = useState<{ username: string; password: string; url: string; cloudflareStatus: CloudflareMembershipStatus }>();
  const [username, setUsername] = useState(value.access?.username ?? "fellow");
  const [assignedEmail, setAssignedEmail] = useState(value.access?.assignedEmail ?? "");
  const [overrideReason, setOverrideReason] = useState("");
  const [expiresLocal, setExpiresLocal] = useState(value.access?.expiresAt ? localDateTime(value.access.expiresAt) : "");
  const [policy, setPolicy] = useState(value.policy);
  const assignmentNeedsOverride = !["ready", "assigned"].includes(value.readiness.state);
  useEffect(() => { setPolicy(value.policy); setUsername(value.access?.username ?? "fellow"); setAssignedEmail(value.access?.assignedEmail ?? ""); setExpiresLocal(value.access?.expiresAt ? localDateTime(value.access.expiresAt) : ""); }, [value.instance.id, value.policy.updatedAt, value.access?.updatedAt]);
  async function rotate() {
    const expiresAt = expiresLocal ? Math.floor(new Date(expiresLocal).getTime() / 1000) : undefined;
    if (expiresAt !== undefined && (!Number.isFinite(expiresAt) || expiresAt <= Date.now() / 1000)) throw new Error("Assignment expiration must be in the future.");
    const response = await webApi.rotateAccess(value.instance.id, assignedEmail, username || undefined, expiresAt, assignmentNeedsOverride ? overrideReason : undefined);
    setSecret({ username: response.grant.username, password: response.password, url: response.workspaceUrl, cloudflareStatus: response.cloudflareAccessStatus });
    await onRefresh();
  }
  async function savePolicy() {
    const { instanceId: _instance, updatedAt: _updated, ...body } = policy;
    setPolicy(await webApi.adminPolicy(value.instance.id, body));
    notify({ kind: "success", message: "Fellow controls, clipboard policy, quotas, and power limit saved" });
  }
  return <div className="settings-layout">
    <section className="panel settings-panel"><div className="panel-heading"><div><h2>Workspace assignment</h2><p>One verified email, one link, and one password per VM.</p></div><KeyRound /></div><label className="field"><span>Assigned fellow email</span><input type="email" value={assignedEmail} onChange={(event) => setAssignedEmail(event.target.value)} placeholder="fellow@example.com" /></label><label className="field"><span>Workspace username</span><input value={username} onChange={(event) => setUsername(event.target.value)} /></label><label className="field"><span>Assignment expires <small>optional</small></span><input type="datetime-local" value={expiresLocal} onChange={(event) => setExpiresLocal(event.target.value)} /><small>Leave blank for unlimited access. The local session is capped at 30 days and can be renewed.</small></label>{assignmentNeedsOverride && <label className="field"><span>Readiness override reason</span><textarea value={overrideReason} onChange={(event) => setOverrideReason(event.target.value)} minLength={8} maxLength={500} rows={3} /><small>Assignment is normally blocked until Ready. This warning and your reason are audited.</small></label>}{value.access ? <dl className="detail-list"><div><dt>Local status</dt><dd>{value.access.enabled ? "Enabled" : "Revoked"}</dd></div><div><dt>Cloudflare Access</dt><dd><CloudflareStatusBadge status={value.cloudflareAccessStatus} /></dd></div><div><dt>Verified email</dt><dd>{value.access.assignedEmail}</dd></div><div><dt>Workspace ID</dt><dd><code>{value.access.publicId}</code></dd></div><div><dt>Expiration</dt><dd>{value.access.expiresAt ? new Date(value.access.expiresAt * 1000).toLocaleString() : "Unlimited"}</dd></div></dl> : <div className="notice subtle">No fellow has access to this VM.</div>}{value.access && value.cloudflareAccessStatus !== "synced" && <div className="notice warning"><CircleAlert size={17} /><span>Local credentials are active, but edge access is {value.cloudflareAccessStatus}. Wait for synchronization before sharing the workspace link.</span></div>}<div className="button-row"><button className="button primary" disabled={!assignedEmail || (assignmentNeedsOverride && overrideReason.trim().length < 8)} onClick={() => void rotate().catch((reason) => notify({ kind: "error", message: errorMessage(reason) }))}><RefreshCw size={15} /> {value.access ? "Rotate assignment" : "Create assignment"}</button>{value.access && <button className="button danger-subtle" onClick={async () => { await webApi.revokeAccess(value.instance.id); await onRefresh(); }}><LockKeyhole size={15} /> Revoke</button>}</div></section>
    <section className="panel settings-panel"><div className="panel-heading"><div><h2>Fellow permissions</h2><p>Basic testing controls, personal snapshots, clipboard policy, and optional auto-stop.</p></div><ShieldCheck /></div><div className="form-grid two"><label className="field"><span>Personal snapshot quota</span><input type="number" min={0} max={100} value={policy.fellowSnapshotQuota} onChange={(event) => setPolicy({ ...policy, fellowSnapshotQuota: Number(event.target.value) })} /></label><label className="field"><span>Snapshot storage limit (GB) <small>optional</small></span><input type="number" min={1} value={policy.maxSnapshotBytes ? Math.ceil(policy.maxSnapshotBytes / (1024 ** 3)) : ""} placeholder="No byte limit" onChange={(event) => setPolicy({ ...policy, maxSnapshotBytes: event.target.value ? Number(event.target.value) * 1024 ** 3 : undefined })} /></label></div><div className="check-grid"><CheckToggle label="Start VM" checked={policy.fellowCanStart} onChange={(checked) => setPolicy({ ...policy, fellowCanStart: checked })} /><CheckToggle label="Stop VM" checked={policy.fellowCanStop} onChange={(checked) => setPolicy({ ...policy, fellowCanStop: checked })} /><CheckToggle label="Restart VM" checked={policy.fellowCanRestart} onChange={(checked) => setPolicy({ ...policy, fellowCanRestart: checked })} /><CheckToggle label="Manage personal snapshots" checked={policy.fellowCanSnapshot} onChange={(checked) => setPolicy({ ...policy, fellowCanSnapshot: checked })} /><CheckToggle label="Allow bidirectional text clipboard" checked={policy.clipboardAllowed} onChange={(checked) => setPolicy({ ...policy, clipboardAllowed: checked, clipboardDefault: checked && policy.clipboardDefault })} /><CheckToggle label="Enable clipboard by default" checked={policy.clipboardDefault} onChange={(checked) => setPolicy({ ...policy, clipboardDefault: checked })} /></div><label className="field"><span>Automatic power-down after continuous runtime (minutes) <small>optional</small></span><input type="number" min={1} max={10080} value={policy.autoStopMinutes ?? ""} placeholder="Never" onChange={(event) => setPolicy({ ...policy, autoStopMinutes: event.target.value ? Number(event.target.value) : undefined })} /><small>Blank means never. Restart begins a new interval.</small></label><div className="notice subtle"><CircleStop size={17} /><span>{policy.autoStopMinutes ? `The VM will stop after ${formatMinutes(policy.autoStopMinutes)} of continuous runtime.` : "The VM will remain running until someone stops it."}</span></div><button className="button primary" onClick={() => void savePolicy().catch((reason) => notify({ kind: "error", message: errorMessage(reason) }))}><Save size={15} /> Save permissions</button></section>
    {secret && <Modal title="Copy these credentials now" onClose={() => setSecret(undefined)} actions={<button className="button primary" onClick={() => setSecret(undefined)}>I saved them</button>}><p>The password is shown only once. Rotate the assignment if it is lost.</p>{secret.cloudflareStatus !== "synced" && <div className="notice warning"><CircleAlert size={17} /><span>Cloudflare Access is currently {secret.cloudflareStatus}. Save these credentials now, but wait for a Synced status before sending them.</span></div>}<SecretRow label="Workspace URL" value={secret.url} notify={notify} /><SecretRow label="Username" value={secret.username} notify={notify} /><SecretRow label="Password" value={secret.password} notify={notify} /></Modal>}
  </div>;
}

function AdminSettings({ value, onRefresh, onDelete, notify }: { value: AdminInstance; onRefresh: () => Promise<void>; onDelete: () => void; notify: (toast: Toast) => void }) {
  const instance = value.instance;
  const [name, setName] = useState(instance.name);
  const [description, setDescription] = useState(instance.description);
  const [diskGb, setDiskGb] = useState(instance.diskGb);
  const [ramGb, setRamGb] = useState(instance.ramGb);
  const [cpuCores, setCpuCores] = useState(instance.cpuCores);
  useEffect(() => { setName(instance.name); setDescription(instance.description); setDiskGb(instance.diskGb); setRamGb(instance.ramGb); setCpuCores(instance.cpuCores); }, [instance.id, instance.updatedAt]);
  async function save() { const request: UpdateInstanceRequest = { instanceId: instance.id, name, description, diskGb, ramGb, cpuCores, networkMode: "local", webPort: instance.webPort, rdpPort: instance.rdpPort }; await webApi.adminUpdate(instance.id, request); await onRefresh(); notify({ kind: "success", message: "VM settings saved" }); }
  const stopped = instance.runtimeState === "stopped";
  return <div className="settings-layout"><section className="panel settings-panel"><div className="panel-heading"><div><h2>Identity and resources</h2><p>Stop the VM before changing hardware. Virtual disks cannot shrink.</p></div><Settings /></div>{!stopped && <div className="notice warning"><CircleStop size={17} /><span>Stop this VM before saving changes.</span></div>}<div className="form-grid two"><label className="field"><span>Name</span><input value={name} onChange={(event) => setName(event.target.value)} disabled={!stopped} /></label><label className="field"><span>Description</span><input value={description} onChange={(event) => setDescription(event.target.value)} disabled={!stopped} /></label></div><div className="form-grid three"><label className="field"><span>Disk (GB)</span><input type="number" min={instance.diskGb} max={2048} value={diskGb} onChange={(event) => setDiskGb(Number(event.target.value))} disabled={!stopped} /></label><label className="field"><span>RAM (GB)</span><input type="number" min={2} max={128} value={ramGb} onChange={(event) => setRamGb(Number(event.target.value))} disabled={!stopped} /></label><label className="field"><span>Processors</span><input type="number" min={1} max={128} value={cpuCores} onChange={(event) => setCpuCores(Number(event.target.value))} disabled={!stopped} /></label></div><div className="notice info"><HardDrive size={17} /><span>The server always reserves 100 GB of host free space before imports, snapshots, restores, or disk expansion.</span></div><div className="settings-footer"><button className="button danger-subtle" disabled={!stopped} onClick={onDelete}><Trash2 size={15} /> Delete VM</button><button className="button primary" disabled={!stopped} onClick={() => void save().catch((reason) => notify({ kind: "error", message: errorMessage(reason) }))}><Save size={15} /> Save changes</button></div></section></div>;
}

function FellowConsole({ session, onLogout }: { session: SessionInfo; onLogout: () => void }) {
  const [workspace, setWorkspace] = useState<FellowWorkspace>();
  const [job, setJob] = useState<JobRecord>();
  const [toast, setToast] = useState<Toast>();
  const [error, setError] = useState("");
  const [desktopConnected, setDesktopConnected] = useState(false);
  const [clipboardEnabled, setClipboardEnabled] = useState(false);
  const popup = useRef<Window | null>(null);
  const refresh = useCallback(() => webApi.fellowWorkspace().then((value) => { setWorkspace(value); setJob((current) => current ?? value.activeJob); setClipboardEnabled((current) => value.policy.clipboardAllowed ? current : false); }), []);
  useEffect(() => { refresh().catch((reason) => setError(errorMessage(reason))); }, [refresh]);
  useEffect(() => { const timer = window.setInterval(() => refresh().catch(() => undefined), 8000); return () => clearInterval(timer); }, [refresh]);
  useEffect(() => {
    void webApi.fellowPresence(desktopConnected).catch(() => undefined);
    const timer = window.setInterval(() => {
      if (desktopConnected && popup.current?.closed) setDesktopConnected(false);
      void webApi.fellowPresence(desktopConnected && !popup.current?.closed).catch(() => undefined);
    }, 15000);
    return () => { window.clearInterval(timer); void webApi.fellowPresence(false).catch(() => undefined); };
  }, [desktopConnected]);
  useEffect(() => { if (workspace) setClipboardEnabled(workspace.policy.clipboardDefault && workspace.policy.clipboardAllowed); }, [workspace?.instance.id]);
  if (!workspace) return <CenteredMessage title="Opening your workspace" detail={error || "Loading VM state…"} action={error ? <button className="button primary" onClick={() => { setError(""); void refresh(); }}>Try again</button> : undefined} />;
  const instance = workspace.instance;
  async function lifecycle(action: "start" | "stop" | "restart") { setJob(await webApi.lifecycle("fellow", undefined, action)); }
  async function desktop() {
    popup.current = window.open("about:blank", "_blank");
    try {
      const { url } = await webApi.desktop("fellow", undefined, "rdp", clipboardEnabled);
      if (popup.current) popup.current.location.href = url; else window.open(url, "_blank", "noopener");
      setDesktopConnected(true);
    } catch (reason) {
      popup.current?.close(); setDesktopConnected(false); setToast({ kind: "error", message: errorMessage(reason) });
    }
  }
  async function logout() { await webApi.logout(); onLogout(); }
  return <div className="fellow-shell">
    <header className="fellow-topbar"><div className="brand"><span><MonitorPlay /></span><div><strong>WinDocker</strong><small>Workspace · {session.identityEmail}</small></div></div><button className="button ghost" onClick={logout}><LogOut size={16} /> Sign out</button></header>
    <main className="fellow-main"><header className="fellow-hero"><div><span className="eyebrow">Assigned test workspace</span><div className="title-row"><h1>{instance.name}</h1><Status state={instance.runtimeState} /></div><p>{instance.description || "Your administrator-managed Windows VM"}</p></div><div className="hero-actions">{instance.runtimeState === "running" ? <><button className="button primary" onClick={desktop}><ExternalLink size={16} /> Open desktop</button><button className="button secondary" disabled={!workspace.policy.fellowCanRestart} onClick={() => lifecycle("restart")}><RefreshCw size={16} /> Restart</button><button className="button danger-subtle" disabled={!workspace.policy.fellowCanStop} onClick={() => lifecycle("stop")}><Square size={15} /> Stop</button></> : <button className="button primary" disabled={!workspace.policy.fellowCanStart} onClick={() => lifecycle("start")}><Play size={16} /> Start VM</button>}</div></header>
      <div className="notice info fellow-start-notice"><ShieldCheck size={18} /><span><strong>This workspace never starts automatically.</strong> Stopping preserves the Windows disk and installation progress.</span></div>
      {workspace.adminConnected && <div className="notice warning fellow-start-notice"><Users size={18} /><span><strong>An administrator is connected to this VM.</strong> Coordinate before making changes.</span></div>}
      {workspace.policy.autoStopMinutes && <div className="notice warning fellow-start-notice"><CircleStop size={18} /><span><strong>Automatic power-down is enabled.</strong> This VM stops after {formatMinutes(workspace.policy.autoStopMinutes)} of continuous runtime{workspace.autoStop.deadline ? ` (currently scheduled for ${formatDate(workspace.autoStop.deadline)})` : ""}.</span></div>}
      <div className="fellow-grid"><section className="panel"><div className="panel-heading"><div><h2>VM controls</h2><p>{instance.runtimeDetail}</p></div><MonitorPlay /></div><div className="metric-grid"><Metric icon={<Cpu />} label="Processors" value={`${instance.cpuCores} vCPU`} /><Metric icon={<MemoryStick />} label="Memory" value={`${instance.ramGb} GB`} /><Metric icon={<HardDrive />} label="Virtual disk" value={`${instance.diskGb} GB`} /><Metric icon={<Archive />} label="Personal snapshots" value={`${workspace.snapshots.filter((snapshot) => snapshot.ownerKind === "fellow").length} / ${workspace.policy.fellowSnapshotQuota}`} /></div><label className={`check-field polished-check ${workspace.policy.clipboardAllowed ? "" : "disabled"}`}><input type="checkbox" checked={clipboardEnabled} disabled={!workspace.policy.clipboardAllowed} onChange={(event) => setClipboardEnabled(event.target.checked)} /><span><strong>Share text clipboard with Windows</strong><small>{workspace.policy.clipboardAllowed ? "Applies the next time you connect or reconnect. File transfer is disabled." : "Disabled for this project by an administrator."}</small></span></label>{workspace.undo && <button className="button secondary full" onClick={async () => setJob(await webApi.undoRestore("fellow"))}><RotateCcw size={15} /> Undo last restore</button>}</section><FellowSnapshotPanel workspace={workspace} onJob={setJob} onRefresh={refresh} notify={setToast} /></div>
    </main>{job && <JobOverlay initial={job} onClose={() => setJob(undefined)} onDone={() => { void refresh(); }} />}{toast && <ToastView toast={toast} onClose={() => setToast(undefined)} />}
  </div>;
}

function FellowSnapshotPanel({ workspace, onJob, onRefresh, notify }: { workspace: FellowWorkspace; onJob: (job: JobRecord) => void; onRefresh: () => Promise<void>; notify: (toast: Toast) => void }) {
  const [name, setName] = useState(""); const [note, setNote] = useState(""); const [confirmSave, setConfirmSave] = useState(false); const [restartAfter, setRestartAfter] = useState(true); const [restore, setRestore] = useState<FellowSnapshot>(); const running = workspace.instance.runtimeState === "running";
  async function save() { const job = await webApi.createSnapshot("fellow", undefined, { name, note, restartAfter: running && restartAfter }); setName(""); setNote(""); setConfirmSave(false); onJob(job); }
  function requestSave() { if (running) { setRestartAfter(true); setConfirmSave(true); } else void save().catch((reason) => notify({ kind: "error", message: errorMessage(reason) })); }
  return <section className="panel fellow-snapshots"><div className="panel-heading"><div><h2>Snapshots</h2><p>Personal restore points and administrator-published baselines</p></div><Archive /></div>{workspace.policy.fellowCanSnapshot && <div className="fellow-snapshot-form"><div className="form-grid two"><label className="field"><span>Snapshot name</span><input value={name} onChange={(event) => setName(event.target.value)} maxLength={80} /></label><label className="field"><span>Note <small>optional</small></span><input value={note} onChange={(event) => setNote(event.target.value)} maxLength={500} /></label></div><button className="button primary" disabled={!name.trim()} onClick={requestSave}><Save size={15} /> Save snapshot</button></div>}<div className="snapshot-list">{workspace.snapshots.length === 0 ? <EmptySnapshots /> : workspace.snapshots.map((snapshot) => <article className="snapshot-row" key={snapshot.id}><span className="snapshot-icon"><Archive /></span><div className="snapshot-info"><div><strong>{snapshot.name}</strong>{snapshot.protected && <span className="tag">Admin protected</span>}</div><small>{formatDate(snapshot.createdAt)} · {formatBytes(snapshot.archiveBytes)}</small>{snapshot.note && <p>{snapshot.note}</p>}<code>{snapshot.id}</code></div><div className="snapshot-actions"><button className="tiny-icon" title="Copy snapshot ID" onClick={() => copyText(snapshot.id, notify)}><Copy size={14} /></button>{snapshot.canEdit && <button className="tiny-icon" title="Rename" onClick={async () => { const next = window.prompt("Snapshot name", snapshot.name); if (next) { await webApi.updateSnapshot("fellow", undefined, snapshot.id, { name: next, note: snapshot.note }); await onRefresh(); } }}><Pencil size={14} /></button>}<button className="button small secondary" onClick={() => setRestore(snapshot)}><RotateCcw size={13} /> Load</button>{snapshot.canDelete && <button className="icon-button danger-text" onClick={async () => { if (window.confirm(`Delete ${snapshot.name}?`)) { await webApi.deleteSnapshot("fellow", undefined, snapshot.id); await onRefresh(); } }}><Trash2 size={15} /></button>}</div></article>)}</div>{confirmSave && <SnapshotSaveConfirmation name={name} restartAfter={restartAfter} setRestartAfter={setRestartAfter} onCancel={() => setConfirmSave(false)} onConfirm={() => void save().catch((reason) => notify({ kind: "error", message: errorMessage(reason) }))} />}{restore && <Modal title="Load this snapshot?" onClose={() => setRestore(undefined)} actions={<><button className="button ghost" onClick={() => setRestore(undefined)}>Cancel</button><button className="button primary" onClick={async () => { const job = await webApi.restoreSnapshot("fellow", undefined, restore.id); setRestore(undefined); onJob(job); }}><RotateCcw size={15} /> Load and leave stopped</button></>}><p>The VM will shut down and load <strong>{restore.name}</strong>. Its current disk will be retained temporarily.</p><div className="notice info">The VM remains stopped after loading. Use “Undo last restore” if needed.</div></Modal>}</section>;
}

function CreateInstanceModal({ onClose, onCreated }: { onClose: () => void; onCreated: (job: JobRecord) => void }) {
  const [name, setName] = useState("Windows 11"); const [description, setDescription] = useState(""); const [media, setMedia] = useState<MediaIndex>(); const [isoMediaId, setIsoMediaId] = useState(""); const [packageMediaId, setPackageMediaId] = useState(""); const [diskGb, setDiskGb] = useState(64); const [ramGb, setRamGb] = useState(8); const [cpuCores, setCpuCores] = useState(4); const [busy, setBusy] = useState(false); const [error, setError] = useState("");
  const load = useCallback(async (rescan = false) => { const index = rescan ? await webApi.rescanMedia() : await webApi.media(); setMedia(index); setIsoMediaId((current) => current || index.items.find((item) => item.kind === "iso")?.id || ""); setPackageMediaId((current) => current || index.items.find((item) => item.kind === "package")?.id || ""); }, []);
  useEffect(() => { load().catch((reason) => setError(errorMessage(reason))); }, [load]);
  async function submit() { if (!isoMediaId || !packageMediaId || !name.trim()) return setError("Select both a Windows ISO and an application package."); setBusy(true); setError(""); try { const request: AdminCreateRequest = { name: name.trim(), description: description.trim(), isoMediaId, packageMediaId, diskGb, ramGb, cpuCores }; onCreated(await webApi.adminCreate(request)); } catch (reason) { setError(errorMessage(reason)); setBusy(false); } }
  const isos = media?.items.filter((item) => item.kind === "iso") ?? []; const packages = media?.items.filter((item) => item.kind === "package") ?? [];
  return <Modal title="Create a managed Windows VM" onClose={busy ? undefined : onClose} actions={<><button className="button ghost" disabled={busy} onClick={onClose}>Cancel</button><button className="button primary" disabled={busy || !isoMediaId || !packageMediaId} onClick={submit}>{busy ? "Creating…" : "Create VM"}</button></>}><div className="create-web-form"><div className="form-grid two"><label className="field"><span>VM name</span><input value={name} onChange={(event) => setName(event.target.value)} maxLength={80} /></label><label className="field"><span>Description <small>optional</small></span><input value={description} onChange={(event) => setDescription(event.target.value)} maxLength={500} /></label></div><div className="form-grid two"><label className="field"><span>Windows 11 ISO</span><select value={isoMediaId} onChange={(event) => setIsoMediaId(event.target.value)}><option value="">Select server media…</option>{isos.map((item) => <option key={item.id} value={item.id}>{item.filename} · {formatBytes(item.bytes)}</option>)}</select></label><label className="field"><span>Application package (.msix)</span><select value={packageMediaId} onChange={(event) => setPackageMediaId(event.target.value)}><option value="">Select server media…</option>{packages.map((item) => <option key={item.id} value={item.id}>{item.filename} · {item.versionLabel}</option>)}</select></label></div><button className="button secondary" disabled={busy} onClick={() => void load(true).catch((reason) => setError(errorMessage(reason)))}><RefreshCw size={15} /> Rescan read-only media directory</button><div className="form-grid three"><label className="field"><span>Disk (GB)</span><input type="number" min={64} max={2048} value={diskGb} onChange={(event) => setDiskGb(Number(event.target.value))} /></label><label className="field"><span>RAM (GB)</span><input type="number" min={2} max={128} value={ramGb} onChange={(event) => setRamGb(Number(event.target.value))} /></label><label className="field"><span>Processors</span><input type="number" min={1} max={128} value={cpuCores} onChange={(event) => setCpuCores(Number(event.target.value))} /></label></div><div className="notice info"><ShieldCheck size={17} /><span>Windows 11 Pro is selected by default. The generated local account is <strong>winDocker</strong>. The ISO is referenced centrally; the selected package is copied once to <strong>C:\OEM\Payload</strong> and is never installed automatically.</span></div>{(!isos.length || !packages.length) && <div className="notice warning"><CircleAlert size={17} /><span>The administrator must place one `.iso` and one `.msix` in the configured server media directory, then rescan.</span></div>}{error && <div className="form-error">{error}</div>}</div></Modal>;
}

function MediaView({ notify }: { notify: (toast: Toast) => void }) {
  const [media, setMedia] = useState<MediaIndex>();
  const load = useCallback(async (rescan = false) => { const value = rescan ? await webApi.rescanMedia() : await webApi.media(); setMedia(value); if (rescan) notify({ kind: "success", message: `Indexed ${value.items.length} server media files` }); }, [notify]);
  useEffect(() => { load().catch((reason) => notify({ kind: "error", message: errorMessage(reason) })); }, [load, notify]);
  return <div className="standard-page"><header className="page-heading"><div><span className="eyebrow">Read-only server storage</span><h1>Media catalog</h1><p>Files are managed on the host, never uploaded, renamed, or deleted from this browser.</p></div><button className="button primary" onClick={() => void load(true).catch((reason) => notify({ kind: "error", message: errorMessage(reason) }))}><RefreshCw size={15} /> Rescan</button></header><section className="panel"><div className="media-table">{media?.items.map((item) => <article key={item.id}><span className="media-icon">{item.kind === "iso" ? <FileArchive /> : <Box />}</span><div><strong>{item.filename}</strong><small>{item.kind === "iso" ? "Windows ISO" : item.versionLabel} · {formatBytes(item.bytes)} · {formatDate(item.modifiedAt)}</small><code>sha256:{item.sha256}</code></div><span className="tag">Read only</span></article>)}{media && media.items.length === 0 && <div className="empty-mini"><FileArchive /><strong>No supported media found</strong><span>Add `.iso` and `.msix` files to the configured host directory.</span></div>}</div></section><p className="muted">Last scan: {media?.scannedAt ? formatDate(media.scannedAt) : "Never"}</p></div>;
}

function AdminsView({ currentEmail, notify }: { currentEmail?: string; notify: (toast: Toast) => void }) {
  const [accounts, setAccounts] = useState<AdminAccount[]>([]);
  const [sync, setSync] = useState<CloudflareSyncOverview>();
  const [preview, setPreview] = useState<CloudflareSyncPreview>();
  const [email, setEmail] = useState("");
  const [displayName, setDisplayName] = useState("");
  const [busy, setBusy] = useState(false);
  const [secret, setSecret] = useState<{ email: string; password: string; cloudflareStatus: CloudflareMembershipStatus }>();
  const refresh = useCallback(async () => {
    const [nextAccounts, nextSync] = await Promise.all([webApi.admins(), webApi.cloudflareSync()]);
    setAccounts(nextAccounts);
    setSync(nextSync);
  }, []);
  useEffect(() => {
    refresh().catch((reason) => notify({ kind: "error", message: errorMessage(reason) }));
    const timer = window.setInterval(() => void refresh().catch(() => undefined), 8000);
    return () => window.clearInterval(timer);
  }, [refresh, notify]);
  async function create() {
    const result = await webApi.createAdmin(email, displayName);
    setSecret({ email: result.account.email, password: result.temporaryPassword, cloudflareStatus: result.account.cloudflareStatus });
    setEmail("");
    setDisplayName("");
    await refresh();
  }
  async function reset(account: AdminAccount) {
    if (!window.confirm(`Reset the password and revoke all sessions for ${account.email}?`)) return;
    const result = await webApi.resetAdminPassword(account.id);
    setSecret({ email: result.account.email, password: result.temporaryPassword, cloudflareStatus: result.account.cloudflareStatus });
    await refresh();
  }
  async function testConnection() {
    setBusy(true);
    try {
      setPreview(await webApi.testCloudflareSync());
      notify({ kind: "success", message: "Cloudflare discovery completed without changing either policy" });
    } finally {
      setBusy(false);
    }
  }
  async function retrySync() {
    setBusy(true);
    try {
      setSync(await webApi.retryCloudflareSync());
      await refresh();
      notify({ kind: "success", message: "Cloudflare reconciliation completed" });
    } finally {
      setBusy(false);
    }
  }
  return <div className="standard-page">
    <header className="page-heading"><div><span className="eyebrow">Full-equivalence administrators</span><h1>Administrators</h1><p>Active local accounts and VM assignments are reconciled to the two existing Cloudflare Access policies.</p></div></header>
    <section className="panel settings-panel cloudflare-sync-panel">
      <div className="panel-heading"><div><h2>Cloudflare Access synchronization</h2><p>Discovery is hostname-based. Policy IDs are pinned after safe adoption and structural drift pauses writes.</p></div><ShieldCheck /></div>
      {sync && <><div className="sync-summary"><CloudflareStatusBadge status={sync.status as CloudflareMembershipStatus} /><span>Mode: <strong>{sync.mode}</strong></span><span>Administrators: <strong>{sync.desiredAdminCount}</strong></span><span>VM access: <strong>{sync.desiredFellowCount}</strong></span></div><dl className="detail-list"><div><dt>Administrator application</dt><dd>{sync.adminHostname}{sync.adminApplicationId ? ` · ${sync.adminApplicationId}` : ""}</dd></div><div><dt>VM-access application</dt><dd>{sync.fellowHostname}{sync.fellowApplicationId ? ` · ${sync.fellowApplicationId}` : ""}</dd></div><div><dt>Last successful write</dt><dd>{sync.lastSuccessAt ? formatDate(sync.lastSuccessAt) : "Never"}</dd></div><div><dt>Last observation</dt><dd>{sync.lastObservedAt ? formatDate(sync.lastObservedAt) : "Never"}</dd></div><div><dt>Next retry</dt><dd>{sync.nextAttemptAt ? new Date(sync.nextAttemptAt * 1000).toLocaleString() : "Not scheduled"}{sync.attemptCount ? ` · attempt ${sync.attemptCount}` : ""}</dd></div><div><dt>Protected backup</dt><dd>{sync.lastBackupAt ? formatDate(sync.lastBackupAt) : "Not created yet"}</dd></div></dl></>}
      {sync?.lastError && <div className="notice warning"><CircleAlert size={17} /><span>{sync.lastError}</span></div>}
      {sync?.mode === "disabled" && <div className="notice subtle">Automatic membership is disabled. Enable observe mode only after installing the scoped token and account ID on the server.</div>}
      <div className="button-row"><button className="button secondary" disabled={busy || !sync?.configured} onClick={() => void testConnection().catch((reason) => notify({ kind: "error", message: errorMessage(reason) }))}><RefreshCw size={15} /> Test without writes</button><button className="button primary" disabled={busy || !sync?.configured} onClick={() => void retrySync().catch((reason) => notify({ kind: "error", message: errorMessage(reason) }))}><RotateCcw size={15} /> Retry now</button></div>
    </section>
    <div className="settings-layout"><section className="panel settings-panel"><div className="panel-heading"><div><h2>Add an administrator</h2><p>A temporary password is generated and must be changed at first sign-in.</p></div><UserRound /></div><label className="field"><span>Email</span><input type="email" value={email} onChange={(event) => setEmail(event.target.value)} /></label><label className="field"><span>Display name</span><input value={displayName} onChange={(event) => setDisplayName(event.target.value)} /></label><button className="button primary" disabled={!email || !displayName.trim()} onClick={() => void create().catch((reason) => notify({ kind: "error", message: errorMessage(reason) }))}><Plus size={15} /> Add administrator</button><div className="notice info"><ShieldCheck size={17} /><span>Local access is created immediately. Edge membership is queued and shown as Synced before the credentials should be shared.</span></div></section><section className="panel settings-panel"><div className="panel-heading"><div><h2>Existing administrators</h2><p>The last active administrator cannot be deactivated.</p></div><Users /></div><div className="account-list">{accounts.map((account) => <article key={account.id}><div><strong>{account.displayName}</strong><small>{account.email} · {account.active ? "Active" : "Inactive"}{account.mustChangePassword ? " · Password change required" : ""}</small><CloudflareStatusBadge status={account.cloudflareStatus} /></div><div className="button-row"><button className="button small secondary" onClick={() => void reset(account)}>Reset password</button><button className="button small danger-subtle" disabled={account.email === currentEmail} onClick={async () => { await webApi.setAdminActive(account.id, !account.active); await refresh(); }}>{account.active ? "Deactivate" : "Activate"}</button></div></article>)}</div></section></div>
    {secret && <Modal title="Temporary administrator password" onClose={() => setSecret(undefined)} actions={<button className="button primary" onClick={() => setSecret(undefined)}>I saved it</button>}><p>Share this through a secure channel. It is shown only once and must be changed at first sign-in.</p>{secret.cloudflareStatus !== "synced" && <div className="notice warning"><CircleAlert size={17} /><span>Cloudflare Access is {secret.cloudflareStatus}. Save the password now, but wait for Synced before asking this administrator to sign in.</span></div>}<SecretRow label="Email" value={secret.email} notify={notify} /><SecretRow label="Temporary password" value={secret.password} notify={notify} /></Modal>}
    {preview && <Modal title="Cloudflare policy preview" onClose={() => setPreview(undefined)} actions={<button className="button primary" onClick={() => setPreview(undefined)}>Close</button>}><p>This check performed discovery and validation only. It did not update either policy.</p><div className={`notice ${preview.safeToManage ? "info" : "warning"}`}><ShieldCheck size={17} /><span>{preview.safeToManage ? "Both policies are safe for managed reconciliation." : preview.warnings.join(" ")}</span></div><CloudflarePolicyPreviewDetails label="Administrator policy" policy={preview.admin} /><CloudflarePolicyPreviewDetails label="VM-access policy" policy={preview.fellow} /></Modal>}
  </div>;
}

function FinalizeConfirmation({ packageName, onCancel, onConfirm }: { packageName?: string; onCancel: () => void; onConfirm: (confirmations: FinalizeConfirmations) => Promise<boolean> }) {
  const [windows, setWindows] = useState(false); const [timezone, setTimezone] = useState(false); const [pkg, setPackage] = useState(false); const [rdp, setRdp] = useState(false); const [busy, setBusy] = useState(false); const [error, setError] = useState(""); const complete = windows && timezone && pkg && rdp;
  return <Modal title="Confirm this VM is ready" onClose={busy ? undefined : onCancel} actions={<><button className="button ghost" disabled={busy} onClick={onCancel}>Cancel</button><button className="button primary" disabled={!complete || busy} onClick={async () => { setBusy(true); setError(""); try { if (!await onConfirm({ confirmWindows11Pro: windows, confirmPacificTime: timezone, confirmPackagePresent: pkg, confirmRdpDesktop: rdp })) setBusy(false); } catch (reason) { setError(errorMessage(reason)); setBusy(false); } }}><ShieldCheck size={15} /> {busy ? "Finalizing…" : "Create baseline and finalize"}</button></>}><p>These guest settings cannot be inspected safely from the Linux host. Confirm each item after checking inside Windows.</p><label className="check-field polished-check"><input type="checkbox" checked={windows} onChange={(event) => setWindows(event.target.checked)} /><span><strong>Windows 11 Pro installation is complete</strong><small>The desktop starts and the local winDocker account works.</small></span></label><label className="check-field polished-check"><input type="checkbox" checked={timezone} onChange={(event) => setTimezone(event.target.checked)} /><span><strong>Windows time zone is Pacific Time</strong><small>Set and verify this manually in Windows Settings.</small></span></label><label className="check-field polished-check"><input type="checkbox" checked={pkg} onChange={(event) => setPackage(event.target.checked)} /><span><strong>{packageName || "The selected .msix"} is present</strong><small>Verify the original filename under C:\OEM\Payload. Installation remains manual.</small></span></label><label className="check-field polished-check"><input type="checkbox" checked={rdp} onChange={(event) => setRdp(event.target.checked)} /><span><strong>Encrypted browser desktop sign-in works</strong><small>Confirm the RDP session reached the Windows desktop and did not stop at a reconnect or authentication error.</small></span></label><div className="notice warning"><CircleAlert size={17} /><span>Finalization creates a protected baseline, permanently detaches provisioning mounts, and leaves the VM stopped.</span></div>{error && <div className="form-error">{error}</div>}</Modal>;
}

function CredentialRevealModal({ onClose, onReveal }: { onClose: () => void; onReveal: (password: string) => Promise<void> }) {
  const [password, setPassword] = useState(""); const [error, setError] = useState(""); const [busy, setBusy] = useState(false);
  return <Modal title="Reauthenticate to reveal the Windows login" onClose={busy ? undefined : onClose} actions={<><button className="button ghost" disabled={busy} onClick={onClose}>Cancel</button><button className="button primary" disabled={!password || busy} onClick={async () => { setBusy(true); setError(""); try { await onReveal(password); } catch (reason) { setError(errorMessage(reason)); setBusy(false); } }}>Reveal</button></>}><label className="field"><span>Your administrator password</span><input type="password" value={password} onChange={(event) => setPassword(event.target.value)} autoFocus /></label>{error && <div className="form-error">{error}</div>}</Modal>;
}

function JobOverlay({ initial, onClose, onDone }: { initial: JobRecord; onClose: () => void; onDone: () => void }) {
  const [job, setJob] = useState(initial); const terminal = ["succeeded", "failed", "cancelled", "interrupted"].includes(job.status);
  useEffect(() => { if (terminal) { onDone(); return; } const timer = setInterval(() => webApi.job(job.id).then(setJob).catch(() => undefined), 650); return () => clearInterval(timer); }, [job.id, terminal, onDone]);
  const percent = job.total > 0 ? Math.min(job.phase === "committing" ? 100 : 99, Math.round((job.current / job.total) * 100)) : undefined; const canChangeRestart = job.kind === "snapshot" && !terminal && job.phase !== "committing" && job.phase !== "restarting";
  async function toggleRestart(value: boolean) { await webApi.setJobRestart(job.id, value); setJob({ ...job, restartAfter: value }); }
  return <div className="job-overlay"><section className={`job-card ${job.status}`}><div className="operation-card-heading"><span className="operation-mini-icon">{terminal && job.status === "succeeded" ? <Check /> : job.status === "failed" ? <CircleAlert /> : <HardDrive />}</span><div><strong>{terminal ? job.status === "succeeded" ? "Operation complete" : job.status === "cancelled" ? "Operation cancelled" : "Operation needs attention" : job.message}</strong><small>{job.kind.replace(/-/g, " ")} · {job.phase}</small></div>{terminal && <button className="icon-button" onClick={onClose}><X /></button>}</div>{!terminal && <><div className={`progress-track ${percent === undefined ? "indeterminate" : ""}`}><i style={percent === undefined ? undefined : { width: `${percent}%` }} /></div><p>{[percent !== undefined ? `${percent}%` : undefined, job.outputBytes ? `${formatBytes(job.outputBytes)} archive` : undefined, job.bytesPerSecond ? `${formatBytes(job.bytesPerSecond)}/s` : undefined, job.etaSeconds != null && job.etaSeconds > 0 ? `${formatDuration(job.etaSeconds)} remaining` : undefined].filter(Boolean).join(" · ")}</p></>}{canChangeRestart && <label className="check-field job-restart"><input type="checkbox" checked={job.restartAfter} onChange={(event) => void toggleRestart(event.target.checked)} /><span>Start the VM again when the snapshot is ready</span></label>}{job.error && <div className={`notice ${job.integrityUncertain ? "warning" : "error"}`}><CircleAlert size={17} /><span>{job.error}{job.integrityUncertain && " The disk state could not be confirmed; the VM was left stopped for administrator review."}</span></div>}<div className="button-row">{!terminal && job.cancellable && <button className="button danger-subtle" onClick={() => void webApi.cancelJob(job.id)}>Cancel safely</button>}{terminal && <button className="button primary" onClick={onClose}>Done</button>}</div></section></div>;
}

function SnapshotSaveConfirmation({ name, restartAfter, setRestartAfter, onCancel, onConfirm }: { name: string; restartAfter: boolean; setRestartAfter: (value: boolean) => void; onCancel: () => void; onConfirm: () => void }) { return <Modal title="Saving a snapshot restarts the VM" onClose={onCancel} actions={<><button className="button ghost" onClick={onCancel}>Not yet</button><button className="button primary" onClick={onConfirm}><Save size={15} /> Save snapshot</button></>}><p>Windows must shut down cleanly before <strong>{name}</strong> can be compressed. Confirm only after work inside the VM is ready for a restart.</p><label className="check-field polished-check"><input type="checkbox" checked={restartAfter} onChange={(event) => setRestartAfter(event.target.checked)} /><span><strong>Start the VM again when the snapshot is ready</strong><small>Enabled by default. You can change this while compression is running.</small></span></label></Modal>; }

function AuditView() { const [events, setEvents] = useState<Awaited<ReturnType<typeof webApi.audit>>>([]); const [error, setError] = useState(""); useEffect(() => { webApi.audit().then(setEvents).catch((reason) => setError(errorMessage(reason))); }, []); return <div className="standard-page"><header className="page-heading"><div><span className="eyebrow">Server accountability</span><h1>Audit log</h1><p>Authentication, assignments, overrides, credential reveals, VM control, desktops, and snapshot mutations are recorded in UTC.</p></div></header><section className="panel"><div className="audit-list">{events.map((event) => <article key={event.id}><span className={`audit-outcome ${event.outcome}`} /><div><strong>{event.action}</strong><small>{event.actorKind} · {formatDate(event.createdAt)}{event.instanceId ? ` · ${event.instanceId.slice(0, 8)}` : ""}</small><p>{event.detail}</p></div></article>)}{!events.length && <div className="empty-mini"><ShieldCheck /><strong>{error || "No audit events yet"}</strong></div>}</div></section></div>; }

function EmptyAdmin({ onCreate }: { onCreate: () => void }) { return <div className="empty-page"><div className="empty-orbit"><span><Server /></span></div><span className="eyebrow">Private VM dispatcher</span><h1>Create the first managed instance</h1><p>Select a Windows ISO and application package from the read-only server catalog, install and validate Windows, then assign a fellow workspace.</p><button className="button primary large" onClick={onCreate}><Plus size={17} /> New Windows VM</button></div>; }
function EmptySnapshots() { return <div className="empty-mini"><Archive /><strong>No snapshots yet</strong><span>Save a restore point before a risky test.</span></div>; }
function Metric({ icon, label, value }: { icon: React.ReactNode; label: string; value: string }) { return <div className="metric"><span>{icon}</span><div><small>{label}</small><strong>{value}</strong></div></div>; }
function Status({ state }: { state: InstanceSummary["runtimeState"] }) { return <span className={`status-pill ${state}`}><i />{state}</span>; }
function CloudflareStatusBadge({ status }: { status: CloudflareMembershipStatus }) { return <span className={`cloudflare-status ${status}`}><i />{status.replace("not-required", "not required")}</span>; }
function CloudflarePolicyPreviewDetails({ label, policy }: { label: string; policy: CloudflareSyncPreview["admin"] }) { return <section className="cloudflare-preview-policy"><strong>{label}</strong><dl className="detail-list"><div><dt>Application</dt><dd>{policy.hostname}<br /><code>{policy.applicationId}</code></dd></div><div><dt>Policy</dt><dd>{policy.currentName} → {policy.proposedName}<br /><code>{policy.policyId}</code> · {policy.policyKind}</dd></div><div><dt>Additions</dt><dd>{policy.additions.length ? policy.additions.join(", ") : "None"}</dd></div><div><dt>Removals</dt><dd>{policy.removals.length ? policy.removals.join(", ") : "None"}</dd></div></dl></section>; }
function CheckToggle({ label, checked, onChange }: { label: string; checked: boolean; onChange: (value: boolean) => void }) { return <label className="check-field"><input type="checkbox" checked={checked} onChange={(event) => onChange(event.target.checked)} /><span>{label}</span></label>; }
function SecretRow({ label, value, notify }: { label: string; value: string; notify: (toast: Toast) => void }) { return <div className="secret-row"><span>{label}</span><code>{value}</code><button className="icon-button bordered" onClick={() => copyText(value, notify)}><Copy size={14} /></button></div>; }
function ToastView({ toast, onClose }: { toast: Toast; onClose: () => void }) { return <div className={`toast ${toast.kind}`} role="status">{toast.kind === "error" ? <CircleAlert size={17} /> : <Check size={17} />}<span>{toast.message}</span><button onClick={onClose}><X size={15} /></button></div>; }
function CenteredMessage({ title, detail, action }: { title: string; detail: string; action?: React.ReactNode }) { return <div className="web-login"><div className="web-login-card centered"><div className="login-logo"><MonitorPlay /></div><h1>{title}</h1><p>{detail}</p>{action}</div></div>; }

function formatMinutes(minutes: number) { if (minutes % 1440 === 0) return `${minutes / 1440} day${minutes === 1440 ? "" : "s"}`; if (minutes % 60 === 0) return `${minutes / 60} hour${minutes === 60 ? "" : "s"}`; return `${minutes} minute${minutes === 1 ? "" : "s"}`; }
function formatDuration(seconds: number) { if (seconds < 60) return `${seconds} second${seconds === 1 ? "" : "s"}`; const minutes = Math.ceil(seconds / 60); if (minutes < 60) return `${minutes} minute${minutes === 1 ? "" : "s"}`; const hours = Math.ceil(minutes / 60); return `${hours} hour${hours === 1 ? "" : "s"}`; }
function localDateTime(epochSeconds: number) { const date = new Date(epochSeconds * 1000); const local = new Date(date.getTime() - date.getTimezoneOffset() * 60_000); return local.toISOString().slice(0, 16); }
function yesNo(value: boolean) { return value ? "Complete" : "Pending"; }
async function copyText(value: string, notify: (toast: Toast) => void) { try { await navigator.clipboard.writeText(value); notify({ kind: "success", message: "Copied to clipboard" }); } catch { notify({ kind: "error", message: "Clipboard access was denied" }); } }
function fellowIdFromPath() { return window.location.pathname.match(/^\/v\/([A-Za-z0-9_-]+)\/?$/)?.[1]; }
function trackDesktopPresence(popup: Window | null, heartbeat: (connected: boolean) => Promise<void>) { void heartbeat(true).catch(() => undefined); const timer = window.setInterval(() => { const connected = Boolean(popup && !popup.closed); void heartbeat(connected).catch(() => undefined); if (!connected) window.clearInterval(timer); }, 15000); }
