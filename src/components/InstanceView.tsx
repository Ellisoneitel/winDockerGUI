import { useEffect, useState } from "react";
import { openPath, openUrl } from "@tauri-apps/plugin-opener";
import {
  Archive,
  AlertTriangle,
  Box,
  CircleStop,
  Copy,
  Cpu,
  ExternalLink,
  FileArchive,
  FolderOpen,
  Globe2,
  HardDrive,
  MemoryStick,
  MonitorPlay,
  MoreHorizontal,
  Network,
  Pause,
  Pencil,
  Play,
  RefreshCw,
  RotateCcw,
  Save,
  ShieldCheck,
  Trash2,
} from "lucide-react";
import { api } from "../api";
import type {
  AbandonedSnapshotPartial,
  HostInfo,
  InstanceSummary,
  NetworkMode,
  SnapshotMetadata,
  UpdateInstanceRequest,
} from "../types";
import { formatBytes, formatDate, networkLabel } from "../utils";
import { Modal } from "./Modal";

type RunOperation = <T>(task: () => Promise<T>, success?: string) => Promise<T | undefined>;

interface Props {
  instance: InstanceSummary;
  host?: HostInfo;
  busy: boolean;
  run: RunOperation;
  onRefresh: () => Promise<void>;
  onDeleted: () => void;
}

type Tab = "overview" | "snapshots" | "settings";

export function InstanceView({ instance, host, busy, run, onRefresh, onDeleted }: Props) {
  const [tab, setTab] = useState<Tab>("overview");
  const [snapshots, setSnapshots] = useState<SnapshotMetadata[]>([]);
  const [partials, setPartials] = useState<AbandonedSnapshotPartial[]>([]);
  const [snapshotName, setSnapshotName] = useState("");
  const [snapshotNote, setSnapshotNote] = useState("");
  const [restartAfterSnapshot, setRestartAfterSnapshot] = useState(true);
  const [confirmSnapshotSave, setConfirmSnapshotSave] = useState(false);
  const [snapshotModal, setSnapshotModal] = useState<{ kind: "restore" | "delete"; snapshot: SnapshotMetadata }>();
  const [partialToDelete, setPartialToDelete] = useState<AbandonedSnapshotPartial>();
  const [deleteInstanceOpen, setDeleteInstanceOpen] = useState(false);
  const [deleteConfirmation, setDeleteConfirmation] = useState("");
  const [editingSnapshot, setEditingSnapshot] = useState<string>();
  const [editSnapshotName, setEditSnapshotName] = useState("");
  const [editSnapshotNote, setEditSnapshotNote] = useState("");
  const [showMore, setShowMore] = useState(false);

  useEffect(() => {
    setTab("overview");
    setSnapshots([]);
    void loadSnapshots();
  }, [instance.id]);

  useEffect(() => {
    if (tab === "snapshots") void loadSnapshots();
  }, [tab]);

  async function loadSnapshots() {
    const value = await run(() => Promise.all([
      api.listSnapshots(instance.id),
      api.listSnapshotPartials(instance.id),
    ]));
    if (value) {
      setSnapshots(value[0]);
      setPartials(value[1]);
    }
  }

  async function lifecycle(action: "start" | "stop" | "restart" | "pause" | "resume") {
    const messages = {
      start: "Windows is starting",
      stop: "Windows stopped; progress is preserved",
      restart: "Windows restarted",
      pause: "Windows paused",
      resume: "Windows resumed",
    };
    await run(() => api[action](instance.id), messages[action]);
    await onRefresh();
  }

  async function createSnapshot() {
    if (!snapshotName.trim()) return;
    const value = await run(
      () => api.createSnapshot(instance.id, snapshotName, snapshotNote, restartAfterSnapshot),
      "Snapshot saved",
    );
    if (value) {
      setConfirmSnapshotSave(false);
      setSnapshotName("");
      setSnapshotNote("");
      await loadSnapshots();
      await onRefresh();
    }
  }

  function requestSnapshot() {
    if (!snapshotName.trim()) return;
    if (running || paused) {
      setRestartAfterSnapshot(true);
      setConfirmSnapshotSave(true);
    } else {
      void createSnapshot();
    }
  }

  async function restoreSnapshot(snapshot: SnapshotMetadata) {
    const result = await run(
      async () => { await api.restoreSnapshot(instance.id, snapshot.id, false); return true; },
      `Restored “${snapshot.name}”`,
    );
    if (result) {
      setSnapshotModal(undefined);
      await onRefresh();
    }
  }

  async function removeSnapshot(snapshot: SnapshotMetadata) {
    const result = await run(
      async () => { await api.deleteSnapshot(instance.id, snapshot.id); return true; },
      `Deleted snapshot “${snapshot.name}”`,
    );
    if (result) {
      setSnapshotModal(undefined);
      await loadSnapshots();
      await onRefresh();
    }
  }

  async function removePartial(partial: AbandonedSnapshotPartial) {
    const result = await run(
      async () => { await api.deleteSnapshotPartial(instance.id, partial.id); return true; },
      "Incomplete snapshot data deleted",
    );
    if (result) {
      setPartialToDelete(undefined);
      await loadSnapshots();
    }
  }

  async function copyConsoleUrl() {
    await run(async () => {
      await navigator.clipboard.writeText(instance.consoleUrl);
      return true;
    }, "Web console address copied");
  }

  function beginSnapshotEdit(snapshot: SnapshotMetadata) {
    setEditingSnapshot(snapshot.id);
    setEditSnapshotName(snapshot.name);
    setEditSnapshotNote(snapshot.note);
  }

  async function saveSnapshotEdit(snapshot: SnapshotMetadata) {
    const updated = await run(() =>
      api.renameSnapshot(instance.id, snapshot.id, editSnapshotName, editSnapshotNote),
    );
    if (updated) {
      setSnapshots((items) => items.map((item) => item.id === updated.id ? updated : item));
      setEditingSnapshot(undefined);
    }
  }

  async function revealInstance() {
    const path = await run(() => api.instancePath(instance.id));
    if (path) await openPath(path);
  }

  async function removeInstance() {
    if (deleteConfirmation !== instance.name) return;
    const result = await run(async () => { await api.deleteInstance(instance.id); return true; }, "Instance deleted");
    if (result) {
      setDeleteInstanceOpen(false);
      onDeleted();
    }
  }

  const running = instance.runtimeState === "running";
  const paused = instance.runtimeState === "paused";
  const stopped = instance.runtimeState === "stopped" || instance.runtimeState === "missing";

  return (
    <div className="instance-page">
      <header className="instance-hero">
        <div className="instance-title">
          <div className={`vm-glyph ${instance.runtimeState}`}><MonitorPlay /></div>
          <div>
            <div className="title-row"><h1>{instance.name}</h1><StatusPill state={instance.runtimeState} /></div>
            <p>{instance.description || `Windows 11 · ${instance.username}`}</p>
          </div>
        </div>
        <div className="hero-actions">
          {stopped && <button className="button primary" onClick={() => lifecycle("start")} disabled={busy}><Play size={17} /> Start</button>}
          {running && <button className="button secondary" onClick={() => lifecycle("pause")} disabled={busy}><Pause size={17} /> Pause</button>}
          {paused && <button className="button secondary" onClick={() => lifecycle("resume")} disabled={busy}><Play size={17} /> Resume</button>}
          {(running || paused) && <button className="button danger-subtle" onClick={() => lifecycle("stop")} disabled={busy}><CircleStop size={17} /> Stop</button>}
          <div className="menu-wrap">
            <button className="icon-button bordered" onClick={() => setShowMore((value) => !value)}><MoreHorizontal /></button>
            {showMore && <div className="pop-menu">
              <button onClick={() => { setShowMore(false); void revealInstance(); }}><FolderOpen size={16} /> Open instance folder</button>
              {!stopped && <button onClick={() => { setShowMore(false); void lifecycle("restart"); }}><RefreshCw size={16} /> Restart</button>}
              <button className="danger-text" onClick={() => { setShowMore(false); setDeleteInstanceOpen(true); }}><Trash2 size={16} /> Delete instance</button>
            </div>}
          </div>
        </div>
      </header>

      <div className="connect-strip">
        <div><span className="pulse-dot" /><div><strong>{instance.runtimeState === "running" ? "Ready to connect" : `Instance is ${instance.runtimeState}`}</strong><small>{instance.runtimeDetail}</small></div></div>
        <div className="connect-actions">
          <button className="button secondary" onClick={() => openUrl(instance.consoleUrl)} disabled={!running}><ExternalLink size={16} /> Web console</button>
          <button className="button secondary" onClick={() => run(() => api.launchRdp(instance.id))} disabled={!running}><Network size={16} /> Open RDP</button>
          <button className="icon-button bordered" title="Copy web console address" aria-label="Copy web console address" onClick={copyConsoleUrl}><Copy size={16} /></button>
        </div>
      </div>

      <nav className="tabs">
        <button className={tab === "overview" ? "active" : ""} onClick={() => setTab("overview")}>Overview</button>
        <button className={tab === "snapshots" ? "active" : ""} onClick={() => setTab("snapshots")}>Snapshots <span>{instance.snapshotCount}</span></button>
        <button className={tab === "settings" ? "active" : ""} onClick={() => setTab("settings")}>Settings</button>
      </nav>

      {tab === "overview" && <Overview instance={instance} onShowSnapshots={() => setTab("snapshots")} />}
      {tab === "snapshots" && (
        <SnapshotPanel
          instance={instance}
          snapshots={snapshots}
          partials={partials}
          busy={busy}
          name={snapshotName}
          note={snapshotNote}
          restartAfter={restartAfterSnapshot}
          setName={setSnapshotName}
          setNote={setSnapshotNote}
          setRestartAfter={setRestartAfterSnapshot}
          onCreate={requestSnapshot}
          editingId={editingSnapshot}
          editName={editSnapshotName}
          editNote={editSnapshotNote}
          setEditName={setEditSnapshotName}
          setEditNote={setEditSnapshotNote}
          beginEdit={beginSnapshotEdit}
          cancelEdit={() => setEditingSnapshot(undefined)}
          saveEdit={saveSnapshotEdit}
          onRestore={(snapshot) => setSnapshotModal({ kind: "restore", snapshot })}
          onDelete={(snapshot) => setSnapshotModal({ kind: "delete", snapshot })}
          onDeletePartial={setPartialToDelete}
        />
      )}
      {tab === "settings" && <InstanceSettings instance={instance} host={host} busy={busy} run={run} onSaved={onRefresh} onDelete={() => setDeleteInstanceOpen(true)} />}

      {confirmSnapshotSave && (
        <Modal title="Saving a snapshot restarts the VM" onClose={() => setConfirmSnapshotSave(false)} actions={<><button className="button ghost" onClick={() => setConfirmSnapshotSave(false)}>Not yet</button><button className="button primary" onClick={createSnapshot} disabled={busy}><Save size={16} /> Save snapshot</button></>}>
          <p>Windows must shut down cleanly before <strong>{snapshotName}</strong> can be compressed. Confirm only after work inside the VM is ready for a restart.</p>
          <label className="check-field polished-check"><input type="checkbox" checked={restartAfterSnapshot} onChange={(event) => setRestartAfterSnapshot(event.target.checked)} /><span><strong>Start the VM again when the snapshot is ready</strong><small>Recommended and enabled by default.</small></span></label>
        </Modal>
      )}
      {snapshotModal?.kind === "restore" && (
        <Modal title="Restore snapshot?" onClose={() => setSnapshotModal(undefined)} actions={<><button className="button ghost" onClick={() => setSnapshotModal(undefined)}>Cancel</button><button className="button primary" onClick={() => restoreSnapshot(snapshotModal.snapshot)} disabled={busy}><RotateCcw size={16} /> Restore and leave stopped</button></>}>
          <p>Windows will stop, then its current disk will be replaced with <strong>{snapshotModal.snapshot.name}</strong>.</p>
          <div className="notice info">The current disk is retained as a local rollback. The restored VM stays stopped until you start it.</div>
        </Modal>
      )}
      {snapshotModal?.kind === "delete" && (
        <Modal danger title="Delete snapshot?" onClose={() => setSnapshotModal(undefined)} actions={<><button className="button ghost" onClick={() => setSnapshotModal(undefined)}>Cancel</button><button className="button danger" onClick={() => removeSnapshot(snapshotModal.snapshot)} disabled={busy}><Trash2 size={16} /> Delete permanently</button></>}>
          <p>The archive for <strong>{snapshotModal.snapshot.name}</strong> will be permanently removed. The current VM is not changed.</p>
        </Modal>
      )}
      {partialToDelete && (
        <Modal danger title="Delete incomplete snapshot data?" onClose={() => setPartialToDelete(undefined)} actions={<><button className="button ghost" onClick={() => setPartialToDelete(undefined)}>Cancel</button><button className="button danger" onClick={() => removePartial(partialToDelete)} disabled={busy}><Trash2 size={16} /> Delete {formatBytes(partialToDelete.bytes)}</button></>}>
          <p>This partial archive was left by an interrupted or failed snapshot on {formatDate(partialToDelete.modifiedAt)}. It is not a usable restore point.</p>
          <div className="notice warning"><AlertTriangle size={17} /><span>Cleanup is explicit so an active writer is never mistaken for abandoned data. This instance is currently idle, so deletion is safe.</span></div>
        </Modal>
      )}
      {deleteInstanceOpen && (
        <Modal danger title="Delete this instance?" onClose={() => setDeleteInstanceOpen(false)} actions={<><button className="button ghost" onClick={() => setDeleteInstanceOpen(false)}>Cancel</button><button className="button danger" onClick={removeInstance} disabled={busy || deleteConfirmation !== instance.name}><Trash2 size={16} /> Delete all files</button></>}>
          <p>This permanently removes the Windows disk, imported ISO, payload, configuration, and every snapshot.</p>
          <label className="field"><span>Type <strong>{instance.name}</strong> to confirm</span><input value={deleteConfirmation} onChange={(event) => setDeleteConfirmation(event.target.value)} autoFocus /></label>
        </Modal>
      )}
    </div>
  );
}

function Overview({ instance, onShowSnapshots }: { instance: InstanceSummary; onShowSnapshots: () => void }) {
  return (
    <div className="overview-layout">
      <section className="panel">
        <div className="panel-heading"><div><h2>Virtual hardware</h2><p>Configured resources and host storage use</p></div></div>
        <div className="metric-grid">
          <Metric icon={<Cpu />} label="Processors" value={`${instance.cpuCores} vCPU`} />
          <Metric icon={<MemoryStick />} label="Memory" value={`${instance.ramGb} GB`} />
          <Metric icon={<HardDrive />} label="Virtual capacity" value={`${instance.diskGb} GB`} />
          <Metric icon={<Archive />} label="Host disk used" value={formatBytes(instance.diskBytesUsed)} />
        </div>
      </section>
      <section className="panel">
        <div className="panel-heading"><div><h2>Imported media</h2><p>Self-contained, read-only inputs for the guest</p></div></div>
        <div className="media-list">
          <div><span className="media-icon"><FileArchive /></span><div><strong>{instance.isoFilename}</strong><small>Windows ISO · {formatBytes(instance.isoBytes)}</small></div><span className="tag">Instance copy</span></div>
          <div><span className="media-icon"><Box /></span><div><strong>{instance.payload.kind === "none" ? "No payload" : instance.payload.sourceName || "Imported payload"}</strong><small>{instance.payload.kind === "none" ? "Nothing mounted beyond the ISO" : `${instance.payload.fileCount} files · ${formatBytes(instance.payload.totalBytes)} · C:\\OEM\\Payload`}</small></div><span className="tag">No live link</span></div>
        </div>
      </section>
      <section className="panel">
        <div className="panel-heading"><div><h2>Access</h2><p>{networkLabel(instance.networkMode)}</p></div><ShieldCheck className={instance.networkMode === "local" ? "safe-icon" : "warning-icon"} /></div>
        <dl className="detail-list"><div><dt>Web console</dt><dd>{instance.consoleUrl}</dd></div><div><dt>RDP</dt><dd>{instance.rdpAddress}</dd></div><div><dt>Web authentication</dt><dd>{instance.webProtected ? "Enabled" : "Local-only, disabled"}</dd></div><div><dt>Windows account</dt><dd>{instance.username}</dd></div></dl>
      </section>
      <section className="panel snapshot-summary">
        <div><span className="media-icon"><Archive /></span><div><h2>{instance.snapshotCount} snapshot{instance.snapshotCount === 1 ? "" : "s"}</h2><p>Cold, named restore points stored with this instance.</p></div></div>
        <button className="button secondary" onClick={onShowSnapshots}>Manage snapshots</button>
      </section>
      <div className="notice info full-width"><CircleStop size={18} /><span><strong>Stopping is safe.</strong> It shuts down the container but leaves the Windows virtual disk, installation progress, and imported files in place.</span></div>
    </div>
  );
}

function SnapshotPanel(props: {
  instance: InstanceSummary;
  snapshots: SnapshotMetadata[];
  partials: AbandonedSnapshotPartial[];
  busy: boolean;
  name: string;
  note: string;
  restartAfter: boolean;
  setName: (value: string) => void;
  setNote: (value: string) => void;
  setRestartAfter: (value: boolean) => void;
  onCreate: () => void;
  editingId?: string;
  editName: string;
  editNote: string;
  setEditName: (value: string) => void;
  setEditNote: (value: string) => void;
  beginEdit: (snapshot: SnapshotMetadata) => void;
  cancelEdit: () => void;
  saveEdit: (snapshot: SnapshotMetadata) => void;
  onRestore: (snapshot: SnapshotMetadata) => void;
  onDelete: (snapshot: SnapshotMetadata) => void;
  onDeletePartial: (partial: AbandonedSnapshotPartial) => void;
}) {
  return (
    <div className="snapshots-layout">
      <section className="panel snapshot-create">
        <div className="panel-heading"><div><h2>Save a snapshot</h2><p>Windows is stopped for a consistent disk archive.</p></div><Archive /></div>
        <label className="field"><span>Snapshot name</span><input value={props.name} onChange={(event) => props.setName(event.target.value)} maxLength={80} placeholder="Before installing design tools" /></label>
        <label className="field"><span>Notes <small>optional</small></span><textarea value={props.note} onChange={(event) => props.setNote(event.target.value)} maxLength={500} rows={3} /></label>
        <label className="check-field"><input type="checkbox" checked={props.restartAfter} onChange={(event) => props.setRestartAfter(event.target.checked)} /><span>Restart after saving if currently running</span></label>
        <button className="button primary full" onClick={props.onCreate} disabled={props.busy || !props.name.trim()}><Save size={17} /> Save snapshot</button>
        <div className="notice subtle">Snapshot archives consume additional host storage. They contain the Windows disk, not duplicate ISO or payload copies.</div>
      </section>
      <section className="panel snapshot-list-panel">
        <div className="panel-heading"><div><h2>Restore points</h2><p>{props.snapshots.length} saved for this instance</p></div></div>
        {props.partials.length > 0 && <div className="partial-list"><div className="notice warning"><AlertTriangle size={17} /><span><strong>{props.partials.length} partial snapshot archive{props.partials.length === 1 ? "" : "s"}</strong><br />Active data is protected. Incomplete data is never restored automatically and can be removed explicitly.</span></div>{props.partials.map((partial) => <div className="partial-row" key={partial.id}><div><strong>{partial.active ? "Snapshot currently writing" : "Incomplete snapshot"}</strong><small>{formatDate(partial.modifiedAt)} · {formatBytes(partial.bytes)}</small></div><button className="button small danger-subtle" disabled={props.busy || partial.active} onClick={() => props.onDeletePartial(partial)}>{partial.active ? <><Save size={14} /> Active</> : <><Trash2 size={14} /> Clean up</>}</button></div>)}</div>}
        {props.snapshots.length === 0 ? <div className="empty-mini"><Archive /><strong>No snapshots yet</strong><span>Create one before a risky install or system change.</span></div> : (
          <div className="snapshot-list">
            {props.snapshots.map((snapshot) => (
              <article className="snapshot-row" key={snapshot.id}>
                <span className="snapshot-icon"><Archive /></span>
                {props.editingId === snapshot.id ? (
                  <div className="snapshot-edit"><input value={props.editName} onChange={(event) => props.setEditName(event.target.value)} autoFocus /><input value={props.editNote} onChange={(event) => props.setEditNote(event.target.value)} placeholder="Optional note" /><div><button className="text-button" onClick={() => props.saveEdit(snapshot)}>Save</button><button className="text-button muted" onClick={props.cancelEdit}>Cancel</button></div></div>
                ) : (
                  <div className="snapshot-info"><div><strong>{snapshot.name}</strong><button className="tiny-icon" onClick={() => props.beginEdit(snapshot)} title="Rename snapshot"><Pencil size={13} /></button></div><small>{formatDate(snapshot.createdAt)} · {formatBytes(snapshot.archiveBytes)} · {snapshot.archiveFormat === "tarZstd" ? "Zstandard" : "Legacy gzip"}</small>{snapshot.note && <p>{snapshot.note}</p>}</div>
                )}
                <div className="snapshot-actions"><button className="button small secondary" onClick={() => props.onRestore(snapshot)} disabled={props.busy}><RotateCcw size={14} /> Load</button><button className="icon-button danger-text" onClick={() => props.onDelete(snapshot)} disabled={props.busy}><Trash2 size={15} /></button></div>
              </article>
            ))}
          </div>
        )}
      </section>
    </div>
  );
}

function InstanceSettings({ instance, host, busy, run, onSaved, onDelete }: { instance: InstanceSummary; host?: HostInfo; busy: boolean; run: RunOperation; onSaved: () => Promise<void>; onDelete: () => void }) {
  const [name, setName] = useState(instance.name);
  const [description, setDescription] = useState(instance.description);
  const [diskGb, setDiskGb] = useState(instance.diskGb);
  const [ramGb, setRamGb] = useState(instance.ramGb);
  const [cpuCores, setCpuCores] = useState(instance.cpuCores);
  const [networkMode, setNetworkMode] = useState<NetworkMode>(instance.networkMode);
  const [bindAddress, setBindAddress] = useState(instance.networkMode === "lan" ? instance.bindAddress : host?.interfaces[0]?.address ?? "");
  const [webPort, setWebPort] = useState(instance.webPort);
  const [rdpPort, setRdpPort] = useState(instance.rdpPort);
  const [webPassword, setWebPassword] = useState("");

  useEffect(() => {
    setName(instance.name);
    setDescription(instance.description);
    setDiskGb(instance.diskGb);
    setRamGb(instance.ramGb);
    setCpuCores(instance.cpuCores);
    setNetworkMode(instance.networkMode);
    setBindAddress(instance.networkMode === "lan" ? instance.bindAddress : host?.interfaces[0]?.address ?? "");
    setWebPort(instance.webPort);
    setRdpPort(instance.rdpPort);
    setWebPassword("");
  }, [instance.id, instance.updatedAt]);

  async function save() {
    const request: UpdateInstanceRequest = { instanceId: instance.id, name, description, diskGb, ramGb, cpuCores, networkMode, bindAddress: networkMode === "lan" ? bindAddress : undefined, webPort, rdpPort, webPassword: webPassword || undefined };
    const value = await run(() => api.updateInstance(request), "Instance settings saved");
    if (value) { setWebPassword(""); await onSaved(); }
  }

  const canEdit = instance.runtimeState !== "running" && instance.runtimeState !== "paused";
  return (
    <div className="settings-layout">
      {!canEdit && <div className="notice warning full-width"><CircleStop size={18} /><span>Stop the instance before changing resources, ports, or network exposure.</span></div>}
      <section className="panel settings-panel">
        <div className="panel-heading"><div><h2>Identity and resources</h2><p>Disk capacity can only be expanded.</p></div></div>
        <div className="form-grid two"><label className="field"><span>Name</span><input value={name} onChange={(event) => setName(event.target.value)} disabled={!canEdit} /></label><label className="field"><span>Description</span><input value={description} onChange={(event) => setDescription(event.target.value)} disabled={!canEdit} /></label></div>
        <div className="form-grid three"><label className="field"><span>Disk (GB)</span><input type="number" min={instance.diskGb} max={2048} value={diskGb} onChange={(event) => setDiskGb(Number(event.target.value))} disabled={!canEdit} /></label><label className="field"><span>RAM (GB)</span><input type="number" min={2} max={128} value={ramGb} onChange={(event) => setRamGb(Number(event.target.value))} disabled={!canEdit} /></label><label className="field"><span>Processors</span><input type="number" min={1} max={128} value={cpuCores} onChange={(event) => setCpuCores(Number(event.target.value))} disabled={!canEdit} /></label></div>
        {diskGb > instance.diskGb && <div className="notice info"><HardDrive size={17} /><span>After expansion, extend the Windows partition in Disk Management to use the new unallocated space.</span></div>}
      </section>
      <section className="panel settings-panel">
        <div className="panel-heading"><div><h2>Host access</h2><p>Changing exposure also changes where Docker publishes ports.</p></div></div>
        <div className="segmented"><button className={networkMode === "local" ? "active" : ""} onClick={() => setNetworkMode("local")} disabled={!canEdit}>Local only</button><button className={networkMode === "lan" ? "active" : ""} onClick={() => setNetworkMode("lan")} disabled={!canEdit}>LAN address</button><button className={networkMode === "allInterfaces" ? "active" : ""} onClick={() => setNetworkMode("allInterfaces")} disabled={!canEdit}>All interfaces</button></div>
        {networkMode === "lan" && <label className="field"><span>LAN address</span><select value={bindAddress} onChange={(event) => setBindAddress(event.target.value)} disabled={!canEdit}>{host?.interfaces.map((item) => <option value={item.address} key={item.address}>{item.name} — {item.address}</option>)}</select></label>}
        <div className="form-grid two"><label className="field"><span>Web port</span><input type="number" min={1024} max={65535} value={webPort} onChange={(event) => setWebPort(Number(event.target.value))} disabled={!canEdit} /></label><label className="field"><span>RDP port</span><input type="number" min={1024} max={65535} value={rdpPort} onChange={(event) => setRdpPort(Number(event.target.value))} disabled={!canEdit} /></label></div>
        {networkMode !== "local" && <label className="field"><span>New web password <small>leave blank to keep current</small></span><input type="password" value={webPassword} onChange={(event) => setWebPassword(event.target.value)} disabled={!canEdit} /></label>}
        {networkMode !== "local" && <div className="notice warning">LAN web access is authenticated but not encrypted. Use a trusted LAN and do not expose it to the internet.</div>}
      </section>
      <div className="settings-footer"><button className="button danger-subtle" onClick={onDelete} disabled={!canEdit}><Trash2 size={16} /> Delete instance</button><button className="button primary" onClick={save} disabled={!canEdit || busy}><Save size={16} /> Save changes</button></div>
    </div>
  );
}

function Metric({ icon, label, value }: { icon: React.ReactNode; label: string; value: string }) { return <div className="metric"><span>{icon}</span><div><small>{label}</small><strong>{value}</strong></div></div>; }

function StatusPill({ state }: { state: InstanceSummary["runtimeState"] }) { return <span className={`status-pill ${state}`}><i />{state}</span>; }
