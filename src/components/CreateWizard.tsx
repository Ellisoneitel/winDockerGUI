import { useMemo, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import {
  Box,
  Check,
  ChevronLeft,
  ChevronRight,
  Cpu,
  FileArchive,
  FolderInput,
  Globe2,
  HardDrive,
  KeyRound,
  MemoryStick,
  PackageOpen,
  ShieldCheck,
} from "lucide-react";
import type {
  CreateInstanceRequest,
  HostInfo,
  NetworkMode,
  PayloadKind,
  TransferMode,
} from "../types";
import { formatBytes, recommendedCpu, recommendedRam } from "../utils";

interface Props {
  host?: HostInfo;
  busy: boolean;
  onCancel: () => void;
  onCreate: (request: CreateInstanceRequest) => Promise<void>;
}

const steps = ["Media", "Resources", "Access", "Review"];

export function CreateWizard({ host, busy, onCancel, onCreate }: Props) {
  const [step, setStep] = useState(0);
  const [error, setError] = useState("");
  const [name, setName] = useState("Windows 11");
  const [description, setDescription] = useState("");
  const [isoPath, setIsoPath] = useState("");
  const [isoTransfer, setIsoTransfer] = useState<TransferMode>("copy");
  const [payloadKind, setPayloadKind] = useState<PayloadKind>("none");
  const [payloadPath, setPayloadPath] = useState("");
  const [payloadTransfer, setPayloadTransfer] = useState<TransferMode>("copy");
  const [diskGb, setDiskGb] = useState(64);
  const [ramGb, setRamGb] = useState(() => recommendedRam(host));
  const [cpuCores, setCpuCores] = useState(() => recommendedCpu(host));
  const [username, setUsername] = useState("Docker");
  const [windowsPassword, setWindowsPassword] = useState("");
  const [networkMode, setNetworkMode] = useState<NetworkMode>("local");
  const [bindAddress, setBindAddress] = useState(host?.interfaces[0]?.address ?? "");
  const [automaticPorts, setAutomaticPorts] = useState(true);
  const [webPort, setWebPort] = useState(8006);
  const [rdpPort, setRdpPort] = useState(3389);
  const [webPassword, setWebPassword] = useState("");

  const maxRam = useMemo(() => {
    const physical = Math.floor((host?.memoryBytes ?? 16 * 1024 ** 3) / 1024 ** 3);
    return Math.max(4, Math.min(128, physical - 2));
  }, [host]);
  const maxCpu = Math.max(1, host?.cpuThreads ?? 8);

  async function pickIso() {
    const selected = await open({
      multiple: false,
      directory: false,
      title: "Choose a Windows ISO",
      filters: [{ name: "Windows disk image", extensions: ["iso"] }],
    });
    if (typeof selected === "string") setIsoPath(selected);
  }

  async function pickPayload(kind: Exclude<PayloadKind, "none">) {
    const selected = await open({
      multiple: false,
      directory: kind === "folder",
      title: kind === "folder" ? "Choose a payload folder" : "Choose a payload file",
    });
    if (typeof selected === "string") {
      setPayloadKind(kind);
      setPayloadPath(selected);
    }
  }

  function validate(currentStep: number) {
    if (currentStep === 0) {
      if (!name.trim()) return "Give this instance a name.";
      if (!isoPath) return "Choose a Windows ISO to copy into the instance.";
      if (payloadKind !== "none" && !payloadPath) return "Choose the payload source.";
    }
    if (currentStep === 1) {
      if (diskGb < 64 || diskGb > 2048) return "Disk size must be 64–2048 GB.";
      if (ramGb < 2 || ramGb > 128) return "RAM must be 2–128 GB.";
      if (cpuCores < 1 || cpuCores > 128) return "Choose at least one processor.";
    }
    if (currentStep === 2) {
      if (!username.trim()) return "A Windows username is required.";
      if (!windowsPassword) return "Set a Windows account password.";
      if (networkMode === "lan" && !bindAddress) return "Choose the host LAN address.";
      if (networkMode !== "local" && webPassword.length < 8) {
        return "LAN access requires a web console password of at least 8 characters.";
      }
      if (!automaticPorts && webPort === rdpPort) return "Web and RDP ports must differ.";
    }
    return "";
  }

  function next() {
    const issue = validate(step);
    if (issue) {
      setError(issue);
      return;
    }
    setError("");
    setStep((value) => Math.min(3, value + 1));
  }

  async function submit() {
    for (let current = 0; current < 3; current += 1) {
      const issue = validate(current);
      if (issue) {
        setStep(current);
        setError(issue);
        return;
      }
    }
    setError("");
    await onCreate({
      name: name.trim(),
      description: description.trim(),
      isoPath,
      isoTransfer,
      payloadKind,
      payloadPath: payloadKind === "none" ? undefined : payloadPath,
      payloadTransfer,
      diskGb,
      ramGb,
      cpuCores,
      username: username.trim(),
      windowsPassword,
      networkMode,
      bindAddress: networkMode === "lan" ? bindAddress : undefined,
      webPort: automaticPorts ? undefined : webPort,
      rdpPort: automaticPorts ? undefined : rdpPort,
      webPassword: networkMode === "local" && !webPassword ? undefined : webPassword,
    });
  }

  return (
    <div className="wizard-page">
      <header className="page-heading wizard-heading">
        <div>
          <span className="eyebrow">New managed instance</span>
          <h1>Create a Windows workspace</h1>
          <p>The ISO and optional payload are imported once into a self-contained instance.</p>
        </div>
        <button className="button ghost" onClick={onCancel} disabled={busy}>Cancel</button>
      </header>

      <nav className="stepper" aria-label="Creation steps">
        {steps.map((label, index) => (
          <button
            key={label}
            className={index === step ? "active" : index < step ? "complete" : ""}
            onClick={() => index < step && setStep(index)}
          >
            <span>{index < step ? <Check size={14} /> : index + 1}</span>
            {label}
          </button>
        ))}
      </nav>

      <section className="wizard-card">
        {step === 0 && (
          <div className="form-section">
            <div className="section-title">
              <FileArchive />
              <div><h2>Installation media</h2><p>Everything selected here is copied or moved under this instance.</p></div>
            </div>
            <div className="form-grid two">
              <label className="field">
                <span>Instance name</span>
                <input value={name} onChange={(event) => setName(event.target.value)} maxLength={80} />
              </label>
              <label className="field">
                <span>Description <small>optional</small></span>
                <input value={description} onChange={(event) => setDescription(event.target.value)} maxLength={500} placeholder="What this VM is for" />
              </label>
            </div>

            <div className="picker-block">
              <div className="picker-icon"><HardDrive /></div>
              <div className="picker-body">
                <strong>Windows ISO <em>required</em></strong>
                <span className={isoPath ? "selected-path" : "muted"}>{isoPath || "No ISO selected"}</span>
              </div>
              <button className="button secondary" onClick={pickIso}>Choose ISO</button>
              <TransferChoice value={isoTransfer} onChange={setIsoTransfer} />
            </div>

            <div className="payload-choice">
              <strong>One-time payload import <span className="muted">optional</span></strong>
              <p>Choose one file or copy the contents of one folder. Nothing remains linked to the source.</p>
              <div className="choice-cards three">
                <ChoiceCard active={payloadKind === "none"} onClick={() => { setPayloadKind("none"); setPayloadPath(""); }} icon={<Box />} title="No payload" detail="Install later another way" />
                <ChoiceCard active={payloadKind === "file"} onClick={() => pickPayload("file")} icon={<PackageOpen />} title="Single file" detail="For example, a .msix" />
                <ChoiceCard active={payloadKind === "folder"} onClick={() => pickPayload("folder")} icon={<FolderInput />} title="Folder contents" detail="Copy every contained file" />
              </div>
              {payloadKind !== "none" && (
                <div className="payload-selection">
                  <span>{payloadPath || "Select the source again"}</span>
                  <TransferChoice value={payloadTransfer} onChange={setPayloadTransfer} />
                </div>
              )}
              <div className="notice info">
                <ShieldCheck size={18} />
                <span>The imported files appear at <code>C:\OEM\Payload</code>. You install them manually in Windows; no scripts are generated or run.</span>
              </div>
              {(isoTransfer === "move" || (payloadKind !== "none" && payloadTransfer === "move")) && (
                <div className="notice warning">Move removes the original only after the imported copy has been verified and committed.</div>
              )}
            </div>
          </div>
        )}

        {step === 1 && (
          <div className="form-section">
            <div className="section-title">
              <Cpu />
              <div><h2>Virtual hardware</h2><p>These values can be expanded later while the VM is stopped.</p></div>
            </div>
            <ResourceSlider icon={<HardDrive />} label="Virtual disk" value={diskGb} setValue={setDiskGb} min={64} max={512} suffix="GB" note="Sparse allocation: the file grows as Windows uses it. Disks cannot be shrunk." inputMax={2048} />
            <ResourceSlider icon={<MemoryStick />} label="Memory" value={ramGb} setValue={setRamGb} min={2} max={maxRam} suffix="GB" note={`Host has ${formatBytes(host?.memoryBytes ?? 0)} total memory.`} inputMax={128} />
            <ResourceSlider icon={<Cpu />} label="Processors" value={cpuCores} setValue={setCpuCores} min={1} max={maxCpu} suffix="vCPU" note={`Host exposes ${host?.cpuThreads ?? "unknown"} logical processors.`} inputMax={128} />
          </div>
        )}

        {step === 2 && (
          <div className="form-section">
            <div className="section-title">
              <Globe2 />
              <div><h2>Windows and network access</h2><p>Local access is safest. LAN access is opt-in and password protected.</p></div>
            </div>
            <div className="form-grid two">
              <label className="field"><span>Windows username</span><input value={username} onChange={(event) => setUsername(event.target.value)} maxLength={20} /></label>
              <label className="field"><span>Windows password</span><input type="password" value={windowsPassword} onChange={(event) => setWindowsPassword(event.target.value)} autoComplete="new-password" /></label>
            </div>

            <strong className="field-label">Who can reach this VM?</strong>
            <div className="choice-cards three network-cards">
              <ChoiceCard active={networkMode === "local"} onClick={() => setNetworkMode("local")} icon={<ShieldCheck />} title="This computer" detail="Bind to 127.0.0.1" />
              <ChoiceCard active={networkMode === "lan"} onClick={() => setNetworkMode("lan")} icon={<Globe2 />} title="Local network" detail="Bind to one LAN address" />
              <ChoiceCard active={networkMode === "allInterfaces"} onClick={() => setNetworkMode("allInterfaces")} icon={<Globe2 />} title="All interfaces" detail="Advanced: bind 0.0.0.0" />
            </div>

            {networkMode === "lan" && (
              <label className="field compact-field">
                <span>Host LAN address</span>
                <select value={bindAddress} onChange={(event) => setBindAddress(event.target.value)}>
                  <option value="">Choose an interface</option>
                  {host?.interfaces.map((item) => <option key={`${item.name}-${item.address}`} value={item.address}>{item.name} — {item.address}</option>)}
                </select>
              </label>
            )}
            {networkMode !== "local" && (
              <div className="notice warning">
                <ShieldCheck size={18} />
                <span>This uses HTTP Basic authentication, not TLS. Keep it on a trusted LAN; never forward the web port to the public internet.</span>
              </div>
            )}

            <div className="form-grid two access-grid">
              <div>
                <label className="check-field"><input type="checkbox" checked={automaticPorts} onChange={(event) => setAutomaticPorts(event.target.checked)} /><span>Choose available ports automatically</span></label>
                {!automaticPorts && (
                  <div className="inline-fields">
                    <label className="field"><span>Web port</span><input type="number" min={1024} max={65535} value={webPort} onChange={(event) => setWebPort(Number(event.target.value))} /></label>
                    <label className="field"><span>RDP port</span><input type="number" min={1024} max={65535} value={rdpPort} onChange={(event) => setRdpPort(Number(event.target.value))} /></label>
                  </div>
                )}
              </div>
              <label className="field">
                <span>Web console password {networkMode === "local" && <small>optional locally</small>}</span>
                <div className="input-with-icon"><KeyRound size={16} /><input type="password" value={webPassword} onChange={(event) => setWebPassword(event.target.value)} autoComplete="new-password" placeholder={networkMode === "local" ? "Leave blank for local-only access" : "At least 8 characters"} /></div>
              </label>
            </div>
          </div>
        )}

        {step === 3 && (
          <div className="form-section review-section">
            <div className="section-title">
              <Check />
              <div><h2>Ready to import</h2><p>Review what will be created. The VM will remain stopped until you start it.</p></div>
            </div>
            <div className="review-grid">
              <ReviewItem label="Instance" value={name} detail={description || `Windows account: ${username}`} />
              <ReviewItem label="Windows ISO" value={basename(isoPath)} detail={`${isoTransfer === "copy" ? "Copy" : "Move"} into managed media`} />
              <ReviewItem label="Payload" value={payloadKind === "none" ? "None" : basename(payloadPath)} detail={payloadKind === "folder" ? "Folder contents → C:\\OEM\\Payload" : payloadKind === "file" ? "File → C:\\OEM\\Payload" : "No imported payload"} />
              <ReviewItem label="Resources" value={`${diskGb} GB disk · ${ramGb} GB RAM · ${cpuCores} vCPU`} detail="Disk uses sparse allocation" />
              <ReviewItem label="Network" value={networkMode === "local" ? "This computer only" : networkMode === "lan" ? `LAN · ${bindAddress}` : "All host interfaces"} detail={automaticPorts ? "Available ports chosen automatically" : `Web ${webPort} · RDP ${rdpPort}`} />
              <ReviewItem label="Installation" value="Manual" detail="No payload installer or guest automation" />
            </div>
            <div className="notice info"><HardDrive size={18} /><span>First startup launches the normal Windows installer. Installation can take time, and stopping later preserves all progress in the instance directory.</span></div>
          </div>
        )}

        {error && <div className="form-error" role="alert">{error}</div>}
        <footer className="wizard-actions">
          <button className="button ghost" onClick={() => step === 0 ? onCancel() : setStep((value) => value - 1)} disabled={busy}>
            <ChevronLeft size={17} /> {step === 0 ? "Cancel" : "Back"}
          </button>
          {step < 3 ? (
            <button className="button primary" onClick={next}>Continue <ChevronRight size={17} /></button>
          ) : (
            <button className="button primary" onClick={submit} disabled={busy}>{busy ? "Importing…" : "Create instance"} <Check size={17} /></button>
          )}
        </footer>
      </section>
    </div>
  );
}

function TransferChoice({ value, onChange }: { value: TransferMode; onChange: (value: TransferMode) => void }) {
  return (
    <div className="segmented compact" aria-label="Transfer mode">
      <button className={value === "copy" ? "active" : ""} onClick={() => onChange("copy")}>Copy</button>
      <button className={value === "move" ? "active" : ""} onClick={() => onChange("move")}>Move</button>
    </div>
  );
}

function ChoiceCard({ active, onClick, icon, title, detail }: { active: boolean; onClick: () => void; icon: React.ReactNode; title: string; detail: string }) {
  return <button type="button" className={`choice-card ${active ? "active" : ""}`} onClick={onClick}><span>{icon}</span><strong>{title}</strong><small>{detail}</small>{active && <Check className="choice-check" size={16} />}</button>;
}

function ResourceSlider({ icon, label, value, setValue, min, max, suffix, note, inputMax }: { icon: React.ReactNode; label: string; value: number; setValue: (value: number) => void; min: number; max: number; suffix: string; note: string; inputMax: number }) {
  return (
    <div className="resource-row">
      <span className="resource-icon">{icon}</span>
      <div className="resource-control">
        <div><strong>{label}</strong><small>{note}</small></div>
        <input type="range" min={min} max={max} step={1} value={Math.min(value, max)} onChange={(event) => setValue(Number(event.target.value))} />
      </div>
      <label className="number-unit"><input type="number" min={min} max={inputMax} value={value} onChange={(event) => setValue(Number(event.target.value))} /><span>{suffix}</span></label>
    </div>
  );
}

function ReviewItem({ label, value, detail }: { label: string; value: string; detail: string }) {
  return <div className="review-item"><span>{label}</span><strong>{value}</strong><small>{detail}</small></div>;
}

function basename(path: string) {
  const parts = path.split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] ?? path;
}
