import { invoke } from "@tauri-apps/api/core";
import {
  Archive, ArchiveRestore, Check, ChevronLeft, CircleAlert, CircleCheck, CircleHelp, Download, Ellipsis, Loader2, MonitorPlay, Pause,
  Pencil, Play, RefreshCw, Sparkles, Trash2, TriangleAlert, Undo2,
} from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { PlayerApi, Recording } from "./main";
import { clock, length, when } from "./main";
import { Player } from "./player";
import { Transcript } from "./transcript";

type Evidence = { startUs: number; endUs: number; text: string; segmentId: number };
type Item = { kind: string; body: string; evidenceStatus: string; evidence: Evidence[] };
type Analysis = { transcriptId: string; model: string; version: number; items: Item[] };
type Job = { state: string; wordCount: number | null };
type Readiness = { whisper: boolean; analysis: boolean; multilingual?: boolean; urdu?: boolean } | undefined;
type Step = "idle" | "waiting" | "transcribing" | "summarizing";

const SECTIONS: { kind: string; title: string; icon: React.ReactNode }[] = [
  { kind: "decision", title: "Decisions", icon: <CircleCheck size={15} /> },
  { kind: "action", title: "Action Items", icon: <Check size={15} /> },
  { kind: "question", title: "Open Questions", icon: <CircleHelp size={15} /> },
  { kind: "risk", title: "Concerns & Risks", icon: <TriangleAlert size={15} /> },
];

type Language = "en" | "ur" | "ur-en";
const LANGUAGES: { value: Language; label: string; hint: string }[] = [
  { value: "en", label: "English", hint: "Distil-Whisper, fastest for English meetings" },
  { value: "ur", label: "Urdu", hint: "Whisper Large v3, transcript in Urdu script (install Urdu Sukhan in Settings for better accuracy)" },
  { value: "ur-en", label: "Urdu → English", hint: "Whisper Large v3, Urdu speech written in English" },
];
const LANGUAGE_KEY = "localmeet.transcriptionLanguage";

type Review = { token: string; text: string; model: string; provider: string };
type Flight = { review?: Review; step: Step; done: boolean; error: string; revisions: number; analysis?: Analysis; listeners: Set<() => void> };
/** In-progress Transcribe & Summarize runs by recording id; outlives the meeting page so navigation keeps progress. */
const flights = new Map<string, Flight>();

export function Meeting({ recording, focusStart, player, models, back, changed }: {
  recording: Recording; focusStart?: number; player: PlayerApi; models: Readiness; back: () => void; changed: () => void;
}) {
  const [tab, setTab] = useState<"summary" | "transcript" | "screen">(focusStart !== undefined ? "transcript" : "summary");
  const [analysis, setAnalysis] = useState<Analysis | null>();
  const [step, setStep] = useState<Step>("idle");
  const [error, setError] = useState("");
  const [menu, setMenu] = useState(false);
  const [editing, setEditing] = useState<{ title: string; collections: string; tags: string; busy: boolean; error: string }>();
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [exported, setExported] = useState("");
  const [revisionKey, setRevisionKey] = useState(0);
  const [hasScreen, setHasScreen] = useState(false);
  const [language, setLanguage] = useState<Language>(() => {
    const saved = localStorage.getItem(LANGUAGE_KEY);
    return saved === "ur" || saved === "ur-en" ? saved : "en";
  });
  // Urdu runs on the dedicated Urdu Sukhan model once it is installed.
  const hintFor = (option: typeof LANGUAGES[number]) => option.value === "ur" && models?.urdu
    ? "Urdu Sukhan, a dedicated Urdu model; transcript in Urdu script" : option.hint;
  function chooseLanguage(value: Language) { setLanguage(value); localStorage.setItem(LANGUAGE_KEY, value); }
  const cancelled = useRef(false);

  const source = recording.imported ? "mic" : recording.audioSources.includes("mic") && recording.audioSources.includes("system_audio")
    ? "both" : recording.audioSources.includes("mic") ? "mic" : "system";
  const playable = !recording.trashed && recording.tracks > 0 && recording.audioSources.length > 0;
  const current = player.currentId === recording.id;

  useEffect(() => {
    cancelled.current = false;
    invoke<Analysis | null>("read_meeting_analysis", { id: recording.id }).then(value => { if (!cancelled.current) setAnalysis(value); })
      .catch(() => { if (!cancelled.current) setAnalysis(null); });
    if (!recording.trashed && recording.tracks > 0) invoke<{ kind: string }[]>("playback_tracks", { id: recording.id })
      .then(tracks => { if (!cancelled.current) setHasScreen(tracks.some(track => track.kind === "screen" || track.kind === "camera" || track.kind === "import_video")); })
      .catch(() => {});
    return () => { cancelled.current = true; };
  }, [recording.id, recording.trashed, recording.tracks]);

  const argsFor = (spoken: Language) => spoken === "en"
    ? { id: recording.id, multilingual: false, source, language: null }
    : { id: recording.id, multilingual: true, source, language: spoken };
  const active = (job: Job | null) => job?.state === "running" || job?.state === "queued";

  // Work runs in a module-level "flight" so leaving the page does not lose it; the page just subscribes.
  useEffect(() => {
    const sync = () => {
      const flight = flights.get(recording.id);
      if (!flight) return;
      setStep(flight.done ? "idle" : flight.step);
      if (flight.analysis) setAnalysis(flight.analysis);
      if (flight.review) setReview(flight.review);
      if (flight.done && !flight.review && preference === "ask") setProvider("ask");
      if (flight.revisions !== seenRevisions.current) { seenRevisions.current = flight.revisions; setRevisionKey(key => key + 1); }
      if (flight.done) {
        if (flight.error) setError(flight.error);
        flights.delete(recording.id);
      }
    };
    syncRef.current = sync;
    const flight = flights.get(recording.id);
    flight?.listeners.add(sync);
    sync();
    // Reopened while a transcription runs that this app session did not start here: follow it.
    if (!flight) void (async () => {
      for (const option of LANGUAGES) {
        const job = await invoke<Job>("transcription_status", argsFor(option.value)).catch(() => null);
        if (cancelled.current) return;
        if (active(job)) { understand(true, option.value); return; }
      }
    })();
    return () => { flights.get(recording.id)?.listeners.delete(sync); };
  }, [recording.id]);
  const seenRevisions = useRef(0);
  const syncRef = useRef<() => void>(() => {});

  const preference = localStorage.getItem("summaryPreference") || "local";
  const [provider, setProvider] = useState(preference);
  const [review, setReview] = useState<Review>();
  const [keys, setKeys] = useState<Record<string, boolean>>({});
  useEffect(() => {
    for (const name of ["gemini", "openai"]) {
      invoke<boolean>("provider_configured", { provider: name })
        .then(saved => setKeys(previous => ({ ...previous, [name]: saved })))
        .catch(reason => setError(String(reason)));
    }
  }, []);

  function understand(retranscribe: boolean, spoken: Language = language, approved?: Review) {
    if (flights.get(recording.id)?.done === false) return;
    setError("");
    const flight: Flight = { step: "transcribing", done: false, error: "", revisions: 0, listeners: new Set() };
    flights.set(recording.id, flight);
    // Subscribe this page right away, so progress shows without leaving and reopening it.
    flight.listeners.add(syncRef.current);
    setStep(flight.step);
    const update = (patch: Partial<Flight>) => { Object.assign(flight, patch); flight.listeners.forEach(listener => listener()); };
    const id = recording.id;
    void (async () => {
      try {
        if (!approved && (retranscribe || !recording.hasTranscript)) {
          update({ step: "transcribing" });
          const args = argsFor(spoken);
          let job: Job;
          for (;;) {
            try { job = await invoke<Job>("start_transcription", args); break; }
            catch (failure) {
              if (!/already running|still running/i.test(String(failure))) throw failure;
              // One transcription runs at a time: follow this meeting's job, or wait for another meeting's to finish.
              const mine = await invoke<Job>("transcription_status", args);
              if (active(mine)) { job = mine; break; }
              update({ step: "waiting" });
              await new Promise(resolve => window.setTimeout(resolve, 3000));
              update({ step: "transcribing" });
            }
          }
          while (job.state === "running" || job.state === "queued" || job.state === "idle") {
            await new Promise(resolve => window.setTimeout(resolve, 1500));
            job = await invoke<Job>("transcription_status", args);
          }
          if (job.state !== "completed") throw new Error(job.state === "cancelled" ? "Transcription was paused because a recording started. Try again when it finishes." : "Transcription failed. Try again.");
          update({ revisions: flight.revisions + 1 });
          changed();
        }
        update({ step: "summarizing" });
        if (approved) {
          update({ analysis: await invoke<Analysis>("send_summary", { id, provider: approved.provider, model: approved.model, token: approved.token }) });
        } else if (provider === "local") {
          update({ analysis: await invoke<Analysis>("generate_meeting_analysis", { id }) });
        } else if (provider !== "ask") {
          const preview = await invoke<Review>("preview_summary", { id, provider, model: localStorage.getItem("summaryModel." + provider) });
          update({ review: { ...preview, provider } });
        }
        changed();
      } catch (failure) {
        flight.error = String(failure).replace(/^Error: /, "");
      } finally {
        update({ done: true });
        if (flight.listeners.size === 0 && !flight.error && !flight.review) flights.delete(id);
      }
    })();
  }

  async function visibility(action: "archive" | "unarchive" | "trash" | "restore" | "delete") {
    setMenu(false);
    setError("");
    try {
      if (action === "delete") await invoke("permanently_delete_recording", { id: recording.id });
      else await invoke("change_recording_visibility", { id: recording.id, action });
      changed();
      if (action === "delete" || action === "trash") back();
    } catch (failure) {
      setError(String(failure));
    }
  }

  async function saveDetails(event: React.FormEvent) {
    event.preventDefault();
    if (!editing) return;
    setEditing({ ...editing, busy: true, error: "" });
    try {
      await invoke("edit_recording", { id: recording.id, title: editing.title, tags: editing.tags.split(","), collections: editing.collections.split(",") });
      setEditing(undefined);
      changed();
    } catch (failure) {
      setEditing({ ...editing, busy: false, error: String(failure) });
    }
  }

  async function exportSummary() {
    setMenu(false);
    try { setExported(await invoke<string>("export_meeting_analysis", { id: recording.id })); } catch (failure) { setError(String(failure)); }
  }

  const ready = recording.hasTranscript || models?.whisper || models?.multilingual;
  const canSummarize = provider === "local" ? models?.analysis : keys[provider];
  const picker = <select className="select" aria-label="Summary provider" value={provider}
    onChange={event => setProvider(event.target.value)}>
    {preference === "ask" && <option value="ask" disabled>Choose a provider</option>}
    <option value="local">Local AI</option>
    <option value="gemini" disabled={!keys.gemini}>Google Gemini{keys.gemini ? "" : " · key required"}</option>
    <option value="openai" disabled={!keys.openai}>OpenAI{keys.openai ? "" : " · key required"}</option>
  </select>;
  const overview = analysis?.items.filter(item => item.kind === "summary") ?? [];
  const working = step !== "idle";
  const cites = (item: Item) => item.evidence.length > 0 && <div className="cites">
    {item.evidence.slice(0, 6).map(evidence => <button key={evidence.segmentId} className="cite" title={evidence.text} disabled={!playable}
      onClick={() => player.play(recording, evidence.startUs)}>{clock(evidence.startUs)}</button>)}
  </div>;

  return <div>
    <button className="btn" style={{ background: "transparent", paddingLeft: 4 }} onClick={back}><ChevronLeft size={16} /> Meetings</button>
    <div className="detail-head">
      <div style={{ minWidth: 0 }}>
        <h2 className="selectable">{recording.title}</h2>
        <div className="meeting-meta">{when(recording.createdMs)}{recording.durationUs ? ` · ${length(recording.durationUs)}` : ""}
          {recording.collections.length > 0 && ` · ${recording.collections.join(", ")}`}</div>
      </div>
      <div className="actions">
        {playable && <button className="btn accent large" disabled={!!player.loadingId && player.loadingId !== recording.id}
          onClick={() => current ? player.toggle() : player.play(recording)}>
          {player.loadingId === recording.id ? <Loader2 size={15} className="spin" /> : current && player.playing ? <Pause size={15} fill="currentColor" /> : <Play size={15} fill="currentColor" />}
          {current && player.playing ? "Pause" : "Play"}
        </button>}
        <div className="menu">
          <button className="icon-btn" aria-label="More actions" aria-expanded={menu} onClick={() => setMenu(!menu)}><Ellipsis size={18} /></button>
          {menu && <div className="menu-pop" onMouseLeave={() => setMenu(false)}>
            {!recording.trashed && <>
              <button onClick={() => { setMenu(false); setEditing({ title: recording.title, collections: recording.collections.join(", "), tags: recording.tags.join(", "), busy: false, error: "" }); }}><Pencil size={14} /> Rename & organize…</button>
              {recording.hasTranscript && playable && ready && LANGUAGES.filter(option => option.value === "en" || models?.multilingual).map(option =>
                <button key={option.value} disabled={working} onClick={() => { setMenu(false); chooseLanguage(option.value); understand(true, option.value); }}>
                  <RefreshCw size={14} /> Re-transcribe as {option.label}</button>)}
              {analysis && <button onClick={() => void exportSummary()}><Download size={14} /> Export summary</button>}
              <hr />
              <button onClick={() => void visibility(recording.archived ? "unarchive" : "archive")}>{recording.archived ? <><ArchiveRestore size={14} /> Unarchive</> : <><Archive size={14} /> Archive</>}</button>
              <button onClick={() => void visibility("trash")}><Trash2 size={14} /> Move to Trash</button>
            </>}
            {recording.trashed && <>
              <button onClick={() => void visibility("restore")}><Undo2 size={14} /> Restore</button>
              <button onClick={() => { setMenu(false); setConfirmDelete(true); }}><Trash2 size={14} /> Delete permanently…</button>
            </>}
          </div>}
        </div>
      </div>
    </div>

    {error && <div className="notice error" role="alert"><CircleAlert size={15} /> {error}</div>}
    {exported && <div className="notice">Summary exported to <span className="selectable">{exported}</span>
      <button className="btn" style={{ marginLeft: "auto" }} onClick={() => void invoke("reveal_export", { path: exported })}>Show in Finder</button></div>}

    {!recording.trashed && <div className="tabs segmented" role="tablist">
      <button role="tab" className={tab === "summary" ? "on" : ""} aria-selected={tab === "summary"} onClick={() => setTab("summary")}>Summary</button>
      <button role="tab" className={tab === "transcript" ? "on" : ""} aria-selected={tab === "transcript"} onClick={() => setTab("transcript")}>Transcript</button>
      {hasScreen && <button role="tab" className={tab === "screen" ? "on" : ""} aria-selected={tab === "screen"} onClick={() => setTab("screen")}><MonitorPlay size={13} /> Video</button>}
    </div>}

    {recording.trashed && <div className="notice">This meeting is in the Trash. Restore it to play, transcribe or summarize.</div>}

    {!recording.trashed && tab === "summary" && (analysis === undefined ? <div className="empty"><Loader2 className="spin" /></div>
      : !analysis && !working && !playable && !recording.hasTranscript ? <div className="empty"><p>No audio is available to transcribe.</p></div>
      : !analysis || working ? <div className="hero">
        <Sparkles size={34} className="hero-icon" />
        <h3>{working ? "Understanding this meeting…" : recording.hasTranscript ? "Summarize this meeting" : "Transcribe & summarize this meeting"}</h3>
        <p>{working ? "Transcription runs on your Mac. You can leave this page while processing continues."
          : "Get an overview, decisions, action items and open questions, each linked to the exact moment in the recording."}</p>
        {step === "waiting" && <p className="faint">Another meeting is being transcribed — this one starts automatically when it finishes.</p>}
        {working && <div className="steps">
          <span className={step === "transcribing" || step === "waiting" ? "active" : "done"}>{step === "transcribing" || step === "waiting" ? <Loader2 size={13} className="spin" /> : <Check size={13} />} Transcribe</span>
          <span className={step === "summarizing" ? "active" : ""}>{step === "summarizing" ? <Loader2 size={13} className="spin" /> : <Sparkles size={13} />} Summarize</span>
        </div>}
        {!working && ready && !recording.hasTranscript && <div className="language-pick">
          <div className="segmented" role="radiogroup" aria-label="Spoken language">
            {LANGUAGES.map(option => <button key={option.value} role="radio" aria-checked={language === option.value}
              className={language === option.value ? "on" : ""} disabled={option.value !== "en" && !models?.multilingual}
              title={hintFor(option)} onClick={() => chooseLanguage(option.value)}>{option.label}</button>)}
          </div>
          <span className="faint">{hintFor(LANGUAGES.find(option => option.value === language) ?? LANGUAGES[0])}</span>
        </div>}
        {!working && picker}
        {!working && !canSummarize && provider !== "ask" && <p>{provider === "local" ? "Install the local summary model or select another provider." : "Save a key in Settings › Providers or select Local AI."}</p>}
        {!working && (ready
          ? <button className="btn accent large" disabled={!canSummarize || (!recording.hasTranscript && (!playable || !(language === "en" ? models?.whisper : models?.multilingual)))} onClick={() => understand(false)}><Sparkles size={15} /> {recording.hasTranscript ? "Summarize" : "Transcribe & Summarize"}</button>
          : <p className="faint">Download a transcription model in Settings › Models first.</p>)}
      </div> : <>
        <div className="overview">
          <h3><Sparkles size={14} style={{ color: "var(--purple)" }} /> Overview</h3>
          {overview.map((item, index) => <div key={index}><p>{item.body}</p>{cites(item)}</div>)}
          {overview.length === 0 && <p className="muted">No overview was produced for this transcript.</p>}
        </div>
        {SECTIONS.map(section => {
          const items = analysis.items.filter(item => item.kind === section.kind);
          return items.length > 0 && <div className="section" key={section.kind}>
            <h3>{section.title} <span className="num">{items.length}</span></h3>
            {items.map((item, index) => <div className={`analysis-item kind-${item.kind}`} key={index}>
              <span className="marker">{section.icon}</span>
              <div><p>{item.body}</p>{cites(item)}</div>
            </div>)}
          </div>;
        })}
        <div className="analysis-footer">
          <span>Generated by {analysis.model}. AI can be wrong — tap a timestamp to hear the moment.</span>
          <span className="spacer" />
          {picker}
          {ready && <button className="btn" disabled={!canSummarize} onClick={() => understand(false)}><RefreshCw size={13} /> Regenerate</button>}
        </div>
      </>)}

    {!recording.trashed && tab === "transcript" && <Transcript id={recording.id} title={recording.title} embedded revisionKey={revisionKey}
      hasMedia={playable} imported={recording.imported} audioSources={recording.audioSources} focusStart={focusStart}
      playAt={start => player.play(recording, start)} close={() => setTab("summary")} />}

    {!recording.trashed && tab === "screen" && <Player id={recording.id} title={recording.title} close={() => setTab("summary")} />}

    {review && !recording.trashed && <dialog className="sheet" aria-labelledby="cloud-title"
      ref={node => { if (node && !node.open) node.showModal(); }}
      onCancel={() => setReview(undefined)}>
      <h3 id="cloud-title">Send transcript to {review.provider === "gemini" ? "Google Gemini" : "OpenAI"}?</h3>
      <p>{review.model} will receive the numbered text below for one summary. Audio and video stay on your Mac. Provider billing and data policies apply.</p>
      <textarea className="selectable" readOnly aria-label="Transcript to send" style={{width:"100%",height:"30vh"}}
        value={JSON.parse(review.text).map((row: {id:number; text:string}) => row.id + ". " + row.text).join("\n")} />
      <div className="sheet-actions">
        {review.provider === "gemini" && review.model !== "gemini-3.1-flash-lite" &&
          <button className="btn" onClick={async () => {
            setReview(undefined);
            try {
              const preview = await invoke<Review>("preview_summary", {
                id: recording.id, provider: "gemini", model: "gemini-3.1-flash-lite"
              });
              setReview({ ...preview, provider: "gemini" });
            } catch (failure) { setError(String(failure)); }
          }}>Review with Flash-Lite</button>}
        <button className="btn" autoFocus onClick={() => setReview(undefined)}>Cancel</button>
        <button className="btn accent" onClick={() => { setReview(undefined); understand(false, language, review); }}>Send once & summarize</button>
      </div>
    </dialog>}
    {editing && <div className="sheet-backdrop" onClick={() => !editing.busy && setEditing(undefined)}>
      <form className="sheet" onClick={event => event.stopPropagation()} onSubmit={event => void saveDetails(event)}>
        <h3>Rename & organize</h3>
        <p>Give the meeting a clear name, like the client and topic.</p>
        <label className="field">Title<input className="text-input" autoFocus required value={editing.title} onChange={event => setEditing({ ...editing, title: event.target.value })} /></label>
        <label className="field">Collections<input className="text-input" placeholder="e.g. Acme Corp, Q1 Project" value={editing.collections} onChange={event => setEditing({ ...editing, collections: event.target.value })} /></label>
        <label className="field">Tags<input className="text-input" placeholder="Separate with commas" value={editing.tags} onChange={event => setEditing({ ...editing, tags: event.target.value })} /></label>
        {editing.error && <div className="notice error">{editing.error}</div>}
        <div className="sheet-actions">
          <button type="button" className="btn" disabled={editing.busy} onClick={() => setEditing(undefined)}>Cancel</button>
          <button className="btn accent" disabled={editing.busy}>Save</button>
        </div>
      </form>
    </div>}

    {confirmDelete && <div className="sheet-backdrop" onClick={() => setConfirmDelete(false)}>
      <div className="sheet" onClick={event => event.stopPropagation()}>
        <h3>Delete “{recording.title}” permanently?</h3>
        <p>The recording, transcript and summary are removed from this Mac. Exports and backups are kept. This can’t be undone.</p>
        <div className="sheet-actions">
          <button className="btn" onClick={() => setConfirmDelete(false)}>Cancel</button>
          <button className="btn danger solid" onClick={() => { setConfirmDelete(false); void visibility("delete"); }}>Delete</button>
        </div>
      </div>
    </div>}
  </div>;
}
