"""Remove files the Apple silicon runtime never loads.

Usage: python3.12 scripts/runtime/trim-runtime.py RUNTIME_DIR

- Thins universal Mach-O files to arm64 and deletes Intel-only ones.
- Drops Ollama's MLX engine (LocalMeet runs GGUF models only, through llama-server)
  and the quantize tool (models are downloaded already quantized).
- Drops Tk/Tcl, IDLE, pip, the stdlib test suite and package test folders.
- Drops sympy/mpmath, which are optional for onnxruntime and unused for inference.
- Drops libpython (the executable is static), onnxruntime's unused separate dylib and hf_xet.

Run sign-runtime.py afterwards: thinning invalidates existing signatures.
"""
import pathlib
import shutil
import subprocess
import sys

root = pathlib.Path(sys.argv[1]).resolve()
MACHO = {bytes.fromhex(v) for v in ("feedface", "feedfacf", "cefaedfe", "cffaedfe", "cafebabe", "bebafeca", "cafebabf", "bfbafeca")}

REMOVE = [
    # Ollama: MLX engine (~380 MB) and quantizer; GGUF inference uses llama-server.
    "ollama/mlx_metal_v3", "ollama/mlx_metal_v4", "ollama/llama-quantize",
    "ollama/libllama-quantize-impl.dylib",
    # Standalone Python extras.
    "python/lib/tcl9.0", "python/lib/tk9.0", "python/lib/tcl9", "python/lib/thread3.0.6",
    "python/lib/libtcl9.0.dylib", "python/lib/libtcl9tk9.0.dylib",
    "python/lib/python3.12/idlelib", "python/lib/python3.12/ensurepip",
    "python/lib/python3.12/tkinter", "python/lib/python3.12/turtledemo",
    "python/lib/python3.12/test", "python/lib/python3.12/lib2to3",
    "python/lib/python3.12/site-packages",
    "python/lib/python3.12/lib-dynload/_tkinter.cpython-312-darwin.so",
    # The python executable is statically linked; no extension module links libpython.
    "python/lib/libpython3.12.dylib",
]
REMOVE_GLOBS = [
    "python/lib/itcl*", "python/lib/tk*", "python/lib/tcl*",
    "python/bin/2to3*", "python/bin/idle*", "python/bin/pip*", "python/bin/pydoc*", "python/bin/*-config",
    "python/lib/python3.12/config-3.12-darwin",
    # Profile site-packages: installers and optional heavy packages.
    "*/site/pip", "*/site/pip-*.dist-info", "*/site/setuptools", "*/site/setuptools-*.dist-info",
    "*/site/_distutils_hack", "*/site/distutils-precedence.pth", "*/site/pkg_resources",
    "*/site/sympy", "*/site/sympy-*.dist-info", "*/site/mpmath", "*/site/mpmath-*.dist-info",
    "*/site/isympy.py", "*/site/bin",
    "asr/site/mlx/include", "asr/site/mlx/share", "*/site/build",
    # onnxruntime's Python binding embeds the runtime; nothing loads the separate dylib.
    "speaker/site/onnxruntime/capi/libonnxruntime.*.dylib",
    # Hugging Face upload/download accelerator; LocalMeet installs models itself, with checksums.
    "asr/site/hf_xet", "asr/site/hf_xet-*.dist-info",
]
# numba, llvmlite and scipy serve only mlx_whisper word timing (~200 MB);
# drop them once patch-mlx-whisper-timing.py has made it numpy-only.
TIMING = root / "asr/site/mlx_whisper/timing.py"
if TIMING.is_file() and "LocalMeet: numpy-only word timing" in TIMING.read_text():
    REMOVE_GLOBS += ["asr/site/numba", "asr/site/numba-*.dist-info", "asr/site/llvmlite",
                     "asr/site/llvmlite-*.dist-info", "asr/site/scipy", "asr/site/scipy-*.dist-info",
                     "asr/site/scipy.libs"]
elif TIMING.is_file():
    print("mlx_whisper timing not patched; keeping numba, llvmlite and scipy.")


def size(path):
    if path.is_symlink() or path.is_file():
        return path.lstat().st_size
    return sum(p.lstat().st_size for p in path.rglob("*") if p.is_file() and not p.is_symlink())


def remove(path, why, totals):
    if not (path.exists() or path.is_symlink()):
        return
    totals[why] = totals.get(why, 0) + size(path)
    if path.is_dir() and not path.is_symlink():
        shutil.rmtree(path)
    else:
        path.unlink()


totals = {}
for rel in REMOVE:
    remove(root / rel, "unused components", totals)
for pattern in REMOVE_GLOBS:
    for path in sorted(root.glob(pattern)):
        remove(path, "unused components", totals)

# Package test suites inside site-packages (numpy, scipy, numba, llvmlite, ...).
for site in root.glob("*/site"):
    for path in sorted(site.rglob("tests"), key=lambda p: len(p.parts)):
        if path.is_dir() and path.parent.name != "site" and path.exists():
            remove(path, "package test suites", totals)

# Intel slices: thin universal binaries, delete Intel-only binaries.
for path in sorted(root.rglob("*")):
    if path.is_symlink() or not path.is_file():
        continue
    with path.open("rb") as handle:
        if handle.read(4) not in MACHO:
            continue
    archs = subprocess.run(["lipo", "-archs", str(path)], capture_output=True, text=True)
    if archs.returncode:
        continue
    archs = archs.stdout.split()
    if "arm64" not in archs:
        remove(path, "Intel-only binaries", totals)
    elif len(archs) > 1:
        before = path.stat().st_size
        subprocess.run(["lipo", "-thin", "arm64", str(path), "-output", str(path)], check=True)
        totals["Intel slices in universal binaries"] = totals.get("Intel slices in universal binaries", 0) + before - path.stat().st_size

# Symlinks whose targets were removed.
for path in sorted(root.rglob("*")):
    if path.is_symlink() and not path.exists():
        path.unlink()

for why, count in totals.items():
    print(f"{count / 1e6:9.1f} MB  {why}")
print(f"{sum(totals.values()) / 1e6:9.1f} MB  removed in total")
