import { useCallback, useEffect, useMemo, useState } from "react";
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
  X,
} from "lucide-react";
import { Modal } from "./components/Modal";
import type { InstanceSummary, SnapshotMetadata, UpdateInstanceRequest } from "./types";
import {
  uploadMedia,
  webApi,
  type AdminCreateRequest,
  type AdminInstance,
  type FellowSnapshot,
  type FellowWorkspace,
  type InstancePolicy,
  type JobRecord,
  type SessionInfo,
  type UploadResult,
} from "./webApi";
import { errorMessage, formatBytes, formatDate } from "./utils";

type Toast = { kind: "success" | "error" | "info"; message: string };

export default function WebApp() {
  const fellowPublicId = fellowIdFromPath();
  const [session, setSession] = useState<SessionInfo>();
  const [checking, setChecking] = useState(true);

  useEffect(() => {
    webApi.session().then(setSession).catch(() => undefined).finally(() => setChecking(false));
  }, []);

  if (checking) return <CenteredMessage title="Opening WinDocker" detail="Checking your session…" />;
  if (!session) return <Login fellowPublicId={fellowPublicId} onLogin={setSession} />;
  if (fellowPublicId && session.role !== "fellow") {
    return <CenteredMessage title="This is a fellow workspace link" detail="Sign out of the administrator console before opening this workspace." action={<button className="button primary" onClick={() => webApi.logout().then(() => setSession(undefined))}>Sign out</button>} />;
  }
  return session.role === "admin"
    ? <AdminConsole session={session} onLogout={() => setSession(undefined)} />
    : <FellowConsole session={session} onLogout={() => setSession(undefined)} />;
}

function Login({ fellowPublicId, onLogin }: { fellowPublicId?: string; onLogin: (session: SessionInfo) => void }) {
  const [username, setUsername] = useState(fellowPublicId ? "fellow" : "admin");
  const [password, setPassword] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  async function submit(event: React.FormEvent) {
    event.preventDefault();
    setBusy(true); setError("");
    try {
      onLogin(fellowPublicId
        ? await webApi.fellowLogin(fellowPublicId, username, password)
        : await webApi.adminLogin(username, password));
    } catch (reason) { setError(errorMessage(reason)); }
    finally { setBusy(false); }
  }

  return <div className="web-login">
    <form className="web-login-card" onSubmit={submit}>
      <div className="login-logo"><MonitorPlay /></div>
      <span className="eyebrow">{fellowPublicId ? "Assigned Windows workspace" : "Private control plane"}</span>
      <h1>{fellowPublicId ? "Open your workspace" : "WinDocker Studio"}</h1>
      <p>{fellowPublicId ? "Sign in with the username and password supplied with this link." : "Administrator access controls every VM on this server."}</p>
      <label className="field"><span>Username</span><input value={username} onChange={(event) => setUsername(event.target.value)} autoComplete="username" autoFocus /></label>
      <label className="field"><span>Password</span><input type="password" value={password} onChange={(event) => setPassword(event.target.value)} autoComplete="current-password" /></label>
      {error && <div className="form-error" role="alert">{error}</div>}
      <button className="button primary large full" disabled={busy || !username || !password}>{busy ? "Signing in…" : "Sign in"}</button>
      <div className="notice subtle"><ShieldCheck size={17} /><span>Opening this page never starts the VM.</span></div>
    </form>
  </div>;
}

function AdminConsole({ onLogout }: { session: SessionInfo; onLogout: () => void }) {
  const [instances, setInstances] = useState<AdminInstance[]>([]);
  const [selectedId, setSelectedId] = useState<string>();
  const [createOpen, setCreateOpen] = useState(false);
  const [auditOpen, setAuditOpen] = useState(false);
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
  useEffect(() => { if (!toast) return; const timer = setTimeout(() => setToast(undefined), 5000); return () => clearTimeout(timer); }, [toast]);

  async function logout() { await webApi.logout(); onLogout(); }

  return <div className="app-shell web-shell">
    <aside className="sidebar">
      <div className="brand"><span><MonitorPlay /></span><div><strong>WinDocker</strong><small>Server</small></div></div>
      <button className="button primary new-instance" onClick={() => setCreateOpen(true)}><Plus size={17} /> New instance</button>
      <div className="sidebar-label"><span>Instances</span><span>{instances.length}</span></div>
      <div className="instance-nav">{instances.length === 0 ? <div className="sidebar-empty"><Box /><span>No instances yet</span></div> : instances.map(({ instance }) => <button key={instance.id} className={!auditOpen && selectedId === instance.id ? "active" : ""} onClick={() => { setSelectedId(instance.id); setAuditOpen(false); }}><span className={`nav-vm-icon ${instance.runtimeState}`}><MonitorPlay /></span><span><strong>{instance.name}</strong><small><i className={instance.runtimeState} />{instance.runtimeState} · {instance.ramGb} GB</small></span></button>)}</div>
      <nav className="sidebar-footer">
        <button className={auditOpen ? "active" : ""} onClick={() => setAuditOpen(true)}><ShieldCheck size={17} /> Audit log</button>
        <button onClick={logout}><LogOut size={17} /> Sign out</button>
      </nav>
      <div className="runtime-chip ready"><i /><span><strong>Control plane online</strong><small>Private single-server mode</small></span></div>
    </aside>
    <main className="main-content">
      {auditOpen ? <AuditView /> : selected ? <AdminInstanceView value={selected} onRefresh={refresh} onJob={setJob} notify={setToast} /> : <EmptyAdmin onCreate={() => setCreateOpen(true)} />}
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

  const refreshSnapshots = useCallback(() => webApi.adminSnapshots(instance.id).then(setSnapshots), [instance.id]);
  useEffect(() => { void refreshSnapshots(); }, [refreshSnapshots]);

  async function lifecycle(action: "start" | "stop" | "restart") { onJob(await webApi.lifecycle("admin", instance.id, action)); }
  async function desktop(protocol = "rdp") {
    const popup = window.open("about:blank", "_blank");
    try { const { url } = await webApi.desktop("admin", instance.id, protocol); if (popup) popup.location.href = url; else window.open(url, "_blank", "noopener"); }
    catch (reason) { popup?.close(); notify({ kind: "error", message: errorMessage(reason) }); }
  }

  return <div className="instance-page">
    <header className="instance-hero">
      <div className="instance-title"><span className={`vm-glyph ${instance.runtimeState}`}><MonitorPlay /></span><div><div className="title-row"><h1>{instance.name}</h1><Status state={instance.runtimeState} /></div><p>{instance.description || "Managed Windows workspace"}</p></div></div>
      <div className="hero-actions">
        {instance.runtimeState === "running" ? <><button className="button secondary" onClick={() => desktop()}><ExternalLink size={16} /> Open desktop</button><button className="button secondary" onClick={() => lifecycle("restart")}><RefreshCw size={16} /> Restart</button><button className="button danger-subtle" onClick={() => lifecycle("stop")}><Square size={15} /> Stop</button></> : <button className="button primary" onClick={() => lifecycle("start")}><Play size={16} /> Start</button>}
      </div>
    </header>
    <div className="connect-strip"><div><span className="pulse-dot" /><div><strong>{instance.runtimeState === "running" ? "Ready for an encrypted browser desktop" : `Instance is ${instance.runtimeState}`}</strong><small>{instance.runtimeDetail}</small></div></div><div className="connect-actions"><button className="button secondary" disabled={instance.runtimeState !== "running"} onClick={() => desktop("vnc")}><MonitorPlay size={16} /> Installation console</button></div></div>
    <nav className="tabs">
      {(["overview", "snapshots", "access", "settings"] as const).map((name) => <button key={name} className={tab === name ? "active" : ""} onClick={() => setTab(name)}>{name[0].toUpperCase() + name.slice(1)}{name === "snapshots" && <span>{instance.snapshotCount}</span>}</button>)}
    </nav>
    {tab === "overview" && <AdminOverview value={value} onUndo={async () => onJob(await webApi.undoRestore("admin", instance.id))} />}
    {tab === "snapshots" && <AdminSnapshots instance={instance} snapshots={snapshots} onRefresh={async () => { await refreshSnapshots(); await onRefresh(); }} onJob={onJob} notify={notify} />}
    {tab === "access" && <AccessPanel value={value} onRefresh={onRefresh} notify={notify} />}
    {tab === "settings" && <AdminSettings value={value} onRefresh={onRefresh} onDelete={() => setConfirmDelete(true)} notify={notify} />}
    {confirmDelete && <Modal danger title="Delete this VM and every restore point?" onClose={() => setConfirmDelete(false)} actions={<><button className="button ghost" onClick={() => setConfirmDelete(false)}>Cancel</button><button className="button danger" onClick={async () => { setConfirmDelete(false); onJob(await webApi.adminDelete(instance.id)); }}><Trash2 size={15} /> Delete permanently</button></>}><p>This removes the Windows disk, installation media, payload, access grant, snapshots, and rollback data. It cannot be undone.</p></Modal>}
  </div>;
}

function AdminOverview({ value, onUndo }: { value: AdminInstance; onUndo: () => void }) {
  const instance = value.instance;
  return <div className="overview-layout">
    <section className="panel"><div className="panel-heading"><div><h2>Virtual hardware</h2><p>Configured capacity and current host allocation</p></div></div><div className="metric-grid"><Metric icon={<Cpu />} label="Processors" value={`${instance.cpuCores} vCPU`} /><Metric icon={<MemoryStick />} label="Memory" value={`${instance.ramGb} GB`} /><Metric icon={<HardDrive />} label="Virtual capacity" value={`${instance.diskGb} GB`} /><Metric icon={<Archive />} label="Host disk used" value={formatBytes(instance.diskBytesUsed)} /></div></section>
    <section className="panel"><div className="panel-heading"><div><h2>Imported media</h2><p>One-time, self-contained instance inputs</p></div></div><div className="media-list"><div><span className="media-icon"><FileArchive /></span><div><strong>{instance.isoFilename}</strong><small>{formatBytes(instance.isoBytes)}</small></div><span className="tag">Instance copy</span></div><div><span className="media-icon"><Box /></span><div><strong>{instance.payload.kind === "none" ? "No payload" : instance.payload.sourceName}</strong><small>{instance.payload.kind === "none" ? "No additional files" : `${instance.payload.fileCount} files · ${formatBytes(instance.payload.totalBytes)}`}</small></div><span className="tag">No live link</span></div></div></section>
    <section className="panel"><div className="panel-heading"><div><h2>Fellow access</h2><p>Visiting a workspace link never starts the VM.</p></div><ShieldCheck className="safe-icon" /></div><dl className="detail-list"><div><dt>Status</dt><dd>{value.access?.enabled ? "Assigned" : "Not assigned"}</dd></div><div><dt>Snapshot quota</dt><dd>{value.policy.fellowSnapshotQuota}</dd></div><div><dt>Power behavior</dt><dd>{value.policy.autoStopMinutes ? `Stop after ${formatMinutes(value.policy.autoStopMinutes)} running` : "Never stop automatically"}</dd></div>{value.autoStop.deadline && <div><dt>Next automatic stop</dt><dd>{formatDate(value.autoStop.deadline)}</dd></div>}</dl></section>
    <section className="panel snapshot-summary"><div><span className="media-icon"><RotateCcw /></span><div><h2>{value.undo ? "Undo available" : "No pending restore"}</h2><p>{value.undo ? `Previous disk retained since ${formatDate(value.undo.createdAt)}.` : "A successful restore creates a transactional rollback."}</p></div></div><button className="button secondary" disabled={!value.undo} onClick={onUndo}>Undo last restore</button></section>
  </div>;
}

function AdminSnapshots({ instance, snapshots, onRefresh, onJob, notify }: { instance: InstanceSummary; snapshots: SnapshotMetadata[]; onRefresh: () => Promise<void>; onJob: (job: JobRecord) => void; notify: (toast: Toast) => void }) {
  const [name, setName] = useState("");
  const [note, setNote] = useState("");
  const [confirmSave, setConfirmSave] = useState(false);
  const [restartAfter, setRestartAfter] = useState(true);
  const [restore, setRestore] = useState<SnapshotMetadata>();

  async function save() {
    const job = await webApi.createSnapshot("admin", instance.id, { name, note, restartAfter: instance.runtimeState === "running" && restartAfter, protected: true, fellowVisible: false });
    setName(""); setNote(""); setConfirmSave(false); onJob(job);
  }
  function requestSave() {
    if (instance.runtimeState === "running") { setRestartAfter(true); setConfirmSave(true); }
    else void save().catch((reason) => notify({ kind: "error", message: errorMessage(reason) }));
  }
  async function update(snapshot: SnapshotMetadata, changes: object) { await webApi.updateSnapshot("admin", instance.id, snapshot.id, changes); await onRefresh(); }

  return <div className="snapshots-layout">
    <section className="panel snapshot-create"><div className="panel-heading"><div><h2>Save a snapshot</h2><p>A cold, checksummed disk restore point</p></div><Archive /></div><label className="field"><span>Name</span><input value={name} onChange={(event) => setName(event.target.value)} maxLength={80} placeholder="Before a risky change" /></label><label className="field"><span>Notes <small>optional</small></span><textarea value={note} onChange={(event) => setNote(event.target.value)} maxLength={500} rows={3} /></label><button className="button primary full" disabled={!name.trim()} onClick={requestSave}><Save size={16} /> Save snapshot</button><div className="notice subtle">Saving from a running VM first performs a clean shutdown. You will confirm before that happens.</div></section>
    <section className="panel snapshot-list-panel"><div className="panel-heading"><div><h2>Restore points</h2><p>Protected snapshots can be published to the fellow workspace.</p></div></div>{snapshots.length === 0 ? <EmptySnapshots /> : <div className="snapshot-list">{snapshots.map((snapshot) => <article className="snapshot-row" key={snapshot.id}><span className="snapshot-icon"><Archive /></span><div className="snapshot-info"><div><strong>{snapshot.name}</strong><span className="tag">{snapshot.protected ? "Protected" : "Admin"}</span>{snapshot.fellowVisible && <span className="tag green">Published</span>}</div><small>{formatDate(snapshot.createdAt)} · {formatBytes(snapshot.archiveBytes)}</small>{snapshot.note && <p>{snapshot.note}</p>}<code>{snapshot.id}</code></div><div className="snapshot-actions"><button className="tiny-icon" title="Copy snapshot ID" onClick={() => copyText(snapshot.id, notify)}><Copy size={14} /></button><button className="button small secondary" onClick={() => { const next = window.prompt("Snapshot name", snapshot.name); if (next) void update(snapshot, { name: next, note: snapshot.note }); }}><Pencil size={13} /> Rename</button><button className="button small secondary" onClick={() => void update(snapshot, { fellowVisible: !snapshot.fellowVisible, protected: true })}>{snapshot.fellowVisible ? "Unpublish" : "Publish"}</button><button className="button small secondary" onClick={() => setRestore(snapshot)}><RotateCcw size={13} /> Restore</button><button className="icon-button danger-text" onClick={async () => { if (window.confirm(`Delete ${snapshot.name}?`)) { await webApi.deleteSnapshot("admin", instance.id, snapshot.id); await onRefresh(); } }}><Trash2 size={15} /></button></div></article>)}</div>}</section>
    {confirmSave && <SnapshotSaveConfirmation name={name} restartAfter={restartAfter} setRestartAfter={setRestartAfter} onCancel={() => setConfirmSave(false)} onConfirm={() => void save().catch((reason) => notify({ kind: "error", message: errorMessage(reason) }))} />}
    {restore && <Modal title="Restore this snapshot?" onClose={() => setRestore(undefined)} actions={<><button className="button ghost" onClick={() => setRestore(undefined)}>Cancel</button><button className="button primary" onClick={async () => { const job = await webApi.restoreSnapshot("admin", instance.id, restore.id); setRestore(undefined); onJob(job); }}><RotateCcw size={15} /> Restore and leave stopped</button></>}><p>The VM will shut down, its current disk will be retained as a rollback, and <strong>{restore.name}</strong> will be restored.</p><div className="notice info">The restored VM remains stopped. Use “Undo last restore” if the restored state is not useful.</div></Modal>}
  </div>;
}

function AccessPanel({ value, onRefresh, notify }: { value: AdminInstance; onRefresh: () => Promise<void>; notify: (toast: Toast) => void }) {
  const [secret, setSecret] = useState<{ username: string; password: string; url: string }>();
  const [username, setUsername] = useState(value.access?.username ?? "fellow");
  const [expiresLocal, setExpiresLocal] = useState(value.access?.expiresAt ? localDateTime(value.access.expiresAt) : "");
  const [policy, setPolicy] = useState(value.policy);
  useEffect(() => { setPolicy(value.policy); setUsername(value.access?.username ?? "fellow"); setExpiresLocal(value.access?.expiresAt ? localDateTime(value.access.expiresAt) : ""); }, [value.instance.id, value.policy.updatedAt, value.access?.updatedAt]);

  async function rotate() {
    const expiresAt = expiresLocal ? Math.floor(new Date(expiresLocal).getTime() / 1000) : undefined;
    if (expiresAt !== undefined && (!Number.isFinite(expiresAt) || expiresAt <= Date.now() / 1000)) throw new Error("Assignment expiration must be in the future.");
    const response = await webApi.rotateAccess(value.instance.id, username || undefined, expiresAt);
    setSecret({ username: response.grant.username, password: response.password, url: response.workspaceUrl });
    await onRefresh();
  }
  async function savePolicy() {
    const { instanceId: _instance, updatedAt: _updated, ...body } = policy;
    setPolicy(await webApi.adminPolicy(value.instance.id, body));
    notify({ kind: "success", message: "Fellow controls, quotas, and power limit saved" });
  }

  return <div className="settings-layout">
    <section className="panel settings-panel"><div className="panel-heading"><div><h2>Workspace assignment</h2><p>Rotation immediately revokes the prior link, password, and sessions.</p></div><KeyRound /></div><label className="field"><span>Fellow username</span><input value={username} onChange={(event) => setUsername(event.target.value)} /></label><label className="field"><span>Assignment expires <small>optional</small></span><input type="datetime-local" value={expiresLocal} onChange={(event) => setExpiresLocal(event.target.value)} /><small>Leave blank for no expiration. Changing this value takes effect when the assignment is created or rotated.</small></label>{value.access ? <dl className="detail-list"><div><dt>Status</dt><dd>{value.access.enabled ? "Enabled" : "Revoked"}</dd></div><div><dt>Workspace ID</dt><dd><code>{value.access.publicId}</code></dd></div><div><dt>Expiration</dt><dd>{value.access.expiresAt ? new Date(value.access.expiresAt * 1000).toLocaleString() : "No expiration"}</dd></div></dl> : <div className="notice subtle">No fellow has access to this VM.</div>}<div className="button-row"><button className="button primary" onClick={() => void rotate().catch((reason) => notify({ kind: "error", message: errorMessage(reason) }))}><RefreshCw size={15} /> {value.access ? "Rotate assignment" : "Create assignment"}</button>{value.access && <button className="button danger-subtle" onClick={async () => { await webApi.revokeAccess(value.instance.id); await onRefresh(); }}><LockKeyhole size={15} /> Revoke</button>}</div></section>
    <section className="panel settings-panel"><div className="panel-heading"><div><h2>Fellow permissions</h2><p>Defaults permit basic testing controls and three personal snapshots.</p></div><ShieldCheck /></div><div className="form-grid two"><label className="field"><span>Personal snapshot quota</span><input type="number" min={0} max={100} value={policy.fellowSnapshotQuota} onChange={(event) => setPolicy({ ...policy, fellowSnapshotQuota: Number(event.target.value) })} /></label><label className="field"><span>Snapshot storage limit (GB) <small>optional</small></span><input type="number" min={1} value={policy.maxSnapshotBytes ? Math.ceil(policy.maxSnapshotBytes / (1024 ** 3)) : ""} placeholder="No byte limit" onChange={(event) => setPolicy({ ...policy, maxSnapshotBytes: event.target.value ? Number(event.target.value) * 1024 ** 3 : undefined })} /></label></div><div className="check-grid"><CheckToggle label="Start VM" checked={policy.fellowCanStart} onChange={(value) => setPolicy({ ...policy, fellowCanStart: value })} /><CheckToggle label="Stop VM" checked={policy.fellowCanStop} onChange={(value) => setPolicy({ ...policy, fellowCanStop: value })} /><CheckToggle label="Restart VM" checked={policy.fellowCanRestart} onChange={(value) => setPolicy({ ...policy, fellowCanRestart: value })} /><CheckToggle label="Manage personal snapshots" checked={policy.fellowCanSnapshot} onChange={(value) => setPolicy({ ...policy, fellowCanSnapshot: value })} /></div><label className="field"><span>Automatic power-down after continuous runtime (minutes) <small>optional</small></span><input type="number" min={1} max={10080} value={policy.autoStopMinutes ?? ""} placeholder="Never" onChange={(event) => setPolicy({ ...policy, autoStopMinutes: event.target.value ? Number(event.target.value) : undefined })} /><small>Blank means never. A configured limit stops the VM even if someone is actively using it; Restart begins a new interval.</small></label><div className="notice subtle"><CircleStop size={17} /><span>{policy.autoStopMinutes ? `The VM will stop after ${formatMinutes(policy.autoStopMinutes)} of continuous runtime.` : "The VM will remain running until someone stops it."}</span></div><button className="button primary" onClick={() => void savePolicy().catch((reason) => notify({ kind: "error", message: errorMessage(reason) }))}><Save size={15} /> Save permissions</button></section>
    {secret && <Modal title="Copy these credentials now" onClose={() => setSecret(undefined)} actions={<button className="button primary" onClick={() => setSecret(undefined)}>I saved them</button>}><p>The password is shown only once. Rotating again is the only recovery.</p><SecretRow label="Workspace URL" value={secret.url} notify={notify} /><SecretRow label="Username" value={secret.username} notify={notify} /><SecretRow label="Password" value={secret.password} notify={notify} /></Modal>}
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
  async function save() {
    const request: UpdateInstanceRequest = { instanceId: instance.id, name, description, diskGb, ramGb, cpuCores, networkMode: "local", webPort: instance.webPort, rdpPort: instance.rdpPort };
    await webApi.adminUpdate(instance.id, request); await onRefresh(); notify({ kind: "success", message: "VM settings saved" });
  }
  const stopped = instance.runtimeState === "stopped";
  return <div className="settings-layout"><section className="panel settings-panel"><div className="panel-heading"><div><h2>Identity and resources</h2><p>Stop the VM before changing hardware. Virtual disks cannot shrink.</p></div><Settings /></div>{!stopped && <div className="notice warning"><CircleStop size={17} /><span>Stop this VM before saving changes.</span></div>}<div className="form-grid two"><label className="field"><span>Name</span><input value={name} onChange={(event) => setName(event.target.value)} disabled={!stopped} /></label><label className="field"><span>Description</span><input value={description} onChange={(event) => setDescription(event.target.value)} disabled={!stopped} /></label></div><div className="form-grid three"><label className="field"><span>Disk (GB)</span><input type="number" min={instance.diskGb} max={2048} value={diskGb} onChange={(event) => setDiskGb(Number(event.target.value))} disabled={!stopped} /></label><label className="field"><span>RAM (GB)</span><input type="number" min={2} max={128} value={ramGb} onChange={(event) => setRamGb(Number(event.target.value))} disabled={!stopped} /></label><label className="field"><span>Processors</span><input type="number" min={1} max={128} value={cpuCores} onChange={(event) => setCpuCores(Number(event.target.value))} disabled={!stopped} /></label></div><div className="settings-footer"><button className="button danger-subtle" disabled={!stopped} onClick={onDelete}><Trash2 size={15} /> Delete VM</button><button className="button primary" disabled={!stopped} onClick={() => void save().catch((reason) => notify({ kind: "error", message: errorMessage(reason) }))}><Save size={15} /> Save changes</button></div></section></div>;
}

function FellowConsole({ onLogout }: { session: SessionInfo; onLogout: () => void }) {
  const [workspace, setWorkspace] = useState<FellowWorkspace>();
  const [job, setJob] = useState<JobRecord>();
  const [toast, setToast] = useState<Toast>();
  const [error, setError] = useState("");
  const refresh = useCallback(() => webApi.fellowWorkspace().then((value) => { setWorkspace(value); setJob((current) => current ?? value.activeJob); }), []);
  useEffect(() => { refresh().catch((reason) => setError(errorMessage(reason))); }, [refresh]);
  useEffect(() => { const timer = setInterval(() => refresh().catch(() => undefined), 8000); return () => clearInterval(timer); }, [refresh]);
  if (!workspace) return <CenteredMessage title="Opening your workspace" detail={error || "Loading VM state…"} action={error ? <button className="button primary" onClick={() => { setError(""); void refresh(); }}>Try again</button> : undefined} />;
  const instance = workspace.instance;

  async function lifecycle(action: "start" | "stop" | "restart") { setJob(await webApi.lifecycle("fellow", undefined, action)); }
  async function desktop() {
    const popup = window.open("about:blank", "_blank");
    try { const { url } = await webApi.desktop("fellow"); if (popup) popup.location.href = url; else window.open(url, "_blank", "noopener"); }
    catch (reason) { popup?.close(); setToast({ kind: "error", message: errorMessage(reason) }); }
  }
  async function logout() { await webApi.logout(); onLogout(); }

  return <div className="fellow-shell">
    <header className="fellow-topbar"><div className="brand"><span><MonitorPlay /></span><div><strong>WinDocker</strong><small>Workspace</small></div></div><button className="button ghost" onClick={logout}><LogOut size={16} /> Sign out</button></header>
    <main className="fellow-main">
      <header className="fellow-hero"><div><span className="eyebrow">Assigned test workspace</span><div className="title-row"><h1>{instance.name}</h1><Status state={instance.runtimeState} /></div><p>{instance.description || "Your administrator-managed Windows VM"}</p></div><div className="hero-actions">{instance.runtimeState === "running" ? <><button className="button primary" onClick={desktop}><ExternalLink size={16} /> Open desktop</button><button className="button secondary" disabled={!workspace.policy.fellowCanRestart} onClick={() => lifecycle("restart")}><RefreshCw size={16} /> Restart</button><button className="button danger-subtle" disabled={!workspace.policy.fellowCanStop} onClick={() => lifecycle("stop")}><Square size={15} /> Stop</button></> : <button className="button primary" disabled={!workspace.policy.fellowCanStart} onClick={() => lifecycle("start")}><Play size={16} /> Start VM</button>}</div></header>
      <div className="notice info fellow-start-notice"><ShieldCheck size={18} /><span><strong>This workspace never starts automatically.</strong> Start it when you are ready. Stopping preserves the Windows disk and all installation progress.</span></div>
      {workspace.policy.autoStopMinutes && <div className="notice warning fellow-start-notice"><CircleStop size={18} /><span><strong>Automatic power-down is enabled.</strong> This VM stops after {formatMinutes(workspace.policy.autoStopMinutes)} of continuous runtime{workspace.autoStop.deadline ? ` (currently scheduled for ${formatDate(workspace.autoStop.deadline)})` : ""}. Restart begins a new interval.</span></div>}
      <div className="fellow-grid">
        <section className="panel"><div className="panel-heading"><div><h2>VM status</h2><p>{instance.runtimeDetail}</p></div><MonitorPlay /></div><div className="metric-grid"><Metric icon={<Cpu />} label="Processors" value={`${instance.cpuCores} vCPU`} /><Metric icon={<MemoryStick />} label="Memory" value={`${instance.ramGb} GB`} /><Metric icon={<HardDrive />} label="Virtual disk" value={`${instance.diskGb} GB`} /><Metric icon={<Archive />} label="Personal quota" value={`${workspace.snapshots.filter((snapshot) => snapshot.ownerKind === "fellow").length} / ${workspace.policy.fellowSnapshotQuota}`} /></div>{workspace.undo && <button className="button secondary full" onClick={async () => setJob(await webApi.undoRestore("fellow"))}><RotateCcw size={15} /> Undo last restore</button>}</section>
        <FellowSnapshotPanel workspace={workspace} onJob={setJob} onRefresh={refresh} notify={setToast} />
      </div>
    </main>
    {job && <JobOverlay initial={job} onClose={() => setJob(undefined)} onDone={() => { void refresh(); }} />}
    {toast && <ToastView toast={toast} onClose={() => setToast(undefined)} />}
  </div>;
}

function FellowSnapshotPanel({ workspace, onJob, onRefresh, notify }: { workspace: FellowWorkspace; onJob: (job: JobRecord) => void; onRefresh: () => Promise<void>; notify: (toast: Toast) => void }) {
  const [name, setName] = useState("");
  const [note, setNote] = useState("");
  const [confirmSave, setConfirmSave] = useState(false);
  const [restartAfter, setRestartAfter] = useState(true);
  const [restore, setRestore] = useState<FellowSnapshot>();
  const running = workspace.instance.runtimeState === "running";

  async function save() {
    const job = await webApi.createSnapshot("fellow", undefined, { name, note, restartAfter: running && restartAfter });
    setName(""); setNote(""); setConfirmSave(false); onJob(job);
  }
  function requestSave() {
    if (running) { setRestartAfter(true); setConfirmSave(true); }
    else void save().catch((reason) => notify({ kind: "error", message: errorMessage(reason) }));
  }
  return <section className="panel fellow-snapshots"><div className="panel-heading"><div><h2>Snapshots</h2><p>Personal restore points and administrator-published baselines</p></div><Archive /></div>{workspace.policy.fellowCanSnapshot && <div className="fellow-snapshot-form"><div className="form-grid two"><label className="field"><span>Snapshot name</span><input value={name} onChange={(event) => setName(event.target.value)} maxLength={80} /></label><label className="field"><span>Note <small>optional</small></span><input value={note} onChange={(event) => setNote(event.target.value)} maxLength={500} /></label></div><button className="button primary" disabled={!name.trim()} onClick={requestSave}><Save size={15} /> Save snapshot</button></div>}<div className="snapshot-list">{workspace.snapshots.length === 0 ? <EmptySnapshots /> : workspace.snapshots.map((snapshot) => <article className="snapshot-row" key={snapshot.id}><span className="snapshot-icon"><Archive /></span><div className="snapshot-info"><div><strong>{snapshot.name}</strong>{snapshot.protected && <span className="tag">Admin protected</span>}</div><small>{formatDate(snapshot.createdAt)} · {formatBytes(snapshot.archiveBytes)}</small>{snapshot.note && <p>{snapshot.note}</p>}<code>{snapshot.id}</code></div><div className="snapshot-actions"><button className="tiny-icon" title="Copy support reference" onClick={() => copyText(snapshot.reference, notify)}><Copy size={14} /></button>{snapshot.canEdit && <button className="tiny-icon" title="Rename" onClick={async () => { const next = window.prompt("Snapshot name", snapshot.name); if (next) { await webApi.updateSnapshot("fellow", undefined, snapshot.id, { name: next, note: snapshot.note }); await onRefresh(); } }}><Pencil size={14} /></button>}<button className="button small secondary" onClick={() => setRestore(snapshot)}><RotateCcw size={13} /> Load</button>{snapshot.canDelete && <button className="icon-button danger-text" onClick={async () => { if (window.confirm(`Delete ${snapshot.name}?`)) { await webApi.deleteSnapshot("fellow", undefined, snapshot.id); await onRefresh(); } }}><Trash2 size={15} /></button>}</div></article>)}</div>
    {confirmSave && <SnapshotSaveConfirmation name={name} restartAfter={restartAfter} setRestartAfter={setRestartAfter} onCancel={() => setConfirmSave(false)} onConfirm={() => void save().catch((reason) => notify({ kind: "error", message: errorMessage(reason) }))} />}
    {restore && <Modal title="Load this snapshot?" onClose={() => setRestore(undefined)} actions={<><button className="button ghost" onClick={() => setRestore(undefined)}>Cancel</button><button className="button primary" onClick={async () => { const job = await webApi.restoreSnapshot("fellow", undefined, restore.id); setRestore(undefined); onJob(job); }}><RotateCcw size={15} /> Load and leave stopped</button></>}><p>The VM will shut down and load <strong>{restore.name}</strong>. Its current disk will be retained temporarily.</p><div className="notice info">The VM remains stopped after loading. If the result is not useful, choose “Undo last restore” before continuing.</div></Modal>}
  </section>;
}

function CreateInstanceModal({ onClose, onCreated }: { onClose: () => void; onCreated: (job: JobRecord) => void }) {
  const [name, setName] = useState("Windows 11");
  const [description, setDescription] = useState("");
  const [iso, setIso] = useState<File>();
  const [payloadKind, setPayloadKind] = useState<"none" | "payload-file" | "payload-folder">("none");
  const [payloadFiles, setPayloadFiles] = useState<File[]>([]);
  const [diskGb, setDiskGb] = useState(64);
  const [ramGb, setRamGb] = useState(8);
  const [cpuCores, setCpuCores] = useState(4);
  const [windowsUsername, setWindowsUsername] = useState("Docker");
  const [windowsPassword, setWindowsPassword] = useState("");
  const [busy, setBusy] = useState(false);
  const [uploadLabel, setUploadLabel] = useState("");
  const [error, setError] = useState("");

  async function submit() {
    if (!iso || !name.trim() || !windowsPassword) { setError("Choose an ISO and complete the VM name and Windows password."); return; }
    setBusy(true); setError("");
    try {
      setUploadLabel("Uploading Windows ISO · 0%");
      const isoUpload = await uploadMedia("iso", [iso], (percent) => setUploadLabel(`Uploading Windows ISO · ${percent}%`));
      let payloadUpload: UploadResult | undefined;
      if (payloadKind !== "none" && payloadFiles.length) {
        setUploadLabel("Uploading one-time payload · 0%");
        payloadUpload = await uploadMedia(payloadKind, payloadFiles, (percent) => setUploadLabel(`Uploading one-time payload · ${percent}%`));
      }
      setUploadLabel("Queuing verified import…");
      const request: AdminCreateRequest = { name: name.trim(), description: description.trim(), isoUploadId: isoUpload.id, payloadUploadId: payloadUpload?.id, diskGb, ramGb, cpuCores, windowsUsername: windowsUsername.trim(), windowsPassword };
      onCreated(await webApi.adminCreate(request));
    } catch (reason) { setError(errorMessage(reason)); setBusy(false); }
  }

  return <Modal title="Create a managed Windows VM" onClose={busy ? undefined : onClose} actions={<><button className="button ghost" disabled={busy} onClick={onClose}>Cancel</button><button className="button primary" disabled={busy || !iso || !windowsPassword} onClick={submit}>{busy ? uploadLabel : "Upload and create"}</button></>}>
    <div className="create-web-form"><div className="form-grid two"><label className="field"><span>VM name</span><input value={name} onChange={(event) => setName(event.target.value)} maxLength={80} /></label><label className="field"><span>Description <small>optional</small></span><input value={description} onChange={(event) => setDescription(event.target.value)} maxLength={500} /></label></div><label className="picker-block web-file-picker"><span className="picker-icon"><FileArchive /></span><span className="picker-body"><strong>Windows ISO</strong><span>{iso?.name || "Choose one .iso file"}</span></span><input type="file" accept=".iso,application/x-iso9660-image" onChange={(event) => setIso(event.target.files?.[0])} /></label><div className="payload-choice"><strong>One-time payload <span className="muted">optional</span></strong><p>Files are copied into this VM once. No live shared folder remains connected.</p><div className="segmented"><button className={payloadKind === "none" ? "active" : ""} onClick={() => { setPayloadKind("none"); setPayloadFiles([]); }}>None</button><button className={payloadKind === "payload-file" ? "active" : ""} onClick={() => { setPayloadKind("payload-file"); setPayloadFiles([]); }}>One file</button><button className={payloadKind === "payload-folder" ? "active" : ""} onClick={() => { setPayloadKind("payload-folder"); setPayloadFiles([]); }}>Folder contents</button></div>{payloadKind !== "none" && <label className="picker-block web-file-picker"><span className="picker-icon"><Box /></span><span className="picker-body"><strong>{payloadKind === "payload-folder" ? "Payload folder" : "Payload file"}</strong><span>{payloadFiles.length ? `${payloadFiles.length} file${payloadFiles.length === 1 ? "" : "s"} selected` : "Choose files"}</span></span><input type="file" multiple={payloadKind === "payload-folder"} {...(payloadKind === "payload-folder" ? { webkitdirectory: "" } : {})} onChange={(event) => setPayloadFiles(Array.from(event.target.files ?? []))} /></label>}</div><div className="form-grid three"><label className="field"><span>Disk (GB)</span><input type="number" min={64} max={2048} value={diskGb} onChange={(event) => setDiskGb(Number(event.target.value))} /></label><label className="field"><span>RAM (GB)</span><input type="number" min={2} max={128} value={ramGb} onChange={(event) => setRamGb(Number(event.target.value))} /></label><label className="field"><span>Processors</span><input type="number" min={1} max={128} value={cpuCores} onChange={(event) => setCpuCores(Number(event.target.value))} /></label></div><div className="form-grid two"><label className="field"><span>Windows administrator</span><input value={windowsUsername} onChange={(event) => setWindowsUsername(event.target.value)} /></label><label className="field"><span>Windows password</span><input type="password" value={windowsPassword} onChange={(event) => setWindowsPassword(event.target.value)} autoComplete="new-password" /></label></div><div className="notice info"><ShieldCheck size={17} /><span>The VM starts only when an administrator or assigned fellow presses Start. Imported payload files are never installed automatically.</span></div>{error && <div className="form-error">{error}</div>}</div>
  </Modal>;
}

function JobOverlay({ initial, onClose, onDone }: { initial: JobRecord; onClose: () => void; onDone: () => void }) {
  const [job, setJob] = useState(initial);
  const terminal = ["succeeded", "failed", "cancelled", "interrupted"].includes(job.status);
  useEffect(() => {
    if (terminal) { onDone(); return; }
    const timer = setInterval(() => webApi.job(job.id).then(setJob).catch(() => undefined), 650);
    return () => clearInterval(timer);
  }, [job.id, terminal, onDone]);
  const percent = job.total > 0 ? Math.min(job.phase === "committing" ? 100 : 99, Math.round((job.current / job.total) * 100)) : undefined;
  const canChangeRestart = job.kind === "snapshot" && !terminal && job.phase !== "committing" && job.phase !== "restarting";
  async function toggleRestart(value: boolean) { await webApi.setJobRestart(job.id, value); setJob({ ...job, restartAfter: value }); }
  return <div className="job-overlay"><section className={`job-card ${job.status}`}><div className="operation-card-heading"><span className="operation-mini-icon">{terminal && job.status === "succeeded" ? <Check /> : job.status === "failed" ? <CircleAlert /> : <HardDrive />}</span><div><strong>{terminal ? job.status === "succeeded" ? "Operation complete" : job.status === "cancelled" ? "Operation cancelled" : "Operation needs attention" : job.message}</strong><small>{job.kind.replace(/-/g, " ")} · {job.phase}</small></div>{terminal && <button className="icon-button" onClick={onClose}><X /></button>}</div>{!terminal && <><div className={`progress-track ${percent === undefined ? "indeterminate" : ""}`}><i style={percent === undefined ? undefined : { width: `${percent}%` }} /></div><p>{[percent !== undefined ? `${percent}%` : undefined, job.outputBytes ? `${formatBytes(job.outputBytes)} archive` : undefined, job.bytesPerSecond ? `${formatBytes(job.bytesPerSecond)}/s` : undefined, job.etaSeconds !== undefined ? `${formatDuration(job.etaSeconds)} remaining` : undefined].filter(Boolean).join(" · ")}</p></>}{canChangeRestart && <label className="check-field job-restart"><input type="checkbox" checked={job.restartAfter} onChange={(event) => void toggleRestart(event.target.checked)} /><span>Start the VM again when the snapshot is ready</span></label>}{job.error && <div className={`notice ${job.integrityUncertain ? "warning" : "error"}`}><CircleAlert size={17} /><span>{job.error}{job.integrityUncertain && " The disk state could not be confirmed; the VM was left stopped for administrator review."}</span></div>}<div className="button-row">{!terminal && job.cancellable && <button className="button danger-subtle" onClick={() => void webApi.cancelJob(job.id)}>Cancel safely</button>}{terminal && <button className="button primary" onClick={onClose}>Done</button>}</div></section></div>;
}

function SnapshotSaveConfirmation({ name, restartAfter, setRestartAfter, onCancel, onConfirm }: { name: string; restartAfter: boolean; setRestartAfter: (value: boolean) => void; onCancel: () => void; onConfirm: () => void }) {
  return <Modal title="Saving a snapshot restarts the VM" onClose={onCancel} actions={<><button className="button ghost" onClick={onCancel}>Not yet</button><button className="button primary" onClick={onConfirm}><Save size={15} /> Save snapshot</button></>}><p>Windows must shut down cleanly before <strong>{name}</strong> can be compressed. Confirm only after any work inside the VM is ready for a restart.</p><label className="check-field polished-check"><input type="checkbox" checked={restartAfter} onChange={(event) => setRestartAfter(event.target.checked)} /><span><strong>Start the VM again when the snapshot is ready</strong><small>Recommended and enabled by default. You can change this while compression is running.</small></span></label></Modal>;
}

function AuditView() {
  const [events, setEvents] = useState<Awaited<ReturnType<typeof webApi.audit>>>([]);
  const [error, setError] = useState("");
  useEffect(() => { webApi.audit().then(setEvents).catch((reason) => setError(errorMessage(reason))); }, []);
  return <div className="standard-page"><header className="page-heading"><div><span className="eyebrow">Server accountability</span><h1>Audit log</h1><p>Authentication, access rotation, VM control, desktop launches, and snapshot mutations are recorded here.</p></div></header><section className="panel"><div className="audit-list">{events.map((event) => <article key={event.id}><span className={`audit-outcome ${event.outcome}`} /><div><strong>{event.action}</strong><small>{event.actorKind} · {formatDate(event.createdAt)}{event.instanceId ? ` · ${event.instanceId.slice(0, 8)}` : ""}</small><p>{event.detail}</p></div></article>)}{!events.length && <div className="empty-mini"><ShieldCheck /><strong>{error || "No audit events yet"}</strong></div>}</div></section></div>;
}

function EmptyAdmin({ onCreate }: { onCreate: () => void }) {
  return <div className="empty-page"><div className="empty-orbit"><span><Server /></span></div><span className="eyebrow">Private VM dispatcher</span><h1>Create the first managed instance</h1><p>Upload a Windows ISO, choose resources and optional one-time payload files, then assign a separate fellow workspace when the installation is ready.</p><button className="button primary large" onClick={onCreate}><Plus size={17} /> New Windows VM</button></div>;
}

function EmptySnapshots() { return <div className="empty-mini"><Archive /><strong>No snapshots yet</strong><span>Save a restore point before a risky test.</span></div>; }
function Metric({ icon, label, value }: { icon: React.ReactNode; label: string; value: string }) { return <div className="metric"><span>{icon}</span><div><small>{label}</small><strong>{value}</strong></div></div>; }
function Status({ state }: { state: InstanceSummary["runtimeState"] }) { return <span className={`status-pill ${state}`}><i />{state}</span>; }
function CheckToggle({ label, checked, onChange }: { label: string; checked: boolean; onChange: (value: boolean) => void }) { return <label className="check-field"><input type="checkbox" checked={checked} onChange={(event) => onChange(event.target.checked)} /><span>{label}</span></label>; }
function SecretRow({ label, value, notify }: { label: string; value: string; notify: (toast: Toast) => void }) { return <div className="secret-row"><span>{label}</span><code>{value}</code><button className="icon-button bordered" onClick={() => copyText(value, notify)}><Copy size={14} /></button></div>; }
function ToastView({ toast, onClose }: { toast: Toast; onClose: () => void }) { return <div className={`toast ${toast.kind}`} role="status">{toast.kind === "error" ? <CircleAlert size={17} /> : <Check size={17} />}<span>{toast.message}</span><button onClick={onClose}><X size={15} /></button></div>; }
function CenteredMessage({ title, detail, action }: { title: string; detail: string; action?: React.ReactNode }) { return <div className="web-login"><div className="web-login-card centered"><div className="login-logo"><MonitorPlay /></div><h1>{title}</h1><p>{detail}</p>{action}</div></div>; }

function formatMinutes(minutes: number) {
  if (minutes % 1440 === 0) return `${minutes / 1440} day${minutes === 1440 ? "" : "s"}`;
  if (minutes % 60 === 0) return `${minutes / 60} hour${minutes === 60 ? "" : "s"}`;
  return `${minutes} minute${minutes === 1 ? "" : "s"}`;
}

function formatDuration(seconds: number) {
  if (seconds < 60) return `${seconds} second${seconds === 1 ? "" : "s"}`;
  const minutes = Math.ceil(seconds / 60);
  if (minutes < 60) return `${minutes} minute${minutes === 1 ? "" : "s"}`;
  const hours = Math.ceil(minutes / 60);
  return `${hours} hour${hours === 1 ? "" : "s"}`;
}

function localDateTime(epochSeconds: number) {
  const date = new Date(epochSeconds * 1000);
  const local = new Date(date.getTime() - date.getTimezoneOffset() * 60_000);
  return local.toISOString().slice(0, 16);
}

async function copyText(value: string, notify: (toast: Toast) => void) {
  try { await navigator.clipboard.writeText(value); notify({ kind: "success", message: "Copied to clipboard" }); }
  catch { notify({ kind: "error", message: "Clipboard access was denied" }); }
}

function fellowIdFromPath() {
  const match = window.location.pathname.match(/^\/v\/([A-Za-z0-9_-]+)\/?$/);
  return match?.[1];
}
