"""Run local embeddings in a dedicated Ollama process."""
import json
from pathlib import Path
import sys
from local_ollama import local_model

root, weights, ollama = map(Path, sys.argv[1:])
payload = json.loads((root / "request.json").read_text())
with local_model(root, weights, ollama, "localmeet-embedding",
                 expected_sha256="c5d2302edc429f679642433b9f96dd217799727a06e675abef3b40a79f5e1589") as request:
    def embed(texts):
        vectors = request("/api/embed", {
            "model": "localmeet-embedding", "input": texts, "truncate": False,
            "keep_alive": "1m",
        })["embeddings"]
        if len(vectors) != len(texts) or any(len(vector) != 384 for vector in vectors):
            raise ValueError("Unexpected embedding dimensions.")
        return vectors

    query = embed(["Represent this sentence for searching relevant passages: " + payload["query"]])[0]
    batch_count = 0
    passages = payload["passages"]
    for offset in range(0, len(passages), 32):
        batch = passages[offset:offset + 32]
        indexed = [[item[0], vector] for item, vector in zip(batch, embed([item[1] for item in batch]))]
        temporary = root / f"embedding-batch-{batch_count:06d}.tmp"
        temporary.write_text(json.dumps(indexed))
        temporary.rename(root / f"embedding-batch-{batch_count:06d}.json")
        batch_count += 1
    (root / "result.json").write_text(json.dumps({"query": query, "indexedCount": len(passages), "batchCount": batch_count}))
