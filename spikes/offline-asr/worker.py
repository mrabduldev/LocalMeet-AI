"""Real inference worker for the explicit, network-denied bridge spike."""

import json
from pathlib import Path
import sys

MAX_FRAME = 4096


def send(request_id, event, **fields):
    encoded = json.dumps({"version": 1, "id": request_id, "event": event, **fields})
    if len(encoded.encode("utf-8")) + 1 > MAX_FRAME:
        encoded = json.dumps({"version": 1, "id": request_id, "event": "error", "code": "result_too_large"})
    print(encoded, flush=True)


def main():
    if len(sys.argv) != 3:
        sys.exit("Expected a local fixture and model directory.")
    audio, model = (Path(path).resolve(strict=True) for path in sys.argv[1:])
    if not audio.is_file() or not (model / "weights.npz").is_file() or not (model / "config.json").is_file():
        sys.exit("Expected a complete local model and generated audio fixture.")

    while line := sys.stdin.buffer.readline(MAX_FRAME + 1):
        if len(line) > MAX_FRAME or not line.endswith(b"\n"):
            sys.exit(2)
        try:
            request = json.loads(line)
        except (UnicodeDecodeError, json.JSONDecodeError):
            sys.exit(2)
        if not isinstance(request, dict) or type(request.get("id")) is not int:
            sys.exit(2)
        request_id = request["id"]
        if request.get("version") != 1:
            send(request_id, "error", code="unsupported_version")
        elif request.get("method") == "hello":
            send(request_id, "ready", capabilities=["offline_asr"])
        elif request.get("method") == "transcribe":
            try:
                import mlx_whisper

                result = mlx_whisper.transcribe(
                    str(audio), path_or_hf_repo=str(model), language="en",
                    temperature=0.0, word_timestamps=True,
                )
                timed_words = [
                    {"word": entry["word"], "start": entry["start"], "end": entry["end"]}
                    for segment in result["segments"] for entry in segment.get("words", [])
                ]
                send(request_id, "transcribed", text=result["text"], words=timed_words)
            except Exception as error:
                print(f"ASR failed: {type(error).__name__}", file=sys.stderr, flush=True)
                send(request_id, "error", code="inference_failed")
        else:
            send(request_id, "error", code="invalid_request")


if __name__ == "__main__":
    main()
