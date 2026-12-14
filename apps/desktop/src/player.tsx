import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { Bookmark, CircleAlert, Loader2 } from "lucide-react";
import { useEffect, useRef, useState } from "react";

type Marker = { positionUs: number; label: string };

function time(value: number) {
  const seconds = Math.max(0, Math.floor(value / 1_000_000));
  const hours = Math.floor(seconds / 3600);
  const rest = `${String(Math.floor(seconds / 60) % 60).padStart(hours ? 2 : 1, "0")}:${String(seconds % 60).padStart(2, "0")}`;
  return hours ? `${hours}:${rest}` : rest;
}

/** The meeting's screen/camera as one continuous video, with bookmarks. */
export function Player({ id, startUs }: { id: string; title?: string; startUs?: number; close?: () => void }) {
  const [src, setSrc] = useState<string>();
  const [error, setError] = useState("");
  const [markers, setMarkers] = useState<Marker[]>([]);
  const [label, setLabel] = useState("");
  const [markerError, setMarkerError] = useState("");
  const video = useRef<HTMLVideoElement>(null);

  useEffect(() => {
    let cancelled = false;
    setSrc(undefined);
    setError("");
    invoke<Marker[]>("read_markers", { id }).then(items => { if (!cancelled) setMarkers(items); }).catch(() => {});
    invoke<string>("meeting_video", { id })
      .then(path => { if (!cancelled) setSrc(convertFileSrc(path)); })
      .catch(failure => { if (!cancelled) setError(String(failure)); });
    return () => { cancelled = true; };
  }, [id]);

  function jump(positionUs: number) {
    const element = video.current;
    if (!element) return;
    element.currentTime = positionUs / 1_000_000;
    void element.play().catch(() => {});
  }

  async function bookmark() {
    setMarkerError("");
    try {
      const positionUs = Math.round((video.current?.currentTime ?? 0) * 1_000_000);
      setMarkers(await invoke<Marker[]>("add_saved_marker", { id, marker: { positionUs, label: label.trim() || `Bookmark ${markers.length + 1}` } }));
      setLabel("");
    } catch (failure) {
      setMarkerError(String(failure));
    }
  }

  return <section className="player" aria-label="Meeting video">
    {error ? <div className="notice error" role="alert"><CircleAlert size={15} /> {error}</div>
      : !src ? <div className="hero" style={{ padding: "48px 24px" }}><Loader2 size={26} className="spin" /><p>Preparing the video… the first time takes a moment.</p></div>
        : <div className="media"><video ref={video} controls playsInline preload="metadata" aria-label="Meeting video" src={src}
            onLoadedMetadata={event => { if (startUs !== undefined) event.currentTarget.currentTime = startUs / 1_000_000; }} /></div>}
    {src && <>
      <div className="marker-controls">
        <input value={label} placeholder="Bookmark label (optional)" maxLength={100} onChange={event => setLabel(event.target.value)}
          onKeyDown={event => { if (event.key === "Enter") void bookmark(); }} />
        <button className="btn" onClick={() => void bookmark()}><Bookmark size={13} /> Bookmark this moment</button>
      </div>
      {markerError && <div className="notice error" role="alert">{markerError}</div>}
      {markers.length > 0 && <div className="cites">
        {markers.map((marker, index) => <button className="cite" key={index} onClick={() => jump(marker.positionUs)}>{time(marker.positionUs)} · {marker.label}</button>)}
      </div>}
    </>}
  </section>;
}
