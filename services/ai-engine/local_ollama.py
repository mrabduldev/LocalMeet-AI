"""Private, cloud-disabled Ollama instance; caller must enforce the loopback-only sandbox."""
from contextlib import contextmanager
import hashlib
import json
import os
import signal
import socket
import subprocess
import threading
import time
import urllib.request


@contextmanager
def local_model(root, weights, ollama, name, expected_sha256=None):
    def watch_parent():
        if not os.read(0, 1):
            os.killpg(os.getpgrp(), signal.SIGKILL)

    threading.Thread(target=watch_parent, daemon=True).start()
    if expected_sha256:
        with weights.open("rb") as model_file:
            if hashlib.file_digest(model_file, "sha256").hexdigest() != expected_sha256:
                raise ValueError("Local model fingerprint differs from the pinned model.")
    with socket.socket() as reservation:
        reservation.bind(("127.0.0.1", 0))
        port = reservation.getsockname()[1]
    url = f"http://127.0.0.1:{port}"
    requester = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    config = dict(os.environ, OLLAMA_HOST=f"127.0.0.1:{port}",
                  OLLAMA_MODELS=str(root / "models"), OLLAMA_NO_CLOUD="1",
                  OLLAMA_DEBUG="0", HF_HUB_OFFLINE="1")
    (root / "models").mkdir()
    model = root / "Modelfile"
    model.write_text("FROM " + json.dumps(str(weights)) + "\n")

    def request(path, data=None, timeout=120):
        body = None if data is None else json.dumps(data).encode()
        call = urllib.request.Request(url + path, data=body, headers={"Content-Type": "application/json"})
        with requester.open(call, timeout=timeout if body else 2) as reply:
            return json.load(reply)

    with (root / "server.log").open("w+") as log:
        service = subprocess.Popen([str(ollama), "serve"], env=config, stdout=log, stderr=log)
        try:
            deadline = time.monotonic() + 60
            while time.monotonic() < deadline and service.poll() is None:
                try:
                    request("/api/version")
                    break
                except OSError:
                    time.sleep(0.2)
            else:
                raise RuntimeError("Local model server unavailable.")
            log.seek(0)
            if "cloud disabled" not in log.read().lower():
                raise RuntimeError("Local-only configuration was not confirmed.")
            subprocess.run([str(ollama), "create", name, "-f", str(model)],
                           check=True, env=config, stdout=log, stderr=log, timeout=180)
            yield request
        finally:
            service.terminate()
            try:
                service.wait(timeout=8)
            except subprocess.TimeoutExpired:
                service.kill()
                service.wait()
