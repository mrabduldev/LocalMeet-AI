"""Try the existing local GGUF embedding model in an isolated Ollama instance."""

import hashlib
import json
import math
import os
from pathlib import Path
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

weights = Path(sys.argv[1]).resolve(strict=True)
ollama = shutil.which("ollama")
if not ollama:
    sys.exit("Ollama is unavailable.")
profile = """(version 1)
(allow default)
(deny network*)
(allow network-bind (local ip "localhost:*"))
(allow network-inbound (local ip "localhost:*"))
(allow network-outbound (remote ip "localhost:*"))
"""
with socket.socket() as reservation:
    reservation.bind(("127.0.0.1", 0))
    port = reservation.getsockname()[1]
url = f"http://127.0.0.1:{port}"
sandbox = ["/usr/bin/sandbox-exec", "-p", profile]
requester = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def request(path, data=None):
    body = None if data is None else json.dumps(data).encode()
    call = urllib.request.Request(url + path, data=body, headers={"Content-Type": "application/json"})
    with requester.open(call, timeout=45 if body else 2) as reply:
        return json.load(reply)


with tempfile.TemporaryDirectory(prefix="embedding-probe.", dir=".dev") as temporary:
    root = Path(temporary).resolve()
    models = root / "models"
    models.mkdir()
    config = dict(os.environ, OLLAMA_HOST=f"127.0.0.1:{port}", OLLAMA_MODELS=str(models),
                  OLLAMA_NO_CLOUD="1", OLLAMA_DEBUG="0", HF_HUB_OFFLINE="1")
    with (root / "server.log").open("w+") as log:
        service = subprocess.Popen([*sandbox, ollama, "serve"], env=config, stdout=log, stderr=log)
        try:
            deadline = time.monotonic() + 15
            while time.monotonic() < deadline:
                if service.poll() is not None:
                    break
                try:
                    request("/api/version")
                    break
                except (OSError, urllib.error.URLError):
                    time.sleep(0.2)
            else:
                sys.exit("The isolated model server did not start.")
            if service.poll() is not None:
                log.seek(0)
                sys.exit(log.read())
            model = root / "Modelfile"
            model.write_text(f"FROM {weights}\n")
            created = subprocess.run([*sandbox, ollama, "create", "localmeet-embedding", "-f", model],
                                     env=config, capture_output=True, text=True, timeout=75)
            if created.returncode:
                sys.exit(created.stderr)
            passages = [
                "Represent this sentence for searching relevant passages: What happened after the unexpected shutdown?",
                "The native recorder recovered the two finalized media segments after the process stopped abruptly.",
                "The finance team planned a lunch menu with soup and strawberries.",
                "A new coffee machine arrived outside the conference room.",
            ]
            vectors = request("/api/embed", {
                "model": "localmeet-embedding", "input": passages, "truncate": False, "keep_alive": 0,
            })["embeddings"]
            if len(vectors) != 4 or len(vectors[0]) != 384 or any(
                len(item) != len(vectors[0]) or not all(math.isfinite(value) for value in item)
                for item in vectors
            ):
                sys.exit("Unexpected embedding dimensions or non-finite values.")

            def similarity(left, right):
                return sum(a * b for a, b in zip(left, right)) / math.sqrt(
                    sum(a * a for a in left) * sum(b * b for b in right)
                )

            scores = [similarity(vectors[0], candidate) for candidate in vectors[1:]]
            if scores[0] <= max(scores[1:]):
                sys.exit(f"The relevant passage was not the top match: {scores}")
            log.seek(0)
            if "cloud disabled" not in log.read().lower():
                sys.exit("The model server did not confirm its local-only setting.")
            print(f"Offline embedding fixture: 384 dimensions; cosine scores {scores}; relevant passage ranked first.")
            if len(sys.argv) == 3:
                with weights.open("rb") as source:
                    fingerprint = hashlib.file_digest(source, "sha256").hexdigest()
                Path(sys.argv[2]).write_text(json.dumps({
                    "model": "bge-small-en-v1.5", "fingerprint": fingerprint,
                    "query": vectors[0], "passages": passages[1:], "vectors": vectors[1:],
                }))
        finally:
            service.terminate()
            try:
                service.wait(timeout=8)
            except subprocess.TimeoutExpired:
                service.kill()
                service.wait()
