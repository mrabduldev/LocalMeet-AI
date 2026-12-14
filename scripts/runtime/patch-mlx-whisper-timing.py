"""Make mlx_whisper word timestamps run on numpy alone.

Usage: python3.12 scripts/runtime/patch-mlx-whisper-timing.py SITE_PACKAGES_DIR

mlx_whisper 0.4.3 imports numba (DTW alignment) and scipy (median filter) only in
timing.py. Together with llvmlite they add about 200 MB to the runtime. This
replaces both functions with numpy versions that produce identical results:

- DTW walks anti-diagonals: every cell on one diagonal depends only on the two
  previous diagonals, so each diagonal is a single vectorized step, with the same
  float32 arithmetic and tie-breaking as the numba loop.
- The median filter takes the median over full windows of the reflect-padded
  input, exactly the cells scipy's medfilt keeps after the crop.

The patch refuses any timing.py other than the pinned one, so an mlx_whisper
upgrade fails loudly instead of being patched blindly.
"""
import hashlib
import pathlib
import sys

PINNED = "2736c2bf19f2ebbaa521dae9deb3748c6b5d5f319af729f4078dc2b0769822cd"
MARKER = "# LocalMeet: numpy-only word timing"

IMPORTS_OLD = "import mlx.core as mx\nimport numba\nimport numpy as np\nfrom scipy import signal\n"
IMPORTS_NEW = f"import mlx.core as mx\nimport numpy as np\n\n{MARKER} (scripts/runtime/patch-mlx-whisper-timing.py)\n"

MEDFILT_OLD = """    result = signal.medfilt(x.astype(np.float32), kernel_size=(1, 1, filter_width))[
        ..., pad_width:-pad_width
    ]
"""
MEDFILT_NEW = """    windows = np.lib.stride_tricks.sliding_window_view(
        x.astype(np.float32), filter_width, axis=-1
    )
    result = np.median(windows, axis=-1).astype(np.float32)
"""

DTW_START = "@numba.jit(nopython=True)\ndef backtrace("
DTW_END = "def dtw(x: np.ndarray) -> np.ndarray:"
DTW_NEW = '''def backtrace(trace: np.ndarray):
    i = trace.shape[0] - 1
    j = trace.shape[1] - 1
    trace[0, :] = 2
    trace[:, 0] = 1

    result = []
    while i > 0 or j > 0:
        result.append((i - 1, j - 1))
        t = trace[i, j]
        if t == 0:
            i -= 1
            j -= 1
        elif t == 1:
            i -= 1
        elif t == 2:
            j -= 1
        else:
            raise ValueError("Unexpected trace[i, j]")

    result = np.array(result)
    return result[::-1, :].T


def dtw_cpu(x: np.ndarray):
    N, M = x.shape
    cost = np.full((N + 1, M + 1), np.inf, dtype=np.float32)
    trace = -np.ones((N + 1, M + 1), dtype=np.float32)
    cost[0, 0] = 0

    # Cells with i + j == d depend only on diagonals d - 1 and d - 2.
    for d in range(2, N + M + 1):
        i = np.arange(max(1, d - M), min(N, d - 1) + 1)
        j = d - i
        c0 = cost[i - 1, j - 1]
        c1 = cost[i - 1, j]
        c2 = cost[i, j - 1]
        pick0 = (c0 < c1) & (c0 < c2)
        pick1 = ~pick0 & (c1 < c0) & (c1 < c2)
        c = np.where(pick0, c0, np.where(pick1, c1, c2))
        cost[i, j] = x[i - 1, j - 1] + c
        trace[i, j] = np.where(pick0, 0, np.where(pick1, 1, 2))

    return backtrace(trace)


'''


def patch(source):
    if MARKER in source:
        return None
    if hashlib.sha256(source.encode()).hexdigest() != PINNED:
        raise SystemExit("mlx_whisper/timing.py differs from the pinned 0.4.3 file; review the patch.")
    for old in (IMPORTS_OLD, MEDFILT_OLD, DTW_START, DTW_END):
        if source.count(old) != 1:
            raise SystemExit(f"Expected one occurrence of {old[:40]!r} in timing.py.")
    source = source.replace(IMPORTS_OLD, IMPORTS_NEW).replace(MEDFILT_OLD, MEDFILT_NEW)
    start, end = source.index(DTW_START), source.index(DTW_END)
    source = source[:start] + DTW_NEW + source[end:]
    if "numba" in source or "scipy" in source or "signal." in source:
        raise SystemExit("timing.py still references numba or scipy after patching.")
    return source


if __name__ == "__main__":
    target = pathlib.Path(sys.argv[1]) / "mlx_whisper" / "timing.py"
    patched = patch(target.read_text())
    if patched is None:
        print("mlx_whisper timing already patched.")
    else:
        target.write_text(patched)
        print("Patched mlx_whisper timing to numpy-only.")
