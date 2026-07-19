import { useEffect, useState } from "react";
import { open, message } from "@tauri-apps/plugin-dialog";
import {
  Box,
  CheckCircle2,
  Download,
  FolderCog,
  HardDrive,
  Network,
  RefreshCw,
  ShieldAlert,
  XCircle,
} from "lucide-react";
import { api } from "../api";
import type { HostInfo } from "../types";
import { formatBytes } from "../utils";

type RunOperation = <T>(task: () => Promise<T>, success?: string) => Promise<T | undefined>;

export function SettingsView({ host, busy, run, onHostChanged }: { host?: HostInfo; busy: boolean; run: RunOperation; onHostChanged: (host: HostInfo) => void }) {
  const [root, setRoot] = useState(host?.instancesRoot ?? "");

  useEffect(() => {
    if (host?.instancesRoot) setRoot(host.instancesRoot);
  }, [host?.instancesRoot]);

  async function chooseRoot() {
    const selected = await open({ directory: true, multiple: false, title: "Choose the managed instances directory" });
    if (typeof selected === "string") setRoot(selected);
  }

  async function saveRoot() {
    const updated = await run(() => api.setInstancesRoot(root), "Instances directory changed");
    if (updated) onHostChanged(updated);
  }

  async function pullImage() {
    const result = await run(() => api.pullImage(), "Dockur Windows runtime is ready");
    if (result) await message(result, { title: "Docker image pull", kind: "info" });
  }

  return (
    <div className="standard-page">
      <header className="page-heading"><div><span className="eyebrow">Application settings</span><h1>Storage and runtime</h1><p>Control where self-contained instances live and verify the local virtualization stack.</p></div></header>

      <section className="panel settings-section">
        <div className="panel-heading"><div><h2>Instances directory</h2><p>Every ISO, payload copy, Windows disk, snapshot, and configuration is stored below this directory.</p></div><FolderCog /></div>
        <div className="path-editor"><input value={root} onChange={(event) => setRoot(event.target.value)} /><button className="button secondary" onClick={chooseRoot}>Browse…</button><button className="button primary" onClick={saveRoot} disabled={busy || root === host?.instancesRoot}>Use directory</button></div>
        <div className="notice info"><HardDrive size={18} /><span>Switching directories changes the active library; it does not move existing instances. Select the old directory again to return to them.</span></div>
      </section>

      <section className="panel settings-section">
        <div className="panel-heading"><div><h2>Runtime readiness</h2><p>WinDocker Studio uses your local Docker Engine, Compose v2, and KVM.</p></div><Box /></div>
        <div className="readiness-grid">
          <Readiness label="Docker CLI" ok={Boolean(host?.dockerInstalled)} detail={host?.dockerVersion ? `Version ${host.dockerVersion}` : "Not found on PATH"} />
          <Readiness label="Docker Engine" ok={Boolean(host?.dockerAccessible)} detail={host?.dockerDetail ?? "Run the host check to diagnose Docker access"} />
          <Readiness label="Compose v2" ok={Boolean(host?.composeAvailable)} detail={host?.composeVersion ? `Version ${host.composeVersion}` : "docker compose is unavailable"} />
          <Readiness label="KVM acceleration" ok={Boolean(host?.kvmAvailable)} detail={host?.kvmAvailable ? "/dev/kvm is accessible" : "Virtualization device is unavailable"} />
        </div>
        <div className="host-facts"><span>{host?.cpuThreads ?? 0} logical processors</span><span>{formatBytes(host?.memoryBytes ?? 0)} memory</span><span>{formatBytes(host?.storageFreeBytes ?? 0)} free in library filesystem</span></div>
        <button className="button secondary" onClick={pullImage} disabled={busy || !host?.dockerAccessible}><Download size={16} /> Pull pinned Windows runtime image</button>
      </section>

      <section className="panel settings-section">
        <div className="panel-heading"><div><h2>Network safety model</h2><p>Exposure is configured separately for every instance.</p></div><Network /></div>
        <div className="safety-columns"><div><strong>Local-only by default</strong><p>The web console and RDP bind to <code>127.0.0.1</code>, so other computers cannot connect.</p></div><div><strong>LAN is explicit</strong><p>Choose a specific host LAN address. Web authentication is mandatory; RDP uses the Windows account.</p></div><div><strong>No public exposure</strong><p>The web console uses HTTP, not TLS. Do not port-forward it or bind it on an untrusted network.</p></div></div>
        <div className="notice warning"><ShieldAlert size={18} /><span>“All interfaces” binds Docker ports to <code>0.0.0.0</code>. It is an advanced option and still forces web authentication.</span></div>
      </section>
    </div>
  );
}

function Readiness({ label, ok, detail }: { label: string; ok: boolean; detail: string }) {
  return <div className={`readiness-item ${ok ? "ok" : "bad"}`}>{ok ? <CheckCircle2 /> : <XCircle />}<div><strong>{label}</strong><span>{detail}</span></div></div>;
}
