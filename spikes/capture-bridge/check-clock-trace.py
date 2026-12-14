"""Report source timestamp coverage, without treating it as content alignment."""

import json
from pathlib import Path
import sys

sources = ("screen", "system_audio", "camera", "microphone")
trace = json.loads(Path(sys.argv[1]).read_text())
rows = {source: trace[source] for source in sources}
for name, row in rows.items():
    if row["samples"] < 2 or row["unavailableClock"] or row["outOfOrder"]:
        sys.exit(f"Invalid clock trace for {name}: {row}")

start = min(row["firstHostPTS"] for row in rows.values())
for name, row in rows.items():
    print(
        f"{name}: {row['samples']} buffers, "
        f"start {(row['firstHostPTS'] - start) * 1000:.1f} ms, "
        f"end {(row['lastHostPTS'] - start) * 1000:.1f} ms, "
        f"largest PTS step {row['largestStepSeconds'] * 1000:.1f} ms"
    )

overlap = min(row["lastHostPTS"] for row in rows.values()) - max(row["firstHostPTS"] for row in rows.values())
print(f"Four-source host timestamp overlap: {overlap:.3f} s")
sys.exit(0 if overlap > 0 else 1)
