import { useEffect, useState } from "react";
import { Clipboard, RefreshCw, Stethoscope } from "lucide-react";
import { api } from "../api";
import type { DiagnosticReport, InstanceSummary } from "../types";
import { formatDate } from "../utils";

type RunOperation = <T>(task: () => Promise<T>, success?: string) => Promise<T | undefined>;

export function DiagnosticsView({ instances, selectedId, busy, run }: { instances: InstanceSummary[]; selectedId?: string; busy: boolean; run: RunOperation }) {
  const [instanceId, setInstanceId] = useState(selectedId ?? "");
  const [report, setReport] = useState<DiagnosticReport>();

  async function refresh() {
    const value = await run(() => api.diagnostics(instanceId || undefined));
    if (value) setReport(value);
  }

  useEffect(() => { void refresh(); }, []);

  async function copyReport() {
    if (!report) return;
    await navigator.clipboard.writeText(JSON.stringify(report, null, 2));
  }

  return (
    <div className="standard-page diagnostics-page">
      <header className="page-heading"><div><span className="eyebrow">Troubleshooting</span><h1>Diagnostics</h1><p>Check host prerequisites, validate generated Compose configuration, and inspect recent container logs.</p></div><div className="heading-actions"><select value={instanceId} onChange={(event) => setInstanceId(event.target.value)}><option value="">Host only</option>{instances.map((instance) => <option key={instance.id} value={instance.id}>{instance.name}</option>)}</select><button className="button primary" onClick={refresh} disabled={busy}><RefreshCw size={16} /> Run checks</button></div></header>
      {!report ? <div className="empty-state compact-empty"><Stethoscope /><h2>No report yet</h2><p>Run checks to inspect the current environment.</p></div> : <>
        <section className="panel diagnostic-summary"><div className="panel-heading"><div><h2>Report summary</h2><p>Generated {formatDate(report.generatedAt)}</p></div><button className="button secondary" onClick={copyReport}><Clipboard size={15} /> Copy JSON</button></div><div className="diagnostic-checks"><Check label="Docker engine" value={report.host.dockerAccessible} /><Check label="Compose v2" value={report.host.composeAvailable} /><Check label="KVM" value={report.host.kvmAvailable} />{report.composeConfigValid !== undefined && <Check label="Compose config" value={report.composeConfigValid} />}</div><div className={`notice ${report.host.dockerAccessible ? "info" : "warning"}`}>{report.host.dockerDetail}</div>{report.notes.filter((note) => note !== report.host.dockerDetail).map((note) => <div className="notice warning" key={note}>{note}</div>)}</section>
        {report.composeOutput && <section className="panel log-panel"><div className="panel-heading"><div><h2>Compose validation</h2></div></div><pre>{report.composeOutput}</pre></section>}
        {report.operationLog && <section className="panel log-panel"><div className="panel-heading"><div><h2>Operation history</h2><p>Recent lifecycle, settings, and snapshot events.</p></div></div><pre>{report.operationLog}</pre></section>}
        {report.containerLogs && <section className="panel log-panel"><div className="panel-heading"><div><h2>Recent container logs</h2><p>Last 300 lines. Review before sharing a report.</p></div></div><pre>{report.containerLogs}</pre></section>}
      </>}
    </div>
  );
}

function Check({ label, value }: { label: string; value: boolean }) { return <div className={value ? "pass" : "fail"}><i />{label}<strong>{value ? "Ready" : "Needs attention"}</strong></div>; }
