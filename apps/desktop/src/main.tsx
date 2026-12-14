import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import {
  Archive, AudioLines, CircleAlert, Folder, Loader2, Lock, Pause, Play, Plus, RotateCcw, RotateCw, Search, Volume1, Volume2, VolumeX, Settings as SettingsIcon,
  ArchiveRestore, Maximize2, Minimize2, Sparkles, Trash2, Undo2, X,
} from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import { Meeting } from "./meeting";
import { Settings } from "./settings";
import { Studio } from "./studio";
import { AppearancePicker } from "./appearance";
import "./styles.css";

export type Recording = {
  id: string;
  title: string;
  state: string;
  durationUs: number | null;
  groups: number;
  tracks: number;
  bytes: number;
  tags: string[];
  collections: string[];
  archived: boolean;
  trashed: boolean;
  imported: boolean;
  audioSources: string[];
  createdMs: number;
  hasTranscript: boolean;
  summary: string | null;
};

type TranscriptHit = { recordingId: string; title: string; startUs: number; excerpt: string };
type SemanticHit = { recordingId: string; title: string; startUs: number; text: string; score: number };
type LibraryAnswer = { status: string; answer: string; model: string; evidence: SemanticHit[] };
type ModelReadiness = { whisper: boolean; multilingual: boolean; bge: boolean; analysis: boolean; speaker: boolean };
type Page = { kind: "meetings"; view: "active" | "archive" | "trash"; collection?: string } | { kind: "meeting"; id: string; startUs?: number } | { kind: "record" } | { kind: "settings" };

const STOP_WORDS = new Set(["what", "when", "where", "which", "whom", "whose", "with", "about", "from", "that", "this", "these", "those",
  "there", "their", "they", "were", "will", "would", "could", "should", "does", "have", "been", "into", "your", "ours", "tell", "said",
  "meeting", "meetings", "problem", "issue"]);

export function clock(microseconds: number | null | undefined) {
  if (microseconds === null || microseconds === undefined) return "—";
  const seconds = Math.max(0, Math.round(microseconds / 1_000_000));
  const hours = Math.floor(seconds / 3600);
  const minutes = Math.floor((seconds % 3600) / 60);
  const rest = String(seconds % 60).padStart(2, "0");
  return hours ? `${hours}:${String(minutes).padStart(2, "0")}:${rest}` : `${minutes}:${rest}`;
}

export function length(microseconds: number | null) {
  if (!microseconds) return "";
  const minutes = Math.round(microseconds / 60_000_000);
  if (minutes < 1) return "<1 min";
  return minutes < 60 ? `${minutes} min` : `${Math.floor(minutes / 60)} hr ${minutes % 60} min`;
}

export function when(ms: number) {
  const date = new Date(ms);
  return date.toLocaleDateString(undefined, { month: "short", day: "numeric", year: "numeric" }) + " at " +
    date.toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
}

function dayGroup(ms: number) {
  const start = new Date(); start.setHours(0, 0, 0, 0);
  const day = 86_400_000;
  if (ms >= start.getTime()) return "Today";
  if (ms >= start.getTime() - day) return "Yesterday";
  if (ms >= start.getTime() - 6 * day) return "Previous 7 Days";
  if (ms >= start.getTime() - 29 * day) return "Previous 30 Days";
  return new Date(ms).toLocaleDateString(undefined, { month: "long", year: "numeric" });
}

/** Shared audio player: one meeting at a time, docked at the bottom of the window. */
export type PlayerApi = {
  play: (recording: Recording, startUs?: number) => void;
  toggle: () => void;
  currentId?: string;
  playing: boolean;
  loadingId?: string;
};

function App() {
  const [page, setPage] = useState<Page>({ kind: "meetings", view: "active" });
  // The player is full width only on the playing meeting's page; anywhere else it shrinks to a corner pill.
  const [compact, setCompact] = useState(false);
  const [recordings, setRecordings] = useState<Recording[]>([]);
  const [models, setModels] = useState<ModelReadiness>();
  const [loaded, setLoaded] = useState(false);
  const [failure, setFailure] = useState("");
  const [query, setQuery] = useState("");
  const [hits, setHits] = useState<TranscriptHit[]>([]);
  const [answer, setAnswer] = useState<{ query: string; result?: LibraryAnswer; error?: string }>();
  const [answerBusy, setAnswerBusy] = useState(false);
  const [importing, setImporting] = useState<{ path: string; busy: boolean; error: string }>();
  const wasRecording = useRef(false);
  const [recordingLive, setRecordingLive] = useState(false);
  const [scrolled, setScrolled] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState<Recording>();
  const [rowMenu, setRowMenu] = useState<{ recording: Recording; x: number; y: number }>();

  async function changeVisibility(recording: Recording, action: "archive" | "unarchive" | "trash" | "restore" | "delete") {
    setRowMenu(undefined);
    setFailure("");
    try {
      if (action === "delete") await invoke("permanently_delete_recording", { id: recording.id });
      else await invoke("change_recording_visibility", { id: recording.id, action });
      if ((action === "trash" || action === "delete") && nowPlaying?.recording.id === recording.id) {
        audio.current?.pause();
        setNowPlaying(undefined);
      }
      await reload();
    } catch (error) {
      setFailure(String(error));
    }
  }

  // Mini player state
  const audio = useRef<HTMLAudioElement>(null);
  const [nowPlaying, setNowPlaying] = useState<{ recording: Recording; src: string }>();
  const playingId = nowPlaying?.recording.id;
  useEffect(() => {
    if (!playingId) return;
    setCompact(!(page.kind === "meeting" && page.id === playingId));
  }, [page, playingId]);
  const [loadingId, setLoadingId] = useState<string>();
  const [playing, setPlaying] = useState(false);
  const [position, setPosition] = useState(0);
  const [duration, setDuration] = useState(0);
  const [volume, setVolume] = useState(() => {
    const saved = Number(localStorage.getItem("localmeet.volume"));
    return Number.isFinite(saved) && saved > 0 && saved <= 1 ? saved : 1;
  });
  const [muted, setMuted] = useState(false);
  useEffect(() => {
    if (audio.current) { audio.current.volume = volume; audio.current.muted = muted; }
    localStorage.setItem("localmeet.volume", String(volume));
  }, [volume, muted, nowPlaying]);
  const [playError, setPlayError] = useState("");
  const pendingSeek = useRef<number | undefined>(undefined);

  async function reload() {
    setFailure("");
    try {
      const [library, readiness] = await Promise.all([invoke<Recording[]>("recordings"), invoke<ModelReadiness>("model_readiness")]);
      setRecordings(library);
      setModels(readiness);
    } catch (error) {
      setFailure(String(error));
    } finally {
      setLoaded(true);
    }
  }
  useEffect(() => { void reload(); }, []);
  useEffect(() => {
    const timer = window.setInterval(() => {
      invoke<{ phase: string }>("capture_status").then(status => {
        const live = ["selecting_source", "recording", "pausing", "paused", "resuming", "finishing"].includes(status.phase);
        if (wasRecording.current && !live) void reload();
        wasRecording.current = live;
        setRecordingLive(live);
      }).catch(() => {});
    }, 1500);
    return () => window.clearInterval(timer);
  }, []);

  useEffect(() => {
    let cancelled = false;
    setHits([]);
    const view = page.kind === "meetings" ? page.view : "active";
    if (!query.trim() || view === "trash") return;
    const timer = window.setTimeout(() => {
      invoke<TranscriptHit[]>("search_transcripts", { query, collection: null, archived: view === "archive" })
        .then(results => { if (!cancelled) setHits(results); }).catch(() => {});
    }, 250);
    return () => { cancelled = true; window.clearTimeout(timer); };
  }, [query, page]);

  async function play(recording: Recording, startUs?: number) {
    setPlayError("");
    const element = audio.current;
    if (!element) return;
    if (nowPlaying?.recording.id === recording.id) {
      if (startUs !== undefined) element.currentTime = startUs / 1_000_000;
      void element.play();
      return;
    }
    setLoadingId(recording.id);
    try {
      const path = await invoke<string>("meeting_audio", { id: recording.id });
      pendingSeek.current = startUs;
      setPosition(startUs ? startUs / 1_000_000 : 0);
      setDuration((recording.durationUs ?? 0) / 1_000_000);
      setNowPlaying({ recording, src: convertFileSrc(path) });
    } catch (error) {
      setPlayError(String(error));
      setNowPlaying(undefined);
    } finally {
      setLoadingId(undefined);
    }
  }
  function toggle() {
    const element = audio.current;
    if (!element) return;
    if (element.paused) void element.play(); else element.pause();
  }
  const player: PlayerApi = { play: (recording, startUs) => void play(recording, startUs), toggle, currentId: nowPlaying?.recording.id, playing, loadingId };

  async function ask() {
    const requested = query.trim();
    setAnswerBusy(true);
    setAnswer(undefined);
    try {
      const result = await invoke<LibraryAnswer>("ask_library", { question: requested, collection: null, archived: page.kind === "meetings" && page.view === "archive" });
      setAnswer({ query: requested, result });
    } catch (error) {
      setAnswer({ query: requested, error: String(error) });
    } finally {
      setAnswerBusy(false);
    }
  }

  async function browseImport() {
    try {
      const path = await invoke<string | null>("choose_import_file");
      if (path) setImporting(current => current && { ...current, path, error: "" });
    } catch (error) {
      setImporting(current => current && { ...current, error: String(error) });
    }
  }

  async function importMedia(event: React.FormEvent) {
    event.preventDefault();
    if (!importing) return;
    setImporting({ ...importing, busy: true, error: "" });
    try {
      const id = await invoke<string>("import_recording", { source: importing.path.trim() });
      setImporting(undefined);
      await reload();
      setPage({ kind: "meeting", id });
    } catch (error) {
      setImporting({ ...importing, busy: false, error: String(error) });
    }
  }

  const active = recordings.filter(recording => !recording.trashed && !recording.archived);
  const collections = [...new Set(active.flatMap(recording => recording.collections))].sort();
  const view = page.kind === "meetings" ? page.view : "active";
  const scoped = recordings.filter(recording => view === "trash" ? recording.trashed : !recording.trashed && (view === "archive" ? recording.archived : !recording.archived))
    .filter(recording => page.kind !== "meetings" || !page.collection || recording.collections.includes(page.collection));
  const pattern = query.trim().toLowerCase();
  const transcriptMatches = new Set(hits.map(hit => hit.recordingId));
  if (answer?.query === query.trim()) answer.result?.evidence.forEach(hit => transcriptMatches.add(hit.recordingId));
  // A question ("What was the problem with Salesforce?") rarely matches as a whole phrase; match its meaningful words.
  const words = pattern.split(/[^\p{L}\p{N}]+/u).filter(word => word.length >= 4 && !STOP_WORDS.has(word));
  const matchesText = (text: string) => text.includes(pattern) || (words.length > 1 && words.some(word => text.includes(word)));
  const visible = scoped.filter(recording => !pattern || matchesText(recording.title.toLowerCase())
    || matchesText((recording.summary ?? "").toLowerCase())
    || [...recording.tags, ...recording.collections].some(name => name.toLowerCase().includes(pattern))
    || transcriptMatches.has(recording.id));
  const groups: [string, Recording[]][] = [];
  for (const recording of visible) {
    const label = dayGroup(recording.createdMs);
    const group = groups.find(([name]) => name === label);
    if (group) group[1].push(recording); else groups.push([label, [recording]]);
  }
  const detail = page.kind === "meeting" ? recordings.find(recording => recording.id === page.id) : undefined;
  const title = page.kind === "meetings" ? (page.collection ?? { active: "All Meetings", archive: "Archive", trash: "Trash" }[page.view])
    : page.kind === "record" ? "New Recording" : page.kind === "settings" ? "Settings" : detail?.title ?? "Meeting";

  const nav = (target: Page, label: string, icon: React.ReactNode, count?: number) => {
    const on = JSON.stringify(target) === JSON.stringify(page.kind === "meeting" ? { kind: "meetings", view: "active" } : page);
    return <button className={on ? "nav active" : "nav"} aria-current={on ? "page" : undefined} onClick={() => { setPage(target); setAnswer(undefined); }}>
      {icon}<span>{label}</span>{count !== undefined && <span className="count">{count}</span>}
    </button>;
  };

  return (
    <div className="shell">
      <aside className="sidebar" data-tauri-drag-region>
        <div className="wordmark" data-tauri-drag-region>
          <AudioLines size={23} strokeWidth={2.5} aria-hidden="true" /> LocalMeet
        </div>
        <button className={recordingLive ? "record-button live" : "record-button"} onClick={() => setPage({ kind: "record" })}>
          <span className="dot" /> {recordingLive ? "Recording…" : "New Recording"}
        </button>
        <div className="sidebar-section">
          <div className="sidebar-label">Library</div>
          {nav({ kind: "meetings", view: "active" }, "All Meetings", <AudioLines size={16} />, loaded ? active.length : undefined)}
          {nav({ kind: "meetings", view: "archive" }, "Archive", <Archive size={16} />)}
          {nav({ kind: "meetings", view: "trash" }, "Trash", <Trash2 size={16} />)}
        </div>
        {collections.length > 0 && <div className="sidebar-section">
          <div className="sidebar-label">Collections</div>
          {collections.map(name => <div key={name}>{nav({ kind: "meetings", view: "active", collection: name }, name, <Folder size={16} />,
            active.filter(recording => recording.collections.includes(name)).length)}</div>)}
        </div>}
        <div className="sidebar-footer">
          {nav({ kind: "settings" }, "Settings", <SettingsIcon size={16} />)}
          <AppearancePicker />
          <div className="privacy"><Lock size={11} /> Recordings stored locally</div>
        </div>
      </aside>

      <main className="content">
        <div className={scrolled ? "toolbar scrolled" : "toolbar"} data-tauri-drag-region>
          <h1 data-tauri-drag-region className={page.kind === "record" || page.kind === "settings" ? "always" : ""}>{page.kind === "meeting" ? detail?.title ?? "" : title}</h1>
          <span className="spacer" data-tauri-drag-region />
          {page.kind === "meetings" && <>
            <label className="search-field"><Search size={14} />
              <input placeholder="Search meetings" value={query} onChange={event => setQuery(event.target.value)} aria-label="Search meetings and transcripts"
                onKeyDown={event => { if (event.key === "Enter" && query.trim() && !answerBusy && models?.bge && models?.analysis) void ask(); }} />
              {query && <button className="icon-btn" style={{ width: 18, height: 18 }} aria-label="Clear search" onClick={() => setQuery("")}><X size={12} /></button>}
            </label>
            <button className="icon-btn" title="Import audio or video" aria-label="Import audio or video" onClick={() => setImporting({ path: "", busy: false, error: "" })}><Plus size={18} /></button>
          </>}
        </div>

        <div className="scroll" onScroll={event => setScrolled(event.currentTarget.scrollTop > 4)}>
          {failure && <div className="notice error" role="alert"><CircleAlert size={15} /> {failure}</div>}

          {page.kind === "meetings" && <>
            <div className="page-title"><h2>{title}</h2>{loaded && <span>{visible.length} {visible.length === 1 ? "meeting" : "meetings"}</span>}</div>
            {pattern && view !== "trash" && <div className="ask-card">
              <header><Sparkles size={16} /> Ask your meetings
                <span className="spacer" style={{ flex: 1 }} />
                <button className="btn accent" disabled={answerBusy || !models?.bge || !models?.analysis} onClick={() => void ask()}>
                  {answerBusy ? <><Loader2 size={13} className="spin" /> Thinking…</> : "Ask"}
                </button>
              </header>
              {!answer && <p className="faint">Ask a question like “What did the client want by Friday?” — answered offline with cited moments.</p>}
              {answer?.query === query.trim() && answer.error && <div className="notice error">{answer.error}</div>}
              {answer?.query === query.trim() && answer.result && <>
                <p className="selectable">{answer.result.answer}</p>
                {answer.result.evidence.map((hit, index) => <button className="hit" key={index} onClick={() => setPage({ kind: "meeting", id: hit.recordingId, startUs: hit.startUs })}>
                  <strong>{hit.title} · {clock(hit.startUs)}</strong><span>{hit.text}</span></button>)}
              </>}
              {hits.length > 0 && <>
                <div className="faint" style={{ margin: "8px 0 2px" }}>Mentioned in transcripts</div>
                {hits.slice(0, 6).map((hit, index) => <button className="hit" key={index} onClick={() => setPage({ kind: "meeting", id: hit.recordingId, startUs: hit.startUs })}>
                  <strong>{hit.title} · {clock(hit.startUs)}</strong><span>{hit.excerpt}</span></button>)}
              </>}
            </div>}
            {!loaded ? <div className="empty"><Loader2 className="spin" /></div> : visible.length === 0 ? (
              <div className="empty">
                {pattern ? <Search size={36} /> : view === "trash" ? <Trash2 size={36} /> : view === "archive" ? <Archive size={36} /> :
                  <div className="wave-art" aria-hidden="true">
                    {[6,12,20,10,26,40,19,32,56,74,34,48,22,44,60,24,14,30,18,8,5].map((height, i) =>
                      <i key={i} style={{ height }} />)}
                  </div>}
                <h3>{pattern ? "No matching meetings" : view === "trash" ? "Trash is empty" : view === "archive" ? "No archived meetings" : "No meetings yet"}</h3>
                {!pattern && view === "active" && <><p>Record a call to transcribe it locally and choose a summary provider.</p>
                  <button className="btn accent large" onClick={() => setPage({ kind: "record" })}>New Recording</button></>}
              </div>
            ) : groups.map(([label, rows]) => <section key={label}>
              <div className="group-label">{label}</div>
              <div className="list">
                {rows.map(recording => <MeetingRow key={recording.id} recording={recording} player={player} open={() => setPage({ kind: "meeting", id: recording.id })}
                  trash={() => void changeVisibility(recording, "trash")}
                  archive={() => void changeVisibility(recording, recording.archived ? "unarchive" : "archive")} restore={() => void changeVisibility(recording, "restore")}
                  remove={() => setConfirmDelete(recording)}
                  menu={(x, y) => setRowMenu({ recording, x, y })} />)}
              </div>
            </section>)}
          </>}

          {page.kind === "meeting" && (detail
            ? <Meeting key={detail.id} recording={detail} focusStart={page.startUs} player={player} models={models}
                back={() => setPage({ kind: "meetings", view: detail.trashed ? "trash" : detail.archived ? "archive" : "active" })}
                changed={() => void reload()} />
            : loaded && <div className="empty"><h3>Meeting not found</h3><button className="btn" onClick={() => setPage({ kind: "meetings", view: "active" })}>Back to meetings</button></div>)}

          {page.kind === "record" && <Studio openMeeting={(id) => { void reload().then(() => setPage(id ? { kind: "meeting", id } : { kind: "meetings", view: "active" })); }} />}
          {page.kind === "settings" && <Settings changed={() => void reload()} />}
        </div>

        {(nowPlaying || loadingId || playError) && compact && !playError && <div className="mini-pill" role="region" aria-label="Now playing">
          <button className="mini-play small" aria-label={playing ? "Pause" : "Play"} disabled={!nowPlaying} onClick={toggle}>
            {loadingId ? <Loader2 size={14} className="spin" /> : playing ? <Pause size={14} fill="currentColor" /> : <Play size={14} fill="currentColor" style={{ marginLeft: 1 }} />}
          </button>
          <span className="mini-pill-title" onClick={() => nowPlaying && setPage({ kind: "meeting", id: nowPlaying.recording.id })}>
            <strong>{nowPlaying?.recording.title ?? "Preparing audio…"}</strong>
            <span>{clock(position * 1_000_000)} / {clock(duration * 1_000_000)}</span>
            <i style={{ width: `${duration ? Math.min(100, position / duration * 100) : 0}%` }} />
          </span>
          <button className="icon-btn" aria-label="Expand player" onClick={() => setCompact(false)}><Maximize2 size={14} /></button>
        </div>}
        {(nowPlaying || loadingId || playError) && (!compact || playError) && <div className="mini-player" role="region" aria-label="Now playing">
          <div className="mini-controls">
            <button className="icon-btn" aria-label="Back 15 seconds" disabled={!nowPlaying} onClick={() => { if (audio.current) audio.current.currentTime = Math.max(0, audio.current.currentTime - 15); }}><RotateCcw size={16} /></button>
            <button className="mini-play" aria-label={playing ? "Pause" : "Play"} disabled={!nowPlaying} onClick={toggle}>
              {loadingId ? <Loader2 size={17} className="spin" /> : playing ? <Pause size={17} fill="currentColor" /> : <Play size={17} fill="currentColor" style={{ marginLeft: 2 }} />}
            </button>
            <button className="icon-btn" aria-label="Forward 15 seconds" disabled={!nowPlaying} onClick={() => { if (audio.current) audio.current.currentTime += 15; }}><RotateCw size={16} /></button>
          </div>
          <div className="mini-info">
            {playError ? <span className="mini-status" style={{ color: "var(--red)" }}>{playError}</span> : loadingId && !nowPlaying ? <span className="mini-status">Preparing audio… (first play of a meeting takes a moment)</span> : nowPlaying && <>
              <strong onClick={() => setPage({ kind: "meeting", id: nowPlaying.recording.id })}>{nowPlaying.recording.title}</strong>
              <div className="mini-track">
                <span>{clock(position * 1_000_000)}</span>
                <input type="range" min={0} max={duration || 1} step={0.1} value={Math.min(position, duration || 1)} aria-label="Playback position"
                  onChange={event => { if (audio.current) audio.current.currentTime = Number(event.target.value); setPosition(Number(event.target.value)); }} />
                <span>{clock(duration * 1_000_000)}</span>
              </div>
            </>}
          </div>
          <div className="mini-volume">
            <button className="icon-btn" aria-label={muted ? "Unmute" : "Mute"} onClick={() => setMuted(!muted)}>
              {muted || volume === 0 ? <VolumeX size={16} /> : volume < 0.5 ? <Volume1 size={16} /> : <Volume2 size={16} />}
            </button>
            <input type="range" min={0} max={1} step={0.05} value={muted ? 0 : volume} aria-label="Volume"
              onChange={event => { setVolume(Number(event.target.value)); setMuted(false); }} />
          </div>
          <button className="icon-btn" aria-label="Minimize player" onClick={() => setCompact(true)}><Minimize2 size={16} /></button>
          <button className="icon-btn" aria-label="Close player" onClick={() => { audio.current?.pause(); setNowPlaying(undefined); setPlayError(""); }}><X size={16} /></button>
        </div>}
        <audio ref={audio} src={nowPlaying?.src} preload="auto"
          onLoadedMetadata={event => {
            const element = event.currentTarget;
            if (Number.isFinite(element.duration)) setDuration(element.duration);
            if (pendingSeek.current !== undefined) element.currentTime = pendingSeek.current / 1_000_000;
            pendingSeek.current = undefined;
            void element.play().catch(() => {});
          }}
          onTimeUpdate={event => setPosition(event.currentTarget.currentTime)}
          onPlay={() => setPlaying(true)} onPause={() => setPlaying(false)} onEnded={() => setPlaying(false)}
          onError={() => { if (nowPlaying) setPlayError("This meeting's audio could not be played."); }} />
      </main>

      {rowMenu && <div className="sheet-backdrop" style={{ background: "transparent" }} onClick={() => setRowMenu(undefined)} onContextMenu={event => { event.preventDefault(); setRowMenu(undefined); }}>
        <div className="menu-pop" style={{ position: "fixed", left: rowMenu.x, top: rowMenu.y }} onClick={event => event.stopPropagation()}>
          {!rowMenu.recording.trashed ? <>
            <button onClick={() => { const recording = rowMenu.recording; setRowMenu(undefined); player.play(recording); }}><Play size={14} /> Play</button>
            <button onClick={() => { const id = rowMenu.recording.id; setRowMenu(undefined); setPage({ kind: "meeting", id }); }}><AudioLines size={14} /> Open</button>
            <hr />
            <button onClick={() => void changeVisibility(rowMenu.recording, rowMenu.recording.archived ? "unarchive" : "archive")}><Archive size={14} /> {rowMenu.recording.archived ? "Unarchive" : "Archive"}</button>
            <button onClick={() => void changeVisibility(rowMenu.recording, "trash")}><Trash2 size={14} /> Move to Trash</button>
          </> : <>
            <button onClick={() => void changeVisibility(rowMenu.recording, "restore")}><Undo2 size={14} /> Restore</button>
            <button onClick={() => { const recording = rowMenu.recording; setRowMenu(undefined); setConfirmDelete(recording); }}><Trash2 size={14} /> Delete permanently…</button>
          </>}
        </div>
      </div>}

      {confirmDelete && <div className="sheet-backdrop" onClick={() => setConfirmDelete(undefined)}>
        <div className="sheet" onClick={event => event.stopPropagation()}>
          <h3>Delete “{confirmDelete.title}” permanently?</h3>
          <p>The recording, transcript and summary are removed from this Mac. Exports and backups are kept. This can’t be undone.</p>
          <div className="sheet-actions">
            <button className="btn" onClick={() => setConfirmDelete(undefined)}>Cancel</button>
            <button className="btn danger solid" onClick={() => { const recording = confirmDelete; setConfirmDelete(undefined); void changeVisibility(recording, "delete"); }}>Delete</button>
          </div>
        </div>
      </div>}

      {importing && <div className="sheet-backdrop" onClick={() => !importing.busy && setImporting(undefined)}>
        <form className="sheet" onClick={event => event.stopPropagation()} onSubmit={event => void importMedia(event)}>
          <h3>Import a meeting</h3>
          <p>Add an existing recording (MP4, MOV, M4A, MP3 or WAV). The original file is copied into your library.</p>
          <label className="field">File
            <div className="path-pick">
              <input className="text-input" value={importing.path} placeholder="Choose a file, or paste its path"
                onChange={event => setImporting({ ...importing, path: event.target.value })} disabled={importing.busy} />
              <button type="button" className="btn" autoFocus disabled={importing.busy} onClick={() => void browseImport()}>Browse…</button>
            </div>
          </label>
          {importing.error && <div className="notice error">{importing.error}</div>}
          <div className="sheet-actions">
            <button type="button" className="btn" disabled={importing.busy} onClick={() => setImporting(undefined)}>Cancel</button>
            <button className="btn accent" disabled={importing.busy || !importing.path.trim()}>{importing.busy ? "Importing…" : "Import"}</button>
          </div>
        </form>
      </div>}
    </div>
  );
}

function MeetingRow({ recording, player, open, trash, archive, restore, remove, menu }: {
  recording: Recording; player: PlayerApi; open: () => void; trash: () => void; archive: () => void; restore: () => void; remove: () => void; menu: (x: number, y: number) => void;
}) {
  const current = player.currentId === recording.id;
  const loading = player.loadingId === recording.id;
  const playable = !recording.trashed && recording.tracks > 0 && recording.audioSources.length > 0;
  return <div className={current ? "meeting-row current" : "meeting-row"} onContextMenu={event => { event.preventDefault(); menu(event.clientX, event.clientY); }}>
    <button className="play-circle" disabled={!playable || (!!player.loadingId && !loading)} aria-label={current && player.playing ? `Pause ${recording.title}` : `Play ${recording.title}`}
      onClick={() => current ? player.toggle() : player.play(recording)}>
      {loading ? <Loader2 size={15} className="spin" /> : current && player.playing ? <Pause size={14} fill="currentColor" /> : <Play size={14} fill="currentColor" style={{ marginLeft: 2 }} />}
    </button>
    <div className="meeting-main" onClick={open} role="button" tabIndex={0} onKeyDown={event => { if (event.key === "Enter") open(); }}>
      <strong>{recording.title}</strong>
      <span className="meeting-meta">{when(recording.createdMs)}{recording.durationUs ? ` · ${length(recording.durationUs)}` : ""}</span>
      <span className="meeting-preview">{recording.summary ?? (recording.hasTranscript ? "Transcript ready — summary not generated yet" : recording.tracks > 0 && recording.audioSources.length === 0 ? "No audio track" : "Not transcribed yet")}</span>
    </div>
    <div className="badges">
      {recording.state === "interrupted" && <span className="badge recovered">Recovered</span>}
      {recording.summary ? <span className="badge summary"><Sparkles size={11} /> Summary</span> : recording.hasTranscript && <span className="badge transcript">Transcript</span>}
    </div>
    <div className="row-actions">
      {recording.trashed ? <>
        <button className="icon-btn" title="Restore" aria-label={`Restore ${recording.title}`} onClick={restore}><Undo2 size={15} /></button>
        <button className="icon-btn danger" title="Delete permanently" aria-label={`Delete ${recording.title} permanently`} onClick={remove}><Trash2 size={15} /></button>
      </> : <>
        <button className="icon-btn" title={recording.archived ? "Unarchive" : "Archive"} aria-label={`${recording.archived ? "Unarchive" : "Archive"} ${recording.title}`} onClick={archive}>
          {recording.archived ? <ArchiveRestore size={15} /> : <Archive size={15} />}</button>
        <button className="icon-btn danger" title="Move to Trash" aria-label={`Move ${recording.title} to Trash`} onClick={trash}><Trash2 size={15} /></button>
      </>}
    </div>
    <svg className="chevron" onClick={open} width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" aria-hidden="true"><path d="m9 18 6-6-6-6" /></svg>
  </div>;
}

createRoot(document.getElementById("root")!).render(<App />);
