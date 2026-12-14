"""Find sustained 880 Hz marker onsets on a decoded PCM sample timeline."""

import array
from itertools import groupby
import math
import statistics
import subprocess
import sys

SAMPLE_RATE = 8000
WINDOW = 96
HOP = 16
NEIGHBORS = (680, 1080)


def weights(frequency):
    phase = [2 * math.pi * frequency * index / SAMPLE_RATE for index in range(WINDOW)]
    return [math.cos(value) for value in phase], [math.sin(value) for value in phase]


def amplitude(samples, quadrature):
    cosine, sine = quadrature
    real = sum(value * weight for value, weight in zip(samples, cosine))
    imaginary = sum(value * weight for value, weight in zip(samples, sine))
    return math.hypot(real, imaginary) / WINDOW


def read_samples(path):
    pcm = subprocess.check_output([
        "ffmpeg", "-v", "error", "-nostdin", "-i", path, "-vn", "-ac", "1",
        "-ar", str(SAMPLE_RATE), "-f", "s16le", "-"
    ])
    samples = array.array("h", pcm)
    if sys.byteorder != "little":
        samples.byteswap()
    return samples


def marker_intervals(path):
    samples = read_samples(path)
    target_weights = weights(880)
    neighbor_weights = [weights(frequency) for frequency in NEIGHBORS]
    starts = range(0, len(samples) - WINDOW + 1, HOP)
    levels = [amplitude(samples[start:start + WINDOW], target_weights) for start in starts]
    threshold = max(8, max(levels, default=0) * 0.2)
    active = []
    for start, target in zip(starts, levels):
        chunk = samples[start:start + WINDOW]
        active.append(target >= threshold and target >= 2 * max(
            amplitude(chunk, quadrature) for quadrature in neighbor_weights
        ))

    for high, group in groupby(enumerate(active), key=lambda item: item[1]):
        indexes = [index for index, _ in group]
        if high and len(indexes) * HOP / SAMPLE_RATE >= 0.06:
            sample = indexes[0] * HOP
            # The first positive window spans the onset. Include one hop for the transition.
            yield (max(0, sample - HOP) / SAMPLE_RATE, (sample + WINDOW) / SAMPLE_RATE)


def refine_microphone_markers(path, candidates):
    """Use coarse frequency-confirmed cues to locate the leading edge in noisy mic audio."""
    samples = read_samples(path)
    target_weights = weights(880)
    starts = range(0, len(samples) - WINDOW + 1, HOP)
    levels = [amplitude(samples[start:start + WINDOW], target_weights) for start in starts]

    def indexes(low, high):
        first = max(0, math.ceil(low * SAMPLE_RATE / HOP))
        last = min(len(levels), math.floor(high * SAMPLE_RATE / HOP) + 1)
        return range(first, max(first, last))

    for candidate in candidates:
        quiet = [levels[index] for index in indexes(candidate - 0.20, candidate - 0.09)]
        pulse = [levels[index] for index in indexes(candidate + 0.04, candidate + 0.12)]
        if len(quiet) < 5 or len(pulse) < 5:
            continue
        floor = statistics.median(quiet)
        noise = statistics.median(abs(level - floor) for level in quiet)
        rise = statistics.median(pulse) - floor
        if rise < max(8, 4 * noise):
            continue
        threshold = floor + max(4, 3 * noise, 0.2 * rise)
        for index in indexes(candidate - 0.085, candidate + 0.025):
            if index + 4 >= len(levels):
                break
            if all(levels[offset] >= threshold for offset in range(index, index + 5)):
                start = index * HOP
                yield (max(0, start - HOP) / SAMPLE_RATE, (start + WINDOW) / SAMPLE_RATE)
                break
