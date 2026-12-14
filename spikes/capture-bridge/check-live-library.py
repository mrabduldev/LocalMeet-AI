"""Project a recovered live manifest into a disposable copy of the library schema."""

import json
from pathlib import Path
import sqlite3
import sys

run = Path(sys.argv[1])
segments = run / "segments"
groups = sorted(
    (path for path in segments.glob("group-*") if path.is_dir() and not path.suffix),
    key=lambda path: int(path.name.split("-")[-1]),
)
assert len(groups) > 1
connection = sqlite3.connect(":memory:")
schema = Path(__file__).parents[2] / "database/migrations/0001_initial.sql"
connection.executescript(schema.read_text())


def project():
    with connection:
        connection.execute(
            """INSERT INTO recordings (id,title,created_ms,state,storage_root,manifest_path)
               VALUES ('live','Live segment projection',0,'interrupted','fixture-root','segments')
               ON CONFLICT(id) DO NOTHING"""
        )
        for kind in ("screen", "system_audio", "camera", "mic"):
            connection.execute(
                "INSERT INTO capture_sources (id,recording_id,kind) VALUES (?,'live',?) ON CONFLICT(id) DO NOTHING",
                (f"live:{kind}", kind),
            )
        for sequence, group in enumerate(groups):
            manifest = json.loads((group / "group.json").read_text())
            assert manifest["sequence"] == sequence
            origin = manifest["timelineHostZero"]
            for track in manifest["tracks"]:
                source = "mic" if track["source"] == "microphone" else track["source"]
                asset_id = f"live:{source}:{sequence}"
                file = group / track["file"]
                entry = (
                    f"live:{source}", str(file.relative_to(run)), sequence,
                    round((track["firstHostPTS"] - origin) * 1_000_000),
                    round((track["lastHostPTS"] - origin) * 1_000_000),
                    file.stat().st_size, track["sha256"],
                )
                connection.execute(
                    """INSERT INTO media_assets (id,recording_id,role,source_id,relative_path,sequence,start_us,end_us,bytes,sha256)
                       VALUES (?,'live','original',?,?,?,?,?,?,?) ON CONFLICT(id) DO NOTHING""",
                    (asset_id, *entry),
                )
                stored = connection.execute(
                    "SELECT source_id,relative_path,sequence,start_us,end_us,bytes,sha256 FROM media_assets WHERE id=?",
                    (asset_id,),
                ).fetchone()
                assert stored == entry
        connection.execute(
            "UPDATE recordings SET duration_us=(SELECT max(end_us) FROM media_assets WHERE recording_id='live') WHERE id='live'"
        )
    return connection.execute(
        "SELECT source_id,count(*),min(sequence),max(sequence) FROM media_assets GROUP BY source_id ORDER BY source_id"
    ).fetchall()


first = project()
second = project()
assert first == second and len(first) == 4
assert all(count == len(groups) and start == 0 and end == len(groups) - 1 for _, count, start, end in first)
assert connection.execute("PRAGMA foreign_key_check").fetchall() == []
print(f"Projected {4 * len(groups)} live tracks. Replaying them kept the same rows, ranges, and checksums.")
