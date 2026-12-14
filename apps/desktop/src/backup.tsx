import { invoke } from "@tauri-apps/api/core";
import { useState } from "react";

type Report = { path: string; recordings: number; files: number };

export function Backup() {
  const [operation, setOperation] = useState<"backup" | "restore">();
  const [source, setSource] = useState("");
  const [report, setReport] = useState<{ operation: "backup" | "restore"; result: Report }>();
  const [error, setError] = useState("");

  async function run(action: "backup" | "restore") {
    setOperation(action);
    setReport(undefined);
    setError("");
    try {
      const result = await invoke<Report>("backup_library", { restoreFrom: action === "restore" ? source.trim() : null });
      setReport({ operation: action, result });
    } catch (failure) {
      setError(String(failure));
    } finally {
      setOperation(undefined);
    }
  }

  return <section className="panel backup-panel" aria-label="Backup and restore">
    <article className="gate">
      <h2>Create a local backup</h2>
      <p className="evidence">Copy the library catalog, transcript revisions, analysis and committed media into a verified portable folder.</p>
      <button className="primary" disabled={!!operation} onClick={() => void run("backup")}>{operation === "backup" ? "Verifying backup…" : "Create backup"}</button>
    </article>
    <article className="gate">
      <h2>Restore a backup</h2>
      <p className="evidence">Restore into a separate library folder. Your current library stays available.</p>
      <label className="backup-source">Backup folder path
        <input value={source} onChange={event => setSource(event.target.value)} placeholder="/path/to/LocalMeet-backup" disabled={!!operation} />
      </label>
      <button className="secondary" disabled={!source.trim() || !!operation} onClick={() => void run("restore")}>{operation === "restore" ? "Verifying restore…" : "Restore to new folder"}</button>
    </article>
    {error && <p className="message error" role="alert">{error}</p>}
    {report && <article className="gate" role="status">
      <h2>{report.operation === "backup" ? "Backup verified" : "Restored library verified"}</h2>
      <p>{report.result.recordings} {report.result.recordings === 1 ? "recording" : "recordings"} · {report.result.files} media and manifest files</p>
      <p className="backup-path">{report.result.path}</p>
      {report.operation === "restore" && <p className="evidence">The restored library database and its media are inside this folder.</p>}
    </article>}
  </section>;
}
