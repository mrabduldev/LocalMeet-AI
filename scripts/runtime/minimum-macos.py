"""Report highest LC_BUILD_VERSION / LC_VERSION_MIN_MACOSX for arm64 runtime binaries."""
import pathlib
import re
import subprocess
import sys

root = pathlib.Path(sys.argv[1])
magic = {bytes.fromhex(v) for v in ("feedface", "feedfacf", "cefaedfe", "cffaedfe", "cafebabe", "bebafeca", "cafebabf", "bfbafeca")}
minimum = (15, 0, 0)
for item in root.rglob("*"):
    if item.is_symlink() or not item.is_file():
        continue
    with item.open("rb") as stream:
        if stream.read(4) not in magic:
            continue
    arch = subprocess.run(["lipo", "-archs", str(item)], capture_output=True, text=True)
    if arch.returncode or "arm64" not in arch.stdout.split():
        continue
    output = subprocess.check_output(["otool", "-arch", "arm64", "-l", str(item)], text=True)
    for command in re.split(r"(?=Load command \d+)", output):
        if "cmd LC_BUILD_VERSION" in command and re.search(r"platform\s+(?:macos|1)\b", command, re.I):
            match = re.search(r"\bminos\s+(\d+(?:\.\d+){0,2})", command)
        elif "cmd LC_VERSION_MIN_MACOSX" in command:
            match = re.search(r"\bversion\s+(\d+(?:\.\d+){0,2})", command)
        else:
            continue
        if match:
            parts = tuple(int(n) for n in match[1].split("."))
            minimum = max(minimum, parts + (0,) * (3-len(parts)))
print(f"{minimum[0]}.{minimum[1]}" + (f".{minimum[2]}" if minimum[2] else ""))
