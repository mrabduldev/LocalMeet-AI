"""Run a pinned local Whisper model on a synthetic English fixture."""

import argparse
import hashlib
from importlib.metadata import version
import json
import math
from pathlib import Path
import re
import sys
import time
import wave


def words(text):
    return re.findall(r"[a-z]+", text.lower())


def edit_count(expected, observed):
    previous = list(range(len(observed) + 1))
    for index, word in enumerate(expected, start=1):
        current = [index]
        for position, other in enumerate(observed, start=1):
            current.append(min(previous[position] + 1, current[-1] + 1, previous[position - 1] + (word != other)))
        previous = current
    return previous[-1]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("audio", type=Path)
    parser.add_argument("reference", type=Path)
    parser.add_argument("model", type=Path)
    parser.add_argument("report", type=Path)
    args = parser.parse_args()
    model = args.model.resolve(strict=True)
    fingerprints = {
        "config.json": "452e616242261333a661bc86db762b3720d6cc7e2eccd3d8e19a631871c26dd9",
        "weights.npz": "4627203f0807d6496dda0d200e893b04ff24c98e73aa51c485c06203a0330b17",
    }
    for name, expected in fingerprints.items():
        with (model / name).open("rb") as source:
            if hashlib.file_digest(source, "sha256").hexdigest() != expected:
                sys.exit(f"The pinned benchmark model has different bytes in {name}.")

    import_start = time.monotonic()
    import mlx.core as mx
    import mlx_whisper

    import_elapsed = time.monotonic() - import_start
    with wave.open(str(args.audio), "rb") as audio:
        duration = audio.getnframes() / audio.getframerate()
    start = time.monotonic()
    result = mlx_whisper.transcribe(
        str(args.audio), path_or_hf_repo=str(model), language="en",
        temperature=0.0, word_timestamps=True,
    )
    elapsed = time.monotonic() - start

    reference = words(args.reference.read_text())
    observed = words(result["text"])
    error = edit_count(reference, observed) / len(reference)
    timestamps = [word for segment in result["segments"] for word in segment.get("words", [])]
    timed = all(
        math.isfinite(word["start"]) and math.isfinite(word["end"])
        and 0 <= word["start"] <= word["end"] <= duration + 0.1
        for word in timestamps
    ) and all(next_word["start"] >= word["start"] for word, next_word in zip(timestamps, timestamps[1:]))
    report = {
        "transcript": result["text"].strip(), "referenceWordCount": len(reference),
        "wordErrorRate": error, "timestampedWords": len(timestamps), "validTimestamps": timed,
        "audioSeconds": duration, "importSeconds": import_elapsed, "inferenceSeconds": elapsed,
        "realTimeFactor": elapsed / duration, "mlxPeakAllocatedBytes": mx.get_peak_memory(),
        "packages": {name: version(name) for name in ("mlx", "mlx-whisper", "huggingface-hub")},
    }
    args.report.write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report, indent=2))
    if not (error <= 0.25 and timed and len(timestamps) >= len(reference) * 0.75):
        sys.exit("Synthetic fixture failed its transcript or timestamp check.")
    transcript = {
        "language": result["language"],
        "model": "mlx-community/whisper-tiny.en-mlx",
        "modelRevision": "5f4dafbb28e62a53c1b10426ff7eed36ca733bf7",
        "segments": [
            {
                "startUs": round(segment["start"] * 1_000_000),
                "endUs": round(segment["end"] * 1_000_000),
                "text": segment["text"].strip(),
                "words": [
                    {"startUs": round(word["start"] * 1_000_000), "endUs": round(word["end"] * 1_000_000), "text": word["word"].strip()}
                    for word in segment.get("words", [])
                ],
            }
            for segment in result["segments"]
        ],
    }
    args.report.with_name("transcript.json").write_text(json.dumps(transcript, indent=2) + "\n")


if __name__ == "__main__":
    main()
