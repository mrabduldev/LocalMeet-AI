"""Answer a library question against bounded, retrieved transcript evidence."""
import json
from pathlib import Path
import sys
from local_ollama import local_model

root, weights, ollama = map(Path, sys.argv[1:])
payload = json.loads((root / "request.json").read_text())
fingerprint = "65b8fcd92af6b4fefa935c625d1ac27ea29dcb6ee14589c55a8f115ceaaa1423"
schema = {
    "type": "object",
    "properties": {
        "status": {"type": "string", "enum": ["answered", "insufficient"]},
        "answer": {"type": "string", "maxLength": 600},
        "evidence": {"type": "array", "minItems": 1, "maxItems": 4, "items": {"type": "integer", "enum": [0] + [entry["id"] for entry in payload["passages"]]}},
    },
    "required": ["status", "answer", "evidence"], "additionalProperties": False,
}
with local_model(root, weights, ollama, "localmeet-answer", expected_sha256=fingerprint) as request:
    response = request("/api/chat", {
        "model": "localmeet-answer", "stream": False, "format": schema,
        "messages": [
            {"role": "system", "content": payload["prompt"]},
            {"role": "user", "content": json.dumps({"question": payload["question"], "passages": payload["passages"]}, ensure_ascii=False)},
        ],
        "options": {"temperature": 0, "seed": 42, "num_ctx": 8192, "num_predict": 512, "repeat_penalty": 1.15},
        "keep_alive": "1m",
    }, timeout=600)
    if response.get("done_reason") != "stop":
        raise ValueError("The local model did not complete its answer.")
    result = json.loads(response["message"]["content"])
    (root / "result.json").write_text(json.dumps(result))
