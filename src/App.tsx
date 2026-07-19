import { useCallback, useEffect, useMemo, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  Box,
  CircleAlert,
  CircleHelp,
  HardDrive,
  Library,
  MonitorPlay,
  Plus,
  Settings,
  Stethoscope,
  X,
} from "lucide-react";
import { api } from "./api";
import { CreateWizard } from "./components/CreateWizard";
import { DiagnosticsView } from "./components/DiagnosticsView";
import { InstanceView } from "./components/InstanceView";
import { Modal } from "./components/Modal";
import { SettingsView } from "./components/SettingsView";
import type {
  CreateInstanceRequest,
  HostInfo,
  InstanceSummary,
  OperationProgress,
} from "./types";
import { errorMessage, formatBytes } from "./utils";

type Page = "library" | "create" | "settings" | "diagnostics";
type Toast = { kind: "success" | "error" | "info"; message: string };

export default function App() {
  const [host, setHost] = useState<HostInfo>();
  const [instances, setInstances] = useState<InstanceSummary[]>([]);
  const [selectedId, setSelectedId] = useState<string>();
  const [page, setPage] = useState<Page>("library");
  const [busyKeys, setBusyKeys] = useState<Set<string>>(() => new Set());
  const [progressItems, setProgressItems] = useState<Record<string, OperationProgress>>({});
  const [toast, setToast] = useState<Toast>();
  const [fatalError, setFatalError] = useState<string>();

  const selected = useMemo(
    () => instances.find((instance) => instance.id === selectedId),
    [instances, selectedId],
  );

  const refresh = useCallback(async () => {
    const [nextHost, nextInstances] = await Promise.all([
      api.hostInfo(),
      api.listInstances(),
    ]);
    setHost(nextHost);
    setInstances(nextInstances);
    setSelectedId((current) =>
      current && nextInstances.some((item) => item.id === current)
        ? current
        : nextInstances[0]?.id,
    );
  }, []);

  useEffect(() => {
    refresh().catch((error) => setFatalError(errorMessage(error)));
    const unlistenPromise = listen<OperationProgress>("operation-progress", (event) => {
      setProgressItems((current) => ({
        ...current,
        [event.payload.operationId]: event.payload,
      }));
    });
    return () => { void unlistenPromise.then((unlisten) => unlisten()); };
  }, [refresh]);

  useEffect(() => {
    const timer = window.setInterval(() => {
      if (page === "library") refresh().catch(() => undefined);
    }, 8000);
    return () => window.clearInterval(timer);
  }, [page, refresh]);

  useEffect(() => {
    if (!toast) return;
    const timer = window.setTimeout(() => setToast(undefined), 5000);
    return () => window.clearTimeout(timer);
  }, [toast]);

  const runWithKey = useCallback(async <T,>(task: () => Promise<T>, success: string | undefined, key: string): Promise<T | undefined> => {
    setBusyKeys((current) => new Set(current).add(key));
    try {
      const value = await task();
      if (success) setToast({ kind: "success", message: success });
      return value;
    } catch (error) {
      const message = errorMessage(error);
      setToast({ kind: message.toLowerCase().includes("cancelled") ? "info" : "error", message });
      return undefined;
    } finally {
      setBusyKeys((current) => {
        const next = new Set(current);
        next.delete(key);
        return next;
      });
      setProgressItems((current) => Object.fromEntries(
        Object.entries(current).filter(([operationId]) => operationScope(operationId) !== key),
      ));
    }
  }, []);

  const runGlobal = useCallback(<T,>(task: () => Promise<T>, success?: string) =>
    runWithKey(task, success, "global"), [runWithKey]);

  async function createInstance(request: CreateInstanceRequest) {
    const instance = await runGlobal(() => api.createInstance(request), "Instance imported and ready to start");
    if (instance) {
      await refresh();
      setSelectedId(instance.id);
      setPage("library");
    }
  }

  async function switchPage(next: Page) {
    setPage(next);
    if (next === "library") await refresh().catch(() => undefined);
  }

  const runtimeReady = host?.dockerAccessible && host?.composeAvailable && host?.kvmAvailable;
  const globallyBusy = busyKeys.has("global");
  const anyBusy = busyKeys.size > 0;
  const selectedBusy = selected ? globallyBusy || busyKeys.has(`instance:${selected.id}`) : globallyBusy;
  const selectedRun = useCallback(<T,>(task: () => Promise<T>, success?: string) =>
    runWithKey(task, success, `instance:${selectedId}`), [runWithKey, selectedId]);

  async function cancel(operationId: string) {
    try {
      await api.cancelOperation(operationId);
      setToast({ kind: "info", message: "Cancellation requested. Finishing the current safe chunk…" });
    } catch (error) {
      setToast({ kind: "error", message: errorMessage(error) });
    }
  }

  return (
    <div className="app-shell">
      <aside className="sidebar">
        <div className="brand"><span><MonitorPlay /></span><div><strong>WinDocker</strong><small>Studio</small></div></div>
        <button className="button primary new-instance" onClick={() => setPage("create")}><Plus size={17} /> New instance</button>
        <div className="sidebar-label"><span>Instances</span><span>{instances.length}</span></div>
        <div className="instance-nav">
          {instances.length === 0 ? <div className="sidebar-empty"><Box /><span>No instances yet</span></div> : instances.map((instance) => (
            <button key={instance.id} className={page === "library" && selectedId === instance.id ? "active" : ""} onClick={() => { setSelectedId(instance.id); setPage("library"); }}>
              <span className={`nav-vm-icon ${instance.runtimeState}`}><MonitorPlay /></span>
              <span><strong>{instance.name}</strong><small><i className={instance.runtimeState} />{busyKeys.has(`instance:${instance.id}`) ? "working" : instance.runtimeState} · {instance.ramGb} GB</small></span>
            </button>
          ))}
        </div>
        <nav className="sidebar-footer">
          <button className={page === "settings" ? "active" : ""} onClick={() => switchPage("settings")}><Settings size={17} /> Settings</button>
          <button className={page === "diagnostics" ? "active" : ""} onClick={() => switchPage("diagnostics")}><Stethoscope size={17} /> Diagnostics</button>
        </nav>
        <div className={`runtime-chip ${runtimeReady ? "ready" : "attention"}`}><i /> <span><strong>{runtimeReady ? "Runtime ready" : "Setup needed"}</strong><small>{formatBytes(host?.storageFreeBytes ?? 0)} free</small></span></div>
      </aside>

      <main className="main-content">
        {page === "create" ? (
          <CreateWizard host={host} busy={globallyBusy} onCancel={() => setPage("library")} onCreate={createInstance} />
        ) : page === "settings" ? (
          <SettingsView host={host} busy={anyBusy} run={runGlobal} onHostChanged={(nextHost) => { setHost(nextHost); void refresh(); }} />
        ) : page === "diagnostics" ? (
          <DiagnosticsView instances={instances} selectedId={selectedId} busy={globallyBusy} run={runGlobal} />
        ) : selected ? (
          <InstanceView instance={selected} host={host} busy={selectedBusy} run={selectedRun} onRefresh={refresh} onDeleted={() => { setSelectedId(undefined); void refresh(); }} />
        ) : (
          <EmptyLibrary host={host} onCreate={() => setPage("create")} onSettings={() => setPage("settings")} />
        )}
      </main>

      {toast && <div className={`toast ${toast.kind}`} role="status">{toast.kind === "error" ? <CircleAlert size={18} /> : <Library size={18} />}<span>{toast.message}</span><button onClick={() => setToast(undefined)}><X size={16} /></button></div>}
      {Object.keys(progressItems).length > 0 && <OperationStack progressItems={Object.values(progressItems)} onCancel={cancel} />}
      {fatalError && <Modal title="WinDocker Studio could not start" actions={<button className="button primary" onClick={() => { setFatalError(undefined); void refresh(); }}>Try again</button>}><p>{fatalError}</p><p>Verify that the instances directory is writable, then try again.</p></Modal>}
    </div>
  );
}

function EmptyLibrary({ host, onCreate, onSettings }: { host?: HostInfo; onCreate: () => void; onSettings: () => void }) {
  const ready = host?.dockerAccessible && host?.composeAvailable && host?.kvmAvailable;
  return (
    <div className="empty-page">
      <div className="empty-orbit"><span><MonitorPlay /></span></div>
      <span className="eyebrow">Self-contained Windows workspaces</span>
      <h1>Create your first instance</h1>
      <p>Bring a Windows ISO and, optionally, one installer file or a folder of files. WinDocker Studio keeps each VM, its media, and its snapshots together.</p>
      <div className="empty-actions"><button className="button primary large" onClick={onCreate}><Plus size={18} /> New Windows instance</button><button className="button secondary large" onClick={onSettings}><Settings size={18} /> Check setup</button></div>
      <div className={`preflight-card ${ready ? "ready" : "attention"}`}><span>{ready ? <HardDrive /> : <CircleHelp />}</span><div><strong>{ready ? "This host is ready" : "Host setup needs attention"}</strong><small>{ready ? `${host?.cpuThreads} processors · ${formatBytes(host?.memoryBytes ?? 0)} RAM · KVM enabled` : "Open Settings to check Docker, Compose, and KVM."}</small></div></div>
    </div>
  );
}

function OperationStack({ progressItems, onCancel }: { progressItems: OperationProgress[]; onCancel: (operationId: string) => void }) {
  return <div className="operation-stack" aria-live="polite">{progressItems.map((progress) => {
    const percent = progress.total > 0 ? Math.min(progress.phase === "committing" ? 100 : 99, Math.round((progress.current / progress.total) * 100)) : undefined;
    const details = [
      percent !== undefined ? `${percent}%` : undefined,
      progress.total > 0 ? `${formatBytes(progress.current)} of ${formatBytes(progress.total)}` : undefined,
      progress.outputBytes > 0 ? `${formatBytes(progress.outputBytes)} archive` : undefined,
      progress.bytesPerSecond > 0 ? `${formatBytes(progress.bytesPerSecond)}/s` : undefined,
      progress.etaSeconds !== undefined && progress.etaSeconds > 0 ? `about ${formatEta(progress.etaSeconds)} left` : undefined,
    ].filter(Boolean).join(" · ");
    return <section className="operation-card" key={progress.operationId}><div className="operation-card-heading"><span className="operation-mini-icon"><HardDrive /></span><div><strong>{progress.message}</strong><small>{progress.phase}</small></div>{progress.cancellable && <button className="button small danger-subtle" onClick={() => onCancel(progress.operationId)}>Cancel</button>}</div><div className={`progress-track ${percent === undefined ? "indeterminate" : ""}`}><i style={percent !== undefined ? { width: `${percent}%` } : undefined} /></div>{details && <p>{details}</p>}</section>;
  })}</div>;
}

function operationScope(operationId: string) {
  const [kind, instanceId] = operationId.split(":");
  return ["snapshot", "restore", "lifecycle", "delete"].includes(kind) && instanceId
    ? `instance:${instanceId}`
    : "global";
}

function formatEta(seconds: number) {
  if (seconds < 60) return `${seconds}s`;
  if (seconds < 3600) return `${Math.ceil(seconds / 60)}m`;
  return `${Math.floor(seconds / 3600)}h ${Math.ceil((seconds % 3600) / 60)}m`;
}
