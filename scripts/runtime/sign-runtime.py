"""Verify copied local Mach-O components and ad-hoc sign unsigned local test binaries."""
import pathlib
import subprocess
import sys

root = pathlib.Path(sys.argv[1])
magic = {bytes.fromhex(value) for value in ("feedface", "feedfacf", "cefaedfe", "cffaedfe", "cafebabe", "bebafeca", "cafebabf", "bfbafeca")}
checked = 0
signed = 0
for item in root.rglob("*"):
    if item.is_symlink() or not item.is_file():
        continue
    try:
        with item.open("rb") as file:
            if file.read(4) not in magic:
                continue
    except OSError:
        raise
    # CAFEBABE can also identify Java classes; confirm executable Mach-O.
    info = subprocess.check_output(["file", "-b", str(item)], text=True)
    if "Mach-O" not in info:
        continue
    checked += 1
    if subprocess.run(["codesign", "--verify", "--strict", str(item)], capture_output=True).returncode:
        subprocess.run(["codesign", "--force", "--sign", "-", str(item)], check=True, capture_output=True)
        signed += 1
print(f"Checked {checked} native runtime components; ad-hoc signed {signed}.")
