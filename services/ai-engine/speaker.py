"""Suggest recording-local speaker groups from ASR span audio using WeSpeaker."""
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import threading
import wave

root = Path(sys.argv[1])
payload = json.loads((root / "request.json").read_text())


def watch_parent():
    if not os.read(0, 1):
        os.killpg(os.getpgrp(), signal.SIGKILL)


threading.Thread(target=watch_parent, daemon=True).start()
model = Path(payload["model"])
with model.open("rb") as source:
    if hashlib.file_digest(source, "sha256").hexdigest() != "7bb2f06e9df17cdf1ef14ee8a15ab08ed28e8d0ef5054ee135741560df2ec068":
        raise ValueError("Unexpected speaker model fingerprint.")
import numpy as np
import kaldi_native_fbank as knf
import onnxruntime as ort

run = Path(payload["run"])
audio = root / "audio.wav"
if (run / "import.json").is_file():
    source = Path(payload["source"])
    with source.open("rb") as handle:
        if hashlib.file_digest(handle, "sha256").hexdigest() != payload["sourceSha"]:
            raise ValueError("Imported source does not match its stored digest.")
else:
    spec = importlib.util.spec_from_file_location("stitch_audio", Path(__file__).with_name("stitch_audio.py"))
    stitch = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(stitch)
    epoch, groups = stitch.read_groups(run)
    input_source = payload["inputSource"]
    source = root / "source.wav"
    if input_source == "mixed":
        mic, system = root / "mic.wav", root / "system.wav"
        stitch.stitch(groups, epoch, "microphone", 1, mic, estimate_legacy=True)
        stitch.stitch(groups, epoch, "system_audio", 2, system, estimate_legacy=True)
        subprocess.run(["ffmpeg", "-v", "error", "-nostdin", "-xerror", "-n", "-i", mic, "-i", system,
                        "-filter_complex", "[0:a][1:a]amix=inputs=2:duration=longest:normalize=1",
                        "-ac", "1", "-ar", "16000", source], check=True)
    elif input_source in ("microphone", "system_audio"):
        stitch.stitch(groups, epoch, input_source, stitch.SOURCES[input_source], source, estimate_legacy=True)
    else:
        raise ValueError("Invalid recorded audio source.")
subprocess.run(["ffmpeg", "-v", "error", "-nostdin", "-xerror", "-n",
                "-format_whitelist", "mov,mp3,wav", "-i", source, "-map", "0:a:0", "-ac", "1", "-ar", "16000", audio], check=True)
settings = ort.SessionOptions()
settings.intra_op_num_threads = 2
settings.inter_op_num_threads = 1
session = ort.InferenceSession(str(model), sess_options=settings, providers=["CPUExecutionProvider"])
options = knf.FbankOptions()
options.frame_opts.dither = 0
options.frame_opts.window_type = "hamming"
options.mel_opts.num_bins = 80
options.mel_opts.use_slaney_mel_scale = False


def vector(samples):
    stream = knf.OnlineFbank(options)
    stream.accept_waveform(16000, samples.astype(np.float32).tolist())
    stream.input_finished()
    frames = np.stack([stream.get_frame(i) for i in range(stream.num_frames_ready)])
    frames -= frames.mean(axis=0)
    result = session.run(["embs"], {"feats": frames[np.newaxis].astype(np.float32)})[0][0]
    magnitude = np.linalg.norm(result)
    if not np.isfinite(magnitude) or magnitude <= 0:
        raise ValueError("Invalid speaker embedding.")
    return result / magnitude


vectors = []
with wave.open(str(audio), "rb") as wav:
    for span in payload["segments"]:
        start = max(0, round(span["startUs"] * 0.016))
        end = min(wav.getnframes(), round(span["endUs"] * 0.016))
        # Short or silent spans are left unassigned. Cap inference per span at 6 seconds.
        if end - start < 16000:
            vectors.append(None)
            continue
        if end - start > 96000:
            start += (end - start - 96000) // 2
            end = start + 96000
        wav.setpos(start)
        samples = np.frombuffer(wav.readframes(end - start), dtype="<i2")
        if np.sqrt(np.mean(samples.astype(np.float32) ** 2)) < 50:
            vectors.append(None)
            continue
        vectors.append(vector(samples))

# Deterministic, recording-local centroid matching; no cross-recording voice enrollment.
centroids = []
assignments = []
for embedding in vectors:
    if embedding is None:
        assignments.append(None)
        continue
    similarities = [float(embedding @ (centroid / np.linalg.norm(centroid))) for centroid in centroids]
    if not similarities or max(similarities) < 0.55:
        centroids.append(embedding.copy())
        chosen = len(centroids) - 1
    else:
        chosen = int(np.argmax(similarities))
        centroids[chosen] += embedding
    assignments.append(f"Speaker {chosen + 1}")
(root / "result.json").write_text(json.dumps({"labels": assignments}))
