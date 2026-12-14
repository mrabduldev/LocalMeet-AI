"""Measure acoustic delay on a short, host-clock-stitched speaker/microphone speech fixture."""
import argparse
import json
from pathlib import Path

import numpy as np
from scipy import signal
from scipy.io import wavfile


def read_speech(path):
    rate, pcm = wavfile.read(path)
    mono = pcm.astype(float)
    if mono.ndim == 2:
        mono = mono.mean(axis=1)
    speech_band = signal.butter(4, [300, 3500], fs=rate, btype="bandpass", output="sos")
    return rate, signal.sosfilt(speech_band, mono)


def measure(system, mic, rate):
    window = rate // 4
    radius = rate // 2
    starts = range(radius, min(len(system) - window, len(mic) - window - radius) + 1, window)
    energies = [np.linalg.norm(system[i:i + window]) for i in starts]
    if not energies or max(energies) == 0:
        return []
    rows = []
    for start, energy in zip(starts, energies):
        if energy < max(energies) * 10 ** (-30 / 20):
            continue
        template = system[start:start + window]
        search = mic[start - radius:start + window + radius]
        dots = signal.correlate(search, template, mode="valid", method="fft")
        squares = np.r_[0., np.cumsum(search * search)]
        norms = np.sqrt(np.maximum(0., squares[window:] - squares[:-window])) * energy
        score = np.divide(abs(dots), norms, out=np.zeros_like(dots), where=norms > 0)
        peak = int(np.argmax(score))
        # Include competing matches near the strongest peak. Repeated or weak
        # sounds cannot prove synchronization by a convenient single match.
        plausible = np.flatnonzero(score >= 0.9 * score[peak]) if score[peak] >= 0.30 else []
        bound = max(abs(int(index) - radius) for index in plausible) if len(plausible) else None
        rows.append(dict(start_s=start / rate, correlation=float(score[peak]),
                         lag_ms=(peak - radius) * 1000 / rate,
                         plausible_max_ms=None if bound is None else bound * 1000 / rate))
    return rows


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("system", type=Path)
    parser.add_argument("microphone", type=Path)
    args = parser.parse_args()
    rate, system = read_speech(args.system)
    mic_rate, mic = read_speech(args.microphone)
    if rate != mic_rate:
        parser.error("Inputs must use the same timeline and sample rate.")
    rows = measure(system, mic, rate)
    passed = len(rows) >= 8 and all(row["plausible_max_ms"] is not None and
                                    row["plausible_max_ms"] <= 100 for row in rows)
    print(json.dumps({"passed": passed, "windows": rows}, indent=2, allow_nan=False))
    raise SystemExit(0 if passed else 1)
