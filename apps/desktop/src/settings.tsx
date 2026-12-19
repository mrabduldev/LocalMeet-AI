import { Providers } from "./providers";
import { invoke } from "@tauri-apps/api/core";
import { Brain, CircleAlert, FileAudio, Languages, Loader2, Palette, Search, Users } from "lucide-react";
import { AppearancePicker } from "./appearance";
import { useEffect, useState } from "react";
import { Backup } from "./backup";

type ModelEntry = { key: string; name: string; bytes: number; installed: boolean; downloadable: boolean; path: string };
type Gate = { name: string; status: string; evidence: string };

const ROLE: Record<string, { icon: React.ReactNode; color: string; purpose: string }> = {
  LOCALMEET_ASR_MODEL: { icon: <FileAudio size={15} />, color: "#0a84ff", purpose: "Turns English speech into an accurate transcript." },
  LOCALMEET_GENERATION_MODEL: { icon: <Brain size={15} />, color: "#af52de", purpose: "Writes the meeting overview, decisions, action items and answers." },
  LOCALMEET_ASR_MULTILINGUAL_MODEL: { icon: <Languages size={15} />, color: "#ff9500", purpose: "Transcribes Urdu meetings, or writes Urdu speech in English." },
  LOCALMEET_EMBEDDING_MODEL: { icon: <Search size={15} />, color: "#34c759", purpose: "Lets you search and ask questions by meaning." },
  LOCALMEET_ASR_URDU_MODEL: { icon: <Languages size={15} />, color: "#00a884", purpose: "Dedicated Urdu transcription; used for Urdu when installed. Gated, non-commercial licence (CC BY-NC 4.0)." },
  LOCALMEET_SPEAKER_MODEL: { icon: <Users size={15} />, color: "#ff2d55", purpose: "Suggests who is speaking in a transcript." },
};

function size(bytes: number) {
  return bytes >= 1e9 ? `${(bytes / 1e9).toFixed(1)} GB` : `${Math.round(bytes / 1e6)} MB`;
}

function gateSummary(status: string) {
  const boundary = status.indexOf(". ");
  return boundary < 0
    ? { label: status, detail: "" }
    : { label: status.slice(0, boundary), detail: status.slice(boundary + 2) };
}

function AudioSettings() {
  const [busy, setBusy] = useState(false);
  const [confirm, setConfirm] = useState(false);
  const [result, setResult] = useState("");
  async function reset() {
    setConfirm(false);
    setBusy(true);
    setResult("");
    try {
      await invoke("reset_audio");
      setResult("macOS audio restarted. Check the microphone meter before your next meeting.");
    } catch (error) {
      setResult(String(error));
    } finally {
      setBusy(false);
    }
  }
  return <section className="grouped" aria-label="Audio troubleshooting">
    <div className="grouped-row">
      <div className="label">
        <strong>Reset Mac audio</strong>
        <span>Use this if the microphone stays silent. Audio in every app will briefly stop, including calls. macOS will ask for administrator approval.</span>
        {result && <span role="status">{result}</span>}
      </div>
      {confirm ? <>
        <button className="btn" onClick={() => setConfirm(false)}>Cancel</button>
        <button className="btn danger" onClick={() => void reset()}>Restart audio now</button>
      </> : <button className="btn accent" disabled={busy} onClick={() => setConfirm(true)}>{busy ? "Restarting…" : "Reset audio…"}</button>}
    </div>
  </section>;
}

export function Settings({ changed }: { changed: () => void }) {
  const [section, setSection] = useState<"models" | "audio" | "appearance" | "providers" | "backup" | "about">("models");
  const [models, setModels] = useState<ModelEntry[]>([]);
  const [busy, setBusy] = useState<string>();
  const [error, setError] = useState("");
  const [gates, setGates] = useState<Gate[]>([]);

  useEffect(() => {
    invoke<ModelEntry[]>("model_catalog").then(setModels).catch(failure => setError(String(failure)));
    invoke<Gate[]>("open_gates").then(setGates).catch(() => {});
  }, []);

  async function manage(entry: ModelEntry, install: boolean) {
    setBusy(entry.key);
    setError("");
    try {
      const next = await invoke<ModelEntry>("manage_model", { key: entry.key, install });
      setModels(list => list.map(item => item.key === next.key ? next : item));
      changed();
    } catch (failure) {
      setError(String(failure));
    } finally {
      setBusy(undefined);
    }
  }

  return <div className="settings">
    <div className="segmented" role="tablist">
      {(["models", "providers", "audio", "appearance", "backup", "about"] as const).map(name => <button key={name} role="tab" aria-selected={section === name} className={section === name ? "on" : ""}
        onClick={() => setSection(name)}>{{ models: "AI Models", providers: "Providers", audio: "Audio", appearance: "Appearance", backup: "Backup", about: "Diagnostics" }[name]}</button>)}
    </div>
    {error && <div className="notice error" role="alert"><CircleAlert size={15} /> {error}</div>}

    {section === "models" && <div>
      <p className="muted" style={{ marginTop: 0 }}>These models run on this Mac. Each download is verified against a pinned checksum.</p>
      <div className="grouped">
        {models.map(entry => {
          const role = ROLE[entry.key];
          return <div className="grouped-row model-row" key={entry.key}>
            <span className="icon" style={{ background: role?.color ?? "#8e8e93" }}>{role?.icon ?? <Brain size={15} />}</span>
            <span className="label"><strong>{entry.name}</strong><span>{role?.purpose} · {size(entry.bytes)}</span></span>
            <span className={entry.installed ? "status-dot ok" : "status-dot"} title={entry.installed ? "Installed" : "Not installed"} />
            {busy === entry.key ? <span className="faint" style={{ display: "flex", gap: 6, alignItems: "center" }}><Loader2 size={13} className="spin" /> {entry.installed ? "Removing…" : "Downloading…"}</span>
              : entry.installed ? <button className="btn" disabled={!!busy} onClick={() => void manage(entry, false)}>Remove</button>
                : entry.downloadable ? <button className="btn accent" disabled={!!busy} onClick={() => void manage(entry, true)}>Download</button>
                  : <span className="faint" title="Needs your approved Hugging Face access">Install with scripts/install-urdu-sukhan</span>}
          </div>;
        })}
      </div>
    </div>}

    {section === "audio" && <AudioSettings />}
    {section === "appearance" && <div>
      <p className="muted" style={{ marginTop: 0 }}>Choose how LocalMeet looks. The choice is saved on this Mac.</p>
      <div className="grouped">
        <div className="grouped-row theme-row">
          <span className="icon" style={{ background: "linear-gradient(135deg, #2ee6ff, #b98aff 55%, #ff3dce)" }}><Palette size={15} /></span>
          <span className="label"><strong>Theme</strong><span>White and Dark use the neon colour set. System follows your Mac’s light or dark setting.</span></span>
          <AppearancePicker />
        </div>
      </div>
    </div>}
    {section === "providers" && <Providers />}
    {section === "backup" && <Backup />}

    {section === "about" && <div>
      <p className="muted" style={{ marginTop: 0 }}>Engineering release gates for this build.</p>
      <div className="grouped">
        {gates.map(gate => {
          const summary = gateSummary(gate.status);
          const passed = /\b(passed|done|closed|resolved)\b/i.test(summary.label);
          return <article className="gate" key={gate.name}>
            <h2><span className={passed ? "status-dot ok" : "status-dot warn"} aria-hidden="true" />{gate.name} <span className="faint">· {summary.label}</span></h2>
            <details>
              <summary>Evidence and remaining checks</summary>
              {summary.detail && <p>{summary.detail}</p>}
              <p className="evidence">{gate.evidence}</p>
            </details>
          </article>;
        })}
      </div>
    </div>}
  </div>;
}
