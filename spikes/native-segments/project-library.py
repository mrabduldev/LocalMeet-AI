"""Test-only adapter from the native recovery probe to the real SQLite schema."""

import json
import os
from pathlib import Path
import signal
import sqlite3
import subprocess
import sys

program, root, database = map(Path, sys.argv[1:4])
interrupt = "--interrupt-before-commit" in sys.argv[4:]
segments = json.loads(subprocess.check_output([program, "recover", root]))
if not segments:
    sys.exit("No committed segments.")

connection = sqlite3.connect(database, isolation_level=None)
connection.execute("PRAGMA foreign_keys = ON")
if connection.execute("PRAGMA user_version").fetchone() == (0,):
    schema = Path(__file__).parents[2] / "database/migrations/0001_initial.sql"
    connection.executescript(schema.read_text())
if connection.execute("PRAGMA user_version").fetchone() != (1,):
    sys.exit("Unexpected library schema version.")

connection.execute("BEGIN IMMEDIATE")
try:
    connection.execute(
        """INSERT INTO recordings (id,title,created_ms,state,storage_root,manifest_path,duration_us)
           VALUES ('fixture','Native recovery test',0,'interrupted','fixture-root','manifest.json',0)
           ON CONFLICT(id) DO NOTHING"""
    )
    connection.execute(
        """INSERT INTO capture_sources (id,recording_id,kind)
           VALUES ('fixture-audio','fixture','mic')
           ON CONFLICT(id) DO NOTHING"""
    )
    for segment in segments:
        seq = segment["sequence"]
        start = segment["startMilliseconds"] * 1000
        end = start + segment["durationMilliseconds"] * 1000
        relative = f"audio-{seq}.m4a"
        metadata = (relative, seq, start, end, (root / relative).stat().st_size, segment["sha256"])
        asset_id = f"fixture-audio:{seq}"
        connection.execute(
            """INSERT INTO media_assets (id,recording_id,source_id,role,relative_path,sequence,start_us,end_us,bytes,sha256)
               VALUES (?,'fixture','fixture-audio','original',?,?,?,?,?,?) ON CONFLICT(id) DO NOTHING""",
            (asset_id, *metadata),
        )
        row = connection.execute(
            """SELECT relative_path,sequence,start_us,end_us,bytes,sha256 FROM media_assets WHERE id=?""",
            (asset_id,),
        ).fetchone()
        if row != metadata:
            raise ValueError(f"Manifest conflicts with existing asset {asset_id}.")
        if interrupt:
            os.kill(os.getpid(), signal.SIGKILL)
    connection.execute(
        "UPDATE recordings SET duration_us=? WHERE id='fixture'",
        (max((segment["startMilliseconds"] + segment["durationMilliseconds"]) * 1000 for segment in segments),),
    )
    connection.execute("COMMIT")
except BaseException:
    connection.execute("ROLLBACK")
    raise
finally:
    connection.close()
