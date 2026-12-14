import { invoke } from "@tauri-apps/api/core";
import { ArrowLeft } from "lucide-react";
import { useEffect, useRef, useState } from "react";

type Span = { startUs: number; endUs: number; text: string; speaker?: string | null };
type Analysis = { transcriptId: string; model: string; version: number; items: { kind: string; body: string; evidenceStatus: string; evidence: (Span & { segmentId: number })[] }[] };
type Job = { state: string; wordCount: number | null };
type Document = { id: string; version: number; kind: string; language: string | null; model: string | null; segments: Span[] };

function time(value: number) {
  const seconds = Math.floor(value / 1_000_000);
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
}

export function Transcript({ id, title, hasMedia, imported, audioSources, focusStart, playAt, close, embedded, revisionKey }: { id: string; title: string; hasMedia: boolean; imported?: boolean; audioSources: string[]; focusStart?: number; playAt: (start: number) => void; close: () => void; embedded?: boolean; revisionKey?: number }) {
  const [document, setDocument] = useState<Document | null>();
  const [failure, setFailure] = useState("");
  const [job, setJob] = useState<Job>();
  const [language, setLanguage] = useState("");
  const [multilingual, setMultilingual] = useState(false);
  const [multiAvailable, setMultiAvailable] = useState(false);
  const [source, setSource] = useState<"mic" | "system" | "both">(imported || audioSources.includes("mic") ? "mic" : "system");
  const [available, setAvailable] = useState(false);
  const [starting, setStarting] = useState(false);
  const [analysis, setAnalysis] = useState<Analysis | null>();
  const [analyzing, setAnalyzing] = useState(false);
  const [analysisAvailable, setAnalysisAvailable] = useState(false);
  const [analysisExport, setAnalysisExport] = useState("");
  const [analysisError, setAnalysisError] = useState("");
  const [speakerAvailable, setSpeakerAvailable] = useState(false);
  const [suggesting, setSuggesting] = useState(false);
  const [draft, setDraft] = useState<{ base: string; text: string[]; speakers: (string | null)[] }>();
  const [saving, setSaving] = useState(false);
  const [format, setFormat] = useState("txt");
  const [exported, setExported] = useState("");
  const focusedLine = useRef<HTMLLIElement>(null);
  const revision = document?.version;
  useEffect(() => {
    if (focusStart !== undefined) focusedLine.current?.scrollIntoView({ block: "center" });
  }, [focusStart, revision]);

  useEffect(() => {
    let cancelled = false;
    async function refresh() {
      try {
        const [result, state, configured, analysisView, readiness] = await Promise.all([
          invoke<Document | null>("read_transcript", { id }),
          invoke<Job>("transcription_status", { id, multilingual, source, language: multilingual && language ? language : null }),
          invoke<boolean>("transcription_available"),
          invoke<Analysis | null>("read_meeting_analysis", { id }),
          invoke<{ analysis: boolean; speaker: boolean; multilingual: boolean }>("model_readiness"),
        ]);
        if (!cancelled) {
          setDocument(result);
          setJob(state);
          setAvailable(configured);
          setAnalysis(analysisView);
          setAnalysisAvailable(readiness.analysis);
          setSpeakerAvailable(readiness.speaker);
          setMultiAvailable(readiness.multilingual);
        }
      } catch (error) {
        if (!cancelled) setFailure(String(error));
      }
    }
    void refresh();
    const timer = window.setInterval(() => { void refresh(); }, 1500);
    return () => { cancelled = true; window.clearInterval(timer); };
  }, [id, multilingual, source, language, revisionKey]);

  async function transcribe() {
    setFailure("");
    setStarting(true);
    try {
      setJob(await invoke<Job>("start_transcription", { id, multilingual, source, language: multilingual && language ? language : null }));
    } catch (error) {
      setFailure(String(error));
    } finally {
      setStarting(false);
    }
  }

  async function saveEdit() {
    if (!draft) return;
    setFailure("");
    setSaving(true);
    try {
      const updated = await invoke<Document>("save_transcript_edit", { id, baseRevision: draft.base, texts: draft.text, speakers: draft.speakers });
      setDocument(updated);
      setDraft(undefined);
    } catch (error) {
      setFailure(String(error));
    } finally {
      setSaving(false);
    }
  }

  async function suggestSpeakers() {
    setFailure("");
    setSuggesting(true);
    try {
      setDocument(await invoke<Document>("suggest_speakers", { id }));
    } catch (error) {
      setFailure(String(error));
    } finally {
      setSuggesting(false);
    }
  }

  async function generateAnalysis() {
    setAnalyzing(true);
    setAnalysisError("");
    setAnalysisExport("");
    try {
      setAnalysis(await invoke<Analysis>("generate_meeting_analysis", { id }));
    } catch (error) {
      setAnalysisError(String(error));
    } finally {
      setAnalyzing(false);
    }
  }

  async function exportAnalysis() {
    setAnalysisError("");
    try {
      setAnalysisExport(await invoke<string>("export_meeting_analysis", { id }));
    } catch (error) {
      setAnalysisError(String(error));
    }
  }

  async function exportFile() {
    setFailure("");
    try {
      setExported(await invoke<string>("export_transcript", { id, format }));
    } catch (error) {
      setFailure(String(error));
    }
  }

  return (
    <section className="panel transcript" aria-label="Saved transcript">
      <div className="player-head">
        {!embedded && <><button className="icon-button" onClick={close} aria-label="Back to library"><ArrowLeft size={17} /></button>
        <h2>{title}</h2></>}
        {document && !draft && <button className="secondary edit-transcript" onClick={() => setDraft({
          base: document.id, text: document.segments.map((segment) => segment.text), speakers: document.segments.map(segment => segment.speaker || null),
        })}>Edit transcript</button>}
      </div>
      {failure && <p className="message error" role="alert">{failure}</p>}
      {hasMedia && audioSources.length > 0 && (available || multiAvailable) && !embedded && <div className="transcript-actions">
        <label className="export-format">Speech model<select value={multilingual ? "multilingual" : "english"} disabled={starting || job?.state === "running"}
          onChange={event => { setMultilingual(event.target.value === "multilingual"); setJob(undefined); }}>
          <option value="english" disabled={!available}>English</option><option value="multilingual" disabled={!multiAvailable}>Multilingual</option>
        </select></label>
        {multilingual && <label className="export-format">Language<select value={language} disabled={starting || job?.state === "running"} onChange={event => { setLanguage(event.target.value); setJob(undefined); }}>
          <option value="">Auto-detect</option><option value="es">Spanish</option><option value="ur">Urdu</option><option value="hi">Hindi</option><option value="en">English</option><option value="ar">Arabic</option><option value="fr">French</option><option value="de">German</option><option value="it">Italian</option><option value="pt">Portuguese</option><option value="zh">Chinese</option><option value="ja">Japanese</option><option value="ko">Korean</option><option value="ru">Russian</option>
        </select></label>}
        {!imported && <label className="export-format">Audio source<select value={source} disabled={starting || job?.state === "running"} onChange={event => {
          setSource(event.target.value as "mic" | "system" | "both"); setJob(undefined);
        }}>{audioSources.includes("mic") && <option value="mic">Microphone</option>}{audioSources.includes("system_audio") && <option value="system">System audio</option>}{audioSources.includes("mic") && audioSources.includes("system_audio") && <option value="both">Both</option>}</select></label>}
        {job?.state !== "completed" && <button className="primary" onClick={() => void transcribe()} disabled={starting || job?.state === "running" || (multilingual ? !multiAvailable : !available)}>
          {job?.state === "running" ? "Transcribing…" : "Transcribe offline"}
        </button>}
        {job?.state === "cancelled" && <span role="status">Transcription cancelled to prioritize recording.</span>}
        {job?.state === "failed" && <span role="status">Transcription failed. You can retry.</span>}
      </div>}
      {document === undefined ? <p className="message" role="status">Loading transcript…</p> :
        document === null ? <p className="message">{embedded ? "Not transcribed yet. Use Transcribe & Summarize on the Summary tab." : "No transcript has been saved for this recording."}</p> : (
          <>
            <p className="transcript-meta">{document.kind === "edited" ? "Edited transcript" : "Local transcript"} · Revision {document.version}{document.language ? ` · ${document.language.toUpperCase()}` : ""}</p>
            {!draft && <div className="transcript-actions">
              {hasMedia && audioSources.length > 0 && speakerAvailable && !document.segments.some(segment => segment.speaker) &&
                <button className="secondary" disabled={suggesting} onClick={() => void suggestSpeakers()}>{suggesting ? "Suggesting speakers…" : "Suggest speakers offline"}</button>}
              <label className="export-format">Export format
                <select value={format} onChange={(event) => setFormat(event.target.value)}>
                  <option value="txt">Plain text</option><option value="srt">Subtitles (SRT)</option><option value="vtt">Subtitles (VTT)</option>
                </select>
              </label>
              <button className="secondary" onClick={() => void exportFile()}>Export transcript</button>
              {exported && <span className="export-result" role="status">Saved to {exported}
                <button className="btn" style={{ marginLeft: 8 }} onClick={() => void invoke("reveal_export", { path: exported })}>Show in Finder</button></span>}
            </div>}
            {!draft && !embedded && <section className="meeting-analysis" aria-label="Meeting analysis">
              <div className="analysis-head">
                <h3>Meeting analysis</h3>
                <button className="primary" disabled={analyzing || !analysisAvailable || !document.segments.length}
                  onClick={() => void generateAnalysis()}>{analyzing ? "Analyzing offline…" : analysis?.transcriptId === document.id ? "Regenerate analysis" : "Generate analysis offline"}</button>
              </div>
              {analysisError && <p role="alert" className="message error">{analysisError}</p>}
              {!analysisAvailable && <p className="transcript-meta">A local generation model is required.</p>}
              {analysis?.transcriptId === document.id && <>
                <p className="transcript-meta">{analysis.model} · Revision {analysis.version} · Review AI-generated claims against their cited transcript excerpts.</p>
                <button className="secondary" onClick={() => void exportAnalysis()}>Export analysis</button>
                {analysisExport && <p className="export-result" role="status">Saved to {analysisExport}</p>}
                {analysis.items.length === 0 && <p className="message">The model returned no meeting items.</p>}
                {["summary", "decision", "action", "question", "risk"].map(kind => {
                  const entries = analysis.items.filter(item => item.kind === kind);
                  return entries.length > 0 && <div key={kind} className="analysis-group">
                    <h4>{({summary: "Summary", decision: "Decisions", action: "Action items", question: "Open questions", risk: "Risks"})[kind]}</h4>
                    {entries.map((item, index) => <article className="analysis-item" key={index}>
                      <p>{item.body}</p>
                      <details><summary>Transcript evidence · {item.evidence.length} {item.evidence.length === 1 ? "excerpt" : "excerpts"}</summary>
                        {item.evidence.map(evidence => <div className="analysis-evidence" key={evidence.segmentId}>
                          {hasMedia ? <button className="time-link" onClick={() => playAt(evidence.startUs)}>{time(evidence.startUs)}</button> : <time>{time(evidence.startUs)}</time>}
                          <span>{evidence.text}</span></div>)}
                      </details>
                    </article>)}
                  </div>;
                })}
              </>}
            </section>}
            <ol className="transcript-lines">
              {document.segments.map((segment, index) => (
                <li key={index} ref={segment.startUs === focusStart ? focusedLine : undefined} className={segment.startUs === focusStart ? "matched-line" : undefined}>{hasMedia && !draft ? (
                    <button className="time-link" aria-label={`Play at ${time(segment.startUs)}`} onClick={() => playAt(segment.startUs)}>{time(segment.startUs)}</button>
                  ) : <time>{time(segment.startUs)}</time>}
                  {draft ? <div className="speaker-edit"><label>Speaker<input aria-label={`Speaker at ${time(segment.startUs)}`} placeholder="Unassigned" value={draft.speakers[index] ?? ""} onChange={event => {
                    const speakers = [...draft.speakers]; speakers[index] = event.target.value || null; setDraft({ ...draft, speakers });
                  }} /></label><textarea aria-label={`Transcript segment at ${time(segment.startUs)}`} rows={3} value={draft.text[index] ?? ""}
                    onChange={(event) => {
                      const text = [...draft.text];
                      text[index] = event.target.value;
                      setDraft({ ...draft, text });
                    }} /></div> : <div>{segment.speaker && <span className="speaker-label">{segment.speaker}</span>}<p>{segment.text}</p></div>}
                </li>
              ))}
            </ol>
            {draft && <div className="transcript-actions edit-actions">
              <button className="primary" disabled={saving} onClick={() => void saveEdit()}>Save revision</button>
              <button className="secondary" disabled={saving} onClick={() => setDraft(undefined)}>Cancel edit</button>
            </div>}
          </>
        )}
    </section>
  );
}
