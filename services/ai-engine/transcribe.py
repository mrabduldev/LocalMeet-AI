"""Generate one immutable transcript payload using the development local ASR runtime."""

import hashlib
import importlib.util
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import threading

MODEL = "mlx-community/distil-whisper-large-v3"
REVISION = "e1c3c155644be59f8b477c0186719442f7e3fbb0"
PINNED_FILES = {
    "config.json": "ee36db379cd5a9aec87c890dc87199e48affac2a5d8f077e1f2b98068a95afd7",
    "weights.npz": "dacfaf0b80d75c8b217a77a1e1da49d935a17a7581618f4811bd1e94aa7a92d5",
}


def terminate_with_parent():
    os.read(0, 1)
    if os.getpid() == os.getpgrp():
        os.killpg(os.getpgrp(), signal.SIGTERM)
    os._exit(4)


def without_loops(tokens, words=()):
    """Indexes of tokens to keep once Whisper's decoding loops ("x y x y x y ...") are cut to one copy.

    A phrase of 2-8 words repeated 3+ times in a row, or one word repeated 5+ times, is a loop;
    shorter repeats ("no, no, no") are real speech and are kept.
    """
    keep, i = [], 0
    while i < len(tokens):
        cut = None
        for size in range(1, 9):
            phrase = tokens[i:i + size]
            if len(phrase) < size:
                break
            copies = 1
            while tokens[i + copies * size:i + (copies + 1) * size] == phrase:
                copies += 1
            # A duplicated tail can be squeezed into the last fraction of
            # a second. Require timing evidence before removing a second copy.
            if words and size >= 4 and copies == 2 and i + 2 * size == len(tokens):
                tail = words[i + size:]
                collapsed = sum(w["startUs"] == w["endUs"] for w in tail)
                if collapsed * 4 >= size * 3 and tail[-1]["endUs"] - tail[0]["startUs"] <= 500_000:
                    cut = (size, copies)
                    break
            if copies >= (5 if size == 1 else 3):
                cut = (size, copies)
                break
        if cut:
            keep.extend(range(i, i + cut[0]))
            i += cut[0] * cut[1]
        else:
            keep.append(i)
            i += 1
    return keep


def build_segment(segment, speaker):
    text = segment["text"].strip()
    if not text:
        return None
    # Whisper loops on noise after a call ends ("no, no, no, ..."): drop likely-silent, highly repetitive windows.
    if segment.get("no_speech_prob", 0) > 0.5 and segment.get("compression_ratio", 0) > 2.4:
        return None
    words = [{
        "startUs": round(word["start"] * 1_000_000),
        "endUs": round(word["end"] * 1_000_000),
        "text": word["word"].strip(),
    } for word in segment.get("words", []) if word["word"].strip()]
    # Whisper can omit words from the timing data. Only cut when the same
    # indexes describe both streams, so untimed speech cannot disappear.
    tokens = text.split()

    def normalize(token):
        return token.strip(".,!?،۔؟").casefold() or token

    normalized = [normalize(token) for token in tokens]
    if not words or normalized == [normalize(word["text"]) for word in words]:
        kept = without_loops(normalized, words)
        if len(kept) < len(tokens):
            text = " ".join(tokens[index] for index in kept)
            if words:
                words = [words[index] for index in kept]
    start = min([round(segment["start"] * 1_000_000)] + [word["startUs"] for word in words])
    end = max([round(segment["end"] * 1_000_000)] + [word["endUs"] for word in words])
    built = {"startUs": start, "endUs": end, "text": text, "words": words}
    if speaker:
        built["speaker"] = speaker
    return built


SILENT_PEAK_DB = -38.0
SILENT_RMS_DB = -60.0


def loudness(path):
    """Returns a function giving (peak dBFS, RMS dBFS) of the 16 kHz mono WAV between two times in microseconds."""
    import wave
    import numpy as np
    with wave.open(str(path)) as handle:
        rate = handle.getframerate()
        samples = np.frombuffer(handle.readframes(handle.getnframes()), dtype=np.int16).astype(np.float32) / 32768

    def level(start_us, end_us):
        window = samples[max(0, start_us * rate // 1_000_000):max(0, end_us * rate // 1_000_000)]
        if not window.size:
            return -120.0, -120.0
        peak = float(np.max(np.abs(window)))
        rms = float(np.sqrt(np.mean(window ** 2)))
        return 20 * np.log10(peak + 1e-9), 20 * np.log10(rms + 1e-9)
    return level


def silent(level):
    peak, rms = level
    return peak < SILENT_PEAK_DB or rms < SILENT_RMS_DB


ECHO_SLACK_US = 1_500_000


def is_echo(segment, others):
    """True when a microphone segment repeats what the meeting audio said at about the same time:
    the microphone picked up the speakers. Speech of your own over theirs keeps its own words."""
    nearby = [other for other in others
              if other["startUs"] - ECHO_SLACK_US <= segment["endUs"] and segment["startUs"] <= other["endUs"] + ECHO_SLACK_US]
    if not nearby:
        return False
    def words(text):
        return [word for word in (part.strip(".,!?;:\"'()").lower() for part in text.split()) if word]
    mine = words(segment["text"])
    if not mine:
        return True
    # Short replies ("Yeah.", "Thank you.") share words with the other side by chance; keep them.
    if len(mine) < 3:
        return False
    heard = set(words(" ".join(other["text"] for other in nearby)))
    return sum(word in heard for word in mine) / len(mine) >= 0.6


def main():
    run, model, scratch, stitch_module = map(Path, sys.argv[1:5])
    profile = sys.argv[5] if len(sys.argv) > 5 else "english"
    input_source = sys.argv[6] if len(sys.argv) > 6 else "microphone"
    task = "transcribe"
    if profile == "multilingual":
        # Whisper Large v3 led the Urdu comparison (December 11, 2026); kept until a dedicated Urdu model is approved.
        model_name = "mlx-community/whisper-large-v3-mlx"
        revision = "49e6aa286ad60c14352c404340ded53710378a11"
        pinned = {"config.json": "34982ce6ae286095000f82ae9583b3431639e8b092bf60c961f203745e6500e3",
                  "weights.npz": "05ff791ce3630fae47e7c51004e9666204d786246ec07cac6110af768099b40d"}
        language = sys.argv[7] if len(sys.argv) > 7 and sys.argv[7] != "auto" else None
        if language == "ur-en":  # Urdu speech written as English text
            language, task = "ur", "translate"
    elif profile == "urdu":
        # Urdu Sukhan v1 (Whisper large-v3-turbo fine-tune, CC BY-NC 4.0), converted to MLX by
        # scripts/install-urdu-sukhan. 16.2% vs 20.5% WER for Large v3 on 100 FLEURS Urdu test clips.
        model_name = "Loudness-ai/urdu-sukhan-asr-v1"
        revision = "f829afb90418c5cf29915f55761485b098a88142"
        pinned = {"config.json": "71056db57d52f8f9ba2823265fff4556c991d206f16a60928944e3d9d7cd98a5",
                  "weights.safetensors": "39bcf38ecd9fe65be627edddc3b8c43a944316d0434130f970fc4887ed0b1a7e"}
        language = "ur"
    elif profile == "english":
        model_name, revision, pinned, language = MODEL, REVISION, PINNED_FILES, "en"
    else:
        raise ValueError("Unknown transcription profile.")

    threading.Thread(target=terminate_with_parent, daemon=True).start()
    for name, expected in pinned.items():
        with (model / name).open("rb") as handle:
            if hashlib.file_digest(handle, "sha256").hexdigest() != expected:
                sys.exit("The local model differs from the configured pinned revision.")
    sys.dont_write_bytecode = True
    spec = importlib.util.spec_from_file_location("stitch_audio", stitch_module)
    stitch = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(stitch)
    audio = scratch / "microphone.wav"
    try:
        imported = run / "import.json"
        if imported.is_file():
            manifest = json.loads(imported.read_text())
            filename = manifest["file"]
            if filename not in ("original.mp4", "original.mov", "original.m4a", "original.mp3", "original.wav"):
                raise ValueError("Invalid imported media path.")
            media = run / filename
            if media.is_symlink() or not media.is_file() or not manifest["hasAudio"]:
                raise ValueError("Invalid imported audio.")
            with media.open("rb") as handle:
                if hashlib.file_digest(handle, "sha256").hexdigest() != manifest["sha256"]:
                    raise ValueError("Imported original failed integrity verification.")
            subprocess.run(["ffmpeg", "-v", "error", "-nostdin", "-xerror", "-n", "-format_whitelist", "mov,mp3,wav",
                            "-i", media, "-map", "0:a:0", "-ac", "1", "-ar", "16000", audio], check=True)
        else:
            epoch, groups = stitch.read_groups(run)
            if input_source == "mixed":
                # Each track is transcribed on its own: mixing doubles the other side's voice when the
                # microphone hears the speakers, and a weak microphone then degrades the whole transcript.
                mic, system = scratch / "mic.wav", scratch / "system.wav"
                try:
                    stitch.stitch(groups, epoch, "microphone", 1, mic, estimate_legacy=True)
                    stitch.stitch(groups, epoch, "system_audio", 2, system, estimate_legacy=True)
                    for source, target in ((mic, audio), (system, scratch / "system-16k.wav")):
                        subprocess.run(["ffmpeg", "-v", "error", "-nostdin", "-xerror", "-n", "-i", source,
                                        "-ac", "1", "-ar", "16000", target], check=True)
                finally:
                    mic.unlink(missing_ok=True)
                    system.unlink(missing_ok=True)
            elif input_source in ("microphone", "system_audio"):
                stitch.stitch(groups, epoch, input_source, stitch.SOURCES[input_source], audio, estimate_legacy=True)
            else:
                raise ValueError("Invalid recording audio source.")
        import mlx_whisper

        def recognise(path, speaker=None):
            level = loudness(path)
            result = mlx_whisper.transcribe(
                str(path), path_or_hf_repo=str(model), language=language, task=task,
                # Greedy first; fall back only when a window fails compression/log-prob checks.
                # Not conditioning on previous text prevents runaway repetition on long meetings.
                temperature=(0.0, 0.2, 0.4, 0.6), word_timestamps=True, condition_on_previous_text=False,
            )
            segments = [segment for segment in map(lambda raw: build_segment(raw, speaker), result["segments"]) if segment]
            # Whisper invents text ("Thank you.") over silence; a track on its own has long quiet stretches.
            return result["language"], [segment for segment in segments if not silent(level(segment["startUs"], segment["endUs"]))]

        if input_source == "mixed":
            system_audio = scratch / "system-16k.wav"
            try:
                mine_language, mine = recognise(audio, "You")
                detected, theirs = recognise(system_audio, "Others")
            finally:
                system_audio.unlink(missing_ok=True)
            segments = theirs + [segment for segment in mine if not is_echo(segment, theirs)]
            if not theirs:
                detected = mine_language
        else:
            detected, segments = recognise(audio)
        if not segments:
            sys.exit("No speech segments were detected.")
        # Whisper can emit overlapping windows out of order. Preserve ties and word timing.
        segments.sort(key=lambda segment: segment["startUs"])
        output = scratch / "transcript.json"
        with output.open("x", encoding="utf-8") as handle:
            json.dump({"language": detected, "model": model_name, "modelRevision": revision, "segments": segments}, handle)
    finally:
        audio.unlink(missing_ok=True)


if __name__ == "__main__":
    main()
