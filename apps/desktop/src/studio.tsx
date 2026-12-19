import { invoke } from "@tauri-apps/api/core";
import { Camera, CircleAlert, Mic, MonitorUp, Pause, Play, Square, Volume2 } from "lucide-react";
import { useEffect, useState } from "react";

type Phase = "idle" | "selecting_source" | "recording" | "pausing" | "paused" | "resuming" | "finishing" | "saved" | "recovered" | "cancelled" | "failed";
type Device = { id: string; name: string; bluetooth?: boolean; isDefault?: boolean };
type Level = { db: number; quiet: number; heard: boolean };
type CaptureStatus = { microphone?: Level | null; systemAudio?: Level | null; phase: Phase; recordingId: string | null; tracks: number; markers: number; fault?: string | null; notice?: string | null };

function AudioLevels({ status, saved }: { status: CaptureStatus; saved: boolean }) {
  const [settingsError, setSettingsError] = useState("");
  const sources = [
    { name: "Microphone", level: status.microphone, hint: "Speak near the mic and check the input in Sound settings." },
    { name: "Meeting audio", level: status.systemAudio, hint: "If audio was playing, check System Settings → Privacy & Security → Screen & System Audio Recording. macOS does not report this permission to LocalMeet, and a denied tap records silence." },
  ];
  async function openAudioSettings() {
    setSettingsError("");
    try {
      await invoke("open_audio_capture_settings");
    } catch (error) {
      setSettingsError(String(error));
    }
  }
  return <div className="audio-levels">
    {sources.map(({ name, level, hint }) => {
      if (!level || (saved && level.heard)) return null;
      const warn = saved || level.quiet >= 4;
      const message = name === "Meeting audio"
        ? (saved ? "No clear signal detected during recording." : "No clear signal.") + " " + hint
        : name + " · " + (saved ? "No clear signal detected during recording." : "No clear signal. " + hint);
      return <div key={name}>
        {!saved && <div className="audio-level">
          <span>{name}</span>
          <meter min={-60} max={0} value={Math.max(-60, level.db)} aria-label={name + " peak level"}
            aria-valuetext={level.db <= -60 ? "Very quiet" : level.db + " dBFS"} />
          <span>{level.db <= -60 ? "Quiet" : level.db + " dB"}</span>
        </div>}
        {warn && <div role="alert" className="notice warn"><CircleAlert size={15} />
          <span>{message}</span>
          {name === "Meeting audio" && <button className="btn" type="button" onClick={() => void openAudioSettings()}>Open settings</button>}
        </div>}
      </div>;
    })}
    {settingsError && <div className="notice error" role="alert">{settingsError}</div>}
  </div>;
}

const messages: Record<Phase, string> = {
  idle: "Ready to record",
  selecting_source: "Choose a window or display in the macOS picker",
  recording: "Recording",
  pausing: "Pausing…",
  paused: "Paused",
  resuming: "Resuming…",
  finishing: "Finalizing local tracks",
  saved: "Recording saved",
  recovered: "Recovered the completed tracks",
  cancelled: "No recording was saved",
  failed: "Recording could not be completed",
};

export function Studio({ openMeeting }: { openMeeting: (id: string | null) => void }) {
  const [status, setStatus] = useState<CaptureStatus>({ phase: "idle", recordingId: null, tracks: 0, markers: 0 });
  const [options, setOptions] = useState({ screen: false, systemAudio: true, camera: false, microphone: true, cameraDevice: "", microphoneDevice: "" })
  const [devices, setDevices] = useState<{ cameras: Device[]; microphones: Device[] }>({ cameras: [], microphones: [] });
  const [marker, setMarker] = useState("");
  const [failure, setFailure] = useState("");
  const [waiting, setWaiting] = useState(false);
  const [elapsed, setElapsed] = useState(0);
  const [title, setTitle] = useState("");
  // A finished result (saved, cancelled, failed) stays in the recorder's status until the next start.
  // Show it only for a recording finished on this screen, not when returning later.
  const [dismissed, setDismissed] = useState<string | null | undefined>(undefined);

  useEffect(() => {
    if (status.phase !== "recording") return;
    const timer = window.setInterval(() => setElapsed(value => value + 1), 1000);
    return () => window.clearInterval(timer);
  }, [status.phase]);

  useEffect(() => {
    let cancelled = false;
    async function refresh() {
      try {
        const next = await invoke<CaptureStatus>("capture_status");
        if (cancelled) return;
        setDismissed(current => current !== undefined ? current
          : ["saved", "recovered", "cancelled", "failed"].includes(next.phase) ? `${next.phase}:${next.recordingId}` : "");
        setStatus(next);
      } catch (error) {
        if (!cancelled) setFailure(String(error));
      }
    }
    void refresh();
    invoke<{ cameras: Device[]; microphones: Device[] }>("capture_devices").then(value => { if (!cancelled) setDevices(value); }).catch(() => {});
    const timer = window.setInterval(() => { void refresh(); }, 150);
      return () => { cancelled = true; window.clearInterval(timer); };
  }, []);

  const voiceReady = options.screen || options.systemAudio || options.microphone;
  const chosenMic = options.microphoneDevice
    ? devices.microphones.find(device => device.id === options.microphoneDevice)
    : devices.microphones.find(device => device.isDefault);
  const betterMic = devices.microphones.find(device => !device.bluetooth);
  const canStop = ["selecting_source", "recording", "pausing", "paused", "resuming"].includes(status.phase);
  const stale = dismissed === undefined || dismissed === `${status.phase}:${status.recordingId}`;
  const finished = ["saved", "recovered", "cancelled", "failed"].includes(status.phase);
  const saved = !stale && (status.phase === "saved" || status.phase === "recovered");
  // The recording is saved and named on stop (e.g. "Recording-07-2026-12-13"); show that name to keep or change.
  const [savedTitle, setSavedTitle] = useState("");
  useEffect(() => {
    if (!saved || !status.recordingId) return;
    let live = true;
    invoke<{ id: string; title: string }[]>("recordings").then(all => {
      const name = all.find(recording => recording.id === status.recordingId)?.title ?? "";
      if (!live) return;
      setSavedTitle(name);
      setTitle(current => current || name);
    }).catch(() => {});
    return () => { live = false; };
  }, [saved, status.recordingId]);
  async function action(command: "start_recording" | "stop_recording" | "pause_recording" | "resume_recording") {
    setWaiting(true);
    setFailure("");
    try {
      setStatus(await invoke<CaptureStatus>(command, command === "start_recording" ? { options: { ...options, cameraDevice: options.cameraDevice || null, microphoneDevice: options.microphoneDevice || null } } : {}));
    } catch (error) {
      setFailure(String(error));
    } finally {
      setWaiting(false);
    }
  }

  async function addMarker() {
    setFailure("");
    try {
      setStatus(await invoke<CaptureStatus>("mark_recording", { label: marker.trim() || `Marker ${status.markers + 1}` }));
      setMarker("");
    } catch (error) {
      setFailure(String(error));
    }
  }

  const live = canStop && status.phase !== "selecting_source";
  const clock = `${Math.floor(elapsed / 3600) ? Math.floor(elapsed / 3600) + ":" : ""}${String(Math.floor(elapsed / 60) % 60).padStart(Math.floor(elapsed / 3600) ? 2 : 1, "0")}:${String(elapsed % 60).padStart(2, "0")}`;
  async function begin() {
    setElapsed(0);
    await action("start_recording");
  }
  async function finish() {
    await action("stop_recording");
  }
  async function openSaved() {
    const id = status.recordingId;
    if (id && title.trim() && title.trim() !== savedTitle) {
      try { await invoke("edit_recording", { id, title: title.trim(), tags: [], collections: null }); } catch (error) { setFailure(String(error)); return; }
    }
    openMeeting(id);
  }
  const row = (icon: React.ReactNode, color: string, label: string, detail: string, checked: boolean, change: (value: boolean) => void, extra?: React.ReactNode) =>
    <div className="grouped-row">
      <span className="icon" style={{ background: color }}>{icon}</span>
      <span className="label"><strong>{label}</strong><span>{detail}</span></span>
      {checked && extra}
      <input type="checkbox" className="switch" checked={checked} disabled={canStop || status.phase === "finishing"} aria-label={label} onChange={event => change(event.target.checked)} />
    </div>;

  return (
    <div className="recorder" aria-label="Recording controls">
      <div className="record-stage" role="status">
        {saved ? <>
          <div className="record-state">{(status.microphone || status.systemAudio) && !status.microphone?.heard && !status.systemAudio?.heard
            ? "Saved · check for silence" : "Meeting saved"}</div>
          <p className="muted" style={{ margin: 0 }}>It’s already saved under this name. Rename it if you like, then transcribe and summarize it from the meeting page.</p>
          <input className="text-input" style={{ width: "min(360px, 100%)", height: 34, fontSize: 14 }} placeholder="e.g. Acme — project kickoff" value={title} autoFocus
            onFocus={event => event.currentTarget.select()} onChange={event => setTitle(event.target.value)}
            onKeyDown={event => { if (event.key === "Enter") void openSaved(); }} />
          <div className="record-controls">
            <button className="btn accent large" onClick={() => void openSaved()}>Open meeting</button>
            <button className="btn large" onClick={() => { void (async () => {
              const id = status.recordingId;
              if (id && title.trim() && title.trim() !== savedTitle) {
                try { await invoke("edit_recording", { id, title: title.trim(), tags: [], collections: null }); } catch (error) { setFailure(String(error)); return; }
              }
              setTitle(""); setSavedTitle(""); setElapsed(0); setDismissed(`${status.phase}:${status.recordingId}`);
            })(); }}>Record another</button>
          </div>
        </> : <>
          <button className={canStop ? "big-record stop" : "big-record"} disabled={waiting || status.phase === "finishing" || (!canStop && !voiceReady)}
            aria-label={canStop ? (status.phase === "selecting_source" ? "Cancel" : "Stop recording") : "Start recording"}
            onClick={() => void (canStop ? finish() : begin())}>
            {canStop ? <Square size={26} fill="currentColor" /> : <Mic size={30} />}
          </button>
          {live ? <div className="timer">{clock}</div> : null}
          <div className="record-state">{status.phase === "idle" || status.phase === "cancelled" || status.phase === "failed" || (finished && stale) ? "Ready to record"
            : status.phase === "selecting_source" && !options.screen ? "Starting…" : messages[status.phase]}</div>
          {status.phase === "selecting_source" && options.screen && <p className="muted" style={{ margin: 0 }}>Choose the meeting window in the macOS picker.</p>}
          {status.phase === "paused" && <p className="muted" style={{ margin: 0 }}>Nothing is recorded while paused.</p>}
          {(status.phase === "recording" || status.phase === "paused") && <div className="record-controls">
            {status.phase === "recording"
              ? <button className="btn" disabled={waiting} onClick={() => void action("pause_recording")}><Pause size={14} /> Pause</button>
              : <button className="btn" disabled={waiting} onClick={() => void action("resume_recording")}><Play size={14} /> Resume</button>}
          </div>}
          {status.phase === "recording" && <div className="marker-controls" style={{ justifyContent: "center" }}>
            <input value={marker} onChange={event => setMarker(event.target.value)} placeholder="Bookmark this moment (optional label)" maxLength={100}
              onKeyDown={event => { if (event.key === "Enter") void addMarker(); }} />
            <button className="btn" onClick={() => void addMarker()}>Bookmark</button>
            {status.markers > 0 && <span className="faint">{status.markers} saved</span>}
          </div>}
        </>}
      </div>
      {(status.phase === "recording" || saved) && <AudioLevels status={status} saved={saved} />}
      {status.fault && !(finished && stale) && <div className="notice error" role="alert"><CircleAlert size={15} /> {status.fault}</div>}
      {status.notice && !stale && <div className="notice warn" role="status"><CircleAlert size={15} /> {status.notice}</div>}
      {failure && <div className="notice error" role="alert"><CircleAlert size={15} /> {failure}</div>}
      {!saved && <div>
        <div className="grouped-title">Record</div>
        <div className="grouped">
          {row(<Mic size={15} />, "#ff9500", "Your microphone", "What you say", options.microphone, value => setOptions({ ...options, microphone: value }),
            devices.microphones.length > 1 && <select className="select" value={options.microphoneDevice} disabled={canStop} onChange={event => setOptions({ ...options, microphoneDevice: event.target.value })}>
              <option value="">System default</option>{devices.microphones.map(device => <option key={device.id} value={device.id}>{device.name}</option>)}</select>)}
          {row(<Volume2 size={15} />, "#34c759", "Meeting audio", "What the client says — Zoom, Teams, Meet, phone apps", options.systemAudio, value => setOptions({ ...options, systemAudio: value }))}
          {row(<MonitorUp size={15} />, "#0a84ff", "Screen or window", "Also save video of shared slides or documents", options.screen, value => setOptions({ ...options, screen: value }))}
          {row(<Camera size={15} />, "#8e8e93", "Camera", "Save your camera alongside", options.camera, value => setOptions({ ...options, camera: value }),
            devices.cameras.length > 1 && <select className="select" value={options.cameraDevice} disabled={canStop} onChange={event => setOptions({ ...options, cameraDevice: event.target.value })}>
              <option value="">System default</option>{devices.cameras.map(device => <option key={device.id} value={device.id}>{device.name}</option>)}</select>)}
        </div>
        {!voiceReady && <div className="notice error" role="alert">Turn on your microphone or meeting audio.</div>}
        {options.microphone && chosenMic?.bluetooth && <div className="notice warn" role="status">
          <span><strong>{chosenMic.name}</strong> is a Bluetooth mic. Using it puts your headphones into call mode, so both you and the client are recorded at phone quality and transcripts are less accurate.
            {betterMic && <> Keep the headphones for listening and record with <strong>{betterMic.name}</strong> instead (pick it here and in your meeting app).</>}</span>
          {betterMic && !canStop && <button className="btn" onClick={() => setOptions({ ...options, microphoneDevice: betterMic.id })}>Use {betterMic.name}</button>}
        </div>}
        {!options.systemAudio && options.microphone && !options.screen && <div className="notice">Tip: turn on Meeting audio to capture the client clearly, even through headphones.</div>}
      </div>}
    </div>
  );
}
