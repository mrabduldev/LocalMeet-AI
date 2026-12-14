"""Generate structured meeting items from bounded transcript batches, locally."""
import json
import re
from pathlib import Path
import sys
from local_ollama import local_model

root, weights, ollama = map(Path, sys.argv[1:])
payload = json.loads((root / "request.json").read_text())
schema = {
    "type": "object",
    "properties": {"summary": {
        "type": "object", "properties": {
            "body": {"type": "string"},
            "evidence": {"type": "array", "items": {"type": "integer"}, "minItems": 1, "maxItems": 6},
        },
        "required": ["body", "evidence"], "additionalProperties": False,
    }, "items": {"type": "array", "maxItems": 30, "items": {
        "type": "object",
        "properties": {
            "kind": {"type": "string", "enum": ["decision", "action", "question", "risk"]},
            "body": {"type": "string"},
            "evidence": {"type": "array", "items": {"type": "integer"}, "minItems": 1, "maxItems": 6},
        },
        "required": ["kind", "body", "evidence"], "additionalProperties": False,
    }}},
    "required": ["summary", "items"], "additionalProperties": False,
}


# Roughly 4k tokens of transcript per request; the 7B model runs with a 16k context.
BATCH_BYTES = 16000
OPTIONS = {"temperature": 0, "seed": 42, "num_ctx": 16384, "num_predict": 2048}
MERGE_PROMPT = (
    "You receive partial summaries of consecutive parts of one meeting, each with the transcript segment IDs "
    "that support it. Write ONE overview of the whole meeting for someone who missed it: who the meeting was "
    "with if stated, the purpose, the main points discussed, and the outcome, in 3 to 6 plain sentences. Use only "
    "facts present in the partial summaries. Put the supporting segment IDs (from those provided) only in evidence; never mention "
    "segment IDs, parts or numbers of parts in the body text."
)
merge_schema = {
    "type": "object",
    "properties": {"body": {"type": "string"}, "evidence": {"type": "array", "items": {"type": "integer"}, "minItems": 1, "maxItems": 6}},
    "required": ["body", "evidence"], "additionalProperties": False,
}


def batches(segments):
    batch, size = [], 0
    for segment in segments:
        entry = {"id": segment["segmentId"], "text": segment["text"]}
        length = len(json.dumps(entry, ensure_ascii=False).encode())
        if length > BATCH_BYTES:
            raise ValueError("One transcript segment exceeds the supported analysis limit.")
        if batch and size + length > BATCH_BYTES:
            yield batch
            batch, size = [], 0
        batch.append(entry)
        size += length
    if batch:
        yield batch


# The model sometimes leaks internal references ("as mentioned in segment 624", "(Segments 1, 2)", "in part 2")
# despite the prompt; evidence chips already carry them, so strip them from readable text.
_REFERENCE = re.compile(
    r"\s*(?:\((?:see\s+)?(?:segments?|parts?)\s*[\d,\s\-–and]+\)"
    r"|,?\s*(?:as\s+(?:mentioned|noted|stated|discussed)\s+)?(?:in|from|per)\s+(?:segments?|parts?)\s*[\d,\s\-–and]*\d)",
    re.IGNORECASE)


_NOTHING = re.compile(
    r"\b(?:no|not any|none of the)\s+(?:specific\s+|clear\s+|explicit\s+|other\s+)?(?:unresolved\s+)?"
    r"(?:questions?|decisions?|actions?|action items|risks?|concerns?)\b"
    r"|\b(?:did not|didn't|were not|was not)\s+(?:raise|make|agree|mention|identify|discuss)\b",
    re.IGNORECASE)


def clean(body):
    text = _REFERENCE.sub("", body).strip()
    text = re.sub(r"\s+([.,;:])", r"\1", text)
    return re.sub(r"\s{2,}", " ", text) or body.strip()


fingerprint = "65b8fcd92af6b4fefa935c625d1ac27ea29dcb6ee14589c55a8f115ceaaa1423"
items = []
with local_model(root, weights, ollama, "localmeet-analysis", expected_sha256=fingerprint) as request:
    for batch in batches(payload["segments"]):
        response = request("/api/chat", {
            "model": "localmeet-analysis", "stream": False, "format": schema,
            "messages": [
                {"role": "system", "content": payload["prompt"]},
                {"role": "user", "content": json.dumps(batch, ensure_ascii=False)},
            ],
            "options": OPTIONS,
            "keep_alive": "2m",
        }, timeout=900)
        if response.get("done_reason") != "stop":
            raise ValueError("The local model did not complete its structured response.")
        result = json.loads(response["message"]["content"])
        allowed = {segment["id"] for segment in batch}
        for item in [{"kind": "summary", **result["summary"]}, *result["items"]]:
            if not item["evidence"] or any(ref not in allowed for ref in item["evidence"]):
                raise ValueError("The model returned an invalid evidence reference.")
            items.append(item)
    partial = [item for item in items if item["kind"] == "summary"]
    if len(partial) > 1:
        response = request("/api/chat", {
            "model": "localmeet-analysis", "stream": False, "format": merge_schema,
            "messages": [
                {"role": "system", "content": MERGE_PROMPT},
                {"role": "user", "content": json.dumps(
                    [{"part": index + 1, "summary": item["body"], "evidence": item["evidence"]} for index, item in enumerate(partial)],
                    ensure_ascii=False)},
            ],
            "options": OPTIONS, "keep_alive": "2m",
        }, timeout=900)
        if response.get("done_reason") != "stop":
            raise ValueError("The local model did not complete the meeting overview.")
        merged = json.loads(response["message"]["content"])
        allowed = {ref for item in partial for ref in item["evidence"]}
        evidence = [ref for ref in dict.fromkeys(merged["evidence"]) if ref in allowed]
        if not merged["body"].strip() or not evidence:
            raise ValueError("The meeting overview cited no supported transcript segments.")
        items = [{"kind": "summary", "body": merged["body"].strip(), "evidence": evidence},
                 *[item for item in items if item["kind"] != "summary"]]
    items = [{**item, "body": clean(item["body"])} for item in items]
    # A "nothing happened" sentence is not a decision, action, question or risk; drop any the model still writes.
    items = [item for item in items if item["kind"] == "summary" or not _NOTHING.search(item["body"])]
    (root / "result.json").write_text(json.dumps({"fingerprint": fingerprint, "items": items}))
