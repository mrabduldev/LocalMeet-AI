"""Protocol fixture for the Rust subprocess spike. Performs no inference."""

import json
import os
import sys
import threading

VERSION = 1
MAX_FRAME = 4096
output_lock = threading.Lock()


def send(request_id: int, event: str, **fields: object) -> None:
    with output_lock:
        print(json.dumps({"version": VERSION, "id": request_id, "event": event, **fields}), flush=True)


def wait_for_cancel(job_id: int, cancelled: threading.Event) -> None:
    cancelled.wait()
    send(job_id, "cancelled")


def main() -> None:
    active: tuple[int, threading.Event, threading.Thread] | None = None
    while frame := sys.stdin.buffer.readline(MAX_FRAME + 1):
        if len(frame) > MAX_FRAME or not frame.endswith(b"\n"):
            sys.exit(2)
        request = json.loads(frame)
        request_id = request["id"]
        if request["version"] != VERSION:
            send(request_id, "error", code="unsupported_version")
            continue

        match request["method"]:
            case "hello":
                print("Worker protocol fixture ready", file=sys.stderr, flush=True)
                send(request_id, "ready", capabilities=["cancellable_fixture"])
            case "start" if active is None:
                cancelled = threading.Event()
                job = threading.Thread(target=wait_for_cancel, args=(request_id, cancelled), daemon=True)
                active = (request_id, cancelled, job)
                job.start()
                send(request_id, "started")
            case "cancel" if active is not None and active[0] == request.get("job_id"):
                _, cancelled, job = active
                cancelled.set()
                job.join()
                active = None
                send(request_id, "cancel_ack")
            case "crash":
                print("Fixture forced exit", file=sys.stderr, flush=True)
                os._exit(23)
            case _:
                send(request_id, "error", code="invalid_request")


if __name__ == "__main__":
    main()
