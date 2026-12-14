"""Stage only runtime dependencies into a new or previously packaged preview."""
import json
from pathlib import Path
import subprocess
import sys

source, destination = map(Path, sys.argv[1:])
if source.resolve() == destination.resolve() or not (source / "runtime-manifest.json").is_file():
    raise SystemExit("Expected a separate portable runtime pack.")
patterns = Path(__file__).with_name("asr-excludes.txt").read_text().splitlines()
filters = ["--exclude=/asr/site" + pattern for pattern in patterns]
# Never delete or modify the source runtime. Refuse stale copies of excluded libraries.
for pattern in patterns:
    if any((destination / "asr/site").glob(pattern.strip("/"))):
        raise SystemExit("Use a fresh bundle output to exclude older runtime dependencies.")
subprocess.run(["rsync", "-a", *filters, str(source) + "/", destination], check=True)
manifest = destination / "runtime-manifest.json"
data = json.loads(manifest.read_text())
data["asr"] = json.loads(subprocess.check_output([destination / "asr/bin/python", "-c",
    "import importlib.metadata as m,json; print(json.dumps(sorted((d.metadata['Name'],d.version) for d in m.distributions())))"]))
manifest.write_text(json.dumps(data, indent=2) + "\n")
