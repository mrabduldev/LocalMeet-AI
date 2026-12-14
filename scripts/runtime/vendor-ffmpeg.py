"""Copy the installed arm64 FFmpeg tools and their non-system dynamic libraries."""
import pathlib
import shutil
import subprocess
import sys

destination = pathlib.Path(sys.argv[1]).resolve()
destination.mkdir(parents=True, exist_ok=True)
sources = {}
aliases = {}


def dependencies(path):
    output = subprocess.check_output(["otool", "-L", str(path)], text=True)
    return [line.strip().split(" (compatibility version", 1)[0]
            for line in output.splitlines() if line.startswith("\t")]


def collect(source, name=None):
    source = pathlib.Path(source)
    real = source.resolve(strict=True)
    name = name or source.name
    if name in sources:
        if sources[name] != real:
            raise ValueError(f"Conflicting library filenames: {name}")
        return
    sources[name] = real
    aliases[str(source)] = name
    aliases[str(real)] = name
    for dep in dependencies(real):
        if dep.startswith("/opt/homebrew/"):
            collect(dep)
        elif dep.startswith("/") and not dep.startswith(("/System/Library/", "/usr/lib/")):
            raise ValueError(f"Unexpected non-system dependency: {dep}")


collect("/opt/homebrew/bin/ffmpeg", "ffmpeg")
collect("/opt/homebrew/bin/ffprobe", "ffprobe")
for name, source in sources.items():
    shutil.copy2(source, destination / name)
    (destination / name).chmod(0o755)

for name, source in sources.items():
    target = destination / name
    changes = []
    ids = dependencies(source)
    if name.endswith(".dylib"):
        changes += ["-id", "@loader_path/" + name]
    for dep in ids:
        if dep.startswith("/opt/homebrew/"):
            resolved = aliases.get(dep, pathlib.Path(dep).name)
            changes += ["-change", dep, "@loader_path/" + resolved]
        elif dep.startswith(("@rpath/", "@loader_path/")):
            resolved = pathlib.Path(dep).name
            if resolved in sources:
                changes += ["-change", dep, "@loader_path/" + resolved]
    if changes:
        subprocess.run(["install_name_tool", *changes, str(target)], check=True, capture_output=True)
    subprocess.run(["codesign", "--force", "--sign", "-", str(target)], check=True, capture_output=True)
for name in sources:
    for dep in dependencies(destination / name):
        if dep.startswith("/opt/homebrew/") or dep.startswith("/Users/"):
            raise ValueError(f"Unrelocated dependency in {name}")
print(f"Vendored FFmpeg and ffprobe with {len(sources)-2} dynamic libraries.")
