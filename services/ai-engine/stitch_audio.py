"""Stitch saved audio by host-clock ranges; write new WAV files only."""

import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import wave

RATE = 48000
SOURCES = {"system_audio": 2, "microphone": 1}


def read_groups(run):
    folder = run / "segments"
    paths = sorted(
        (path for path in folder.glob("group-*") if path.is_dir() and not path.suffix),
        key=lambda path: int(path.name.split("-")[-1]),
    )
    if not paths:
        raise ValueError("No committed audio groups were found.")
    groups = []
    for path in paths:
        manifest = path / "group.json"
        if path.is_symlink() or manifest.is_symlink():
            raise ValueError("A staged source cannot reference linked media or metadata.")
        groups.append((path, json.loads(manifest.read_text())))
    epoch = groups[0][1]["timelineHostZero"]
    for sequence, (_, group) in enumerate(groups):
        if group["sequence"] != sequence or group["timelineHostZero"] != epoch:
            raise ValueError("Group sequence or host-clock origin is inconsistent.")
    return epoch, groups


def audio_end(track, estimate_legacy):
    if "validHostEndPTS" in track:
        return track["validHostEndPTS"]
    if not estimate_legacy or track["buffers"] < 2:
        raise ValueError("A valid audio end is required; use --estimate-legacy for the older test capture.")
    return track["lastHostPTS"] + (
        track["lastHostPTS"] - track["firstHostPTS"]
    ) / (track["buffers"] - 1)


def decode(file, channels, checksum):
    with file.open("rb") as media:
        if hashlib.file_digest(media, "sha256").hexdigest() != checksum:
            raise ValueError(f"Checksum mismatch: {file}.")
    return subprocess.check_output([
        "ffmpeg", "-v", "error", "-nostdin", "-xerror", "-i", file, "-vn", "-ac", str(channels),
        "-ar", str(RATE), "-f", "s16le", "-",
    ])


def stitch(groups, epoch, source, channels, output, estimate_legacy):
    cursor = 0
    width = 2 * channels
    trimmed = interior_gaps = overlap = declared_gap_samples = boundary_gap_samples = 0
    seams = []
    with output.open("xb") as stream, wave.open(stream, "wb") as wav:
        wav.setparams((channels, 2, RATE, 0, "NONE", "not compressed"))
        for index, (directory, group) in enumerate(groups):
            track = next(entry for entry in group["tracks"] if entry["source"] == source)
            start = round((track["firstHostPTS"] - epoch) * RATE)
            end = round((audio_end(track, estimate_legacy) - epoch) * RATE)
            if not 0 <= start < end:
                raise ValueError(f"Invalid range for {source} group {index}.")
            if track["file"] != f"{source}.m4a":
                raise ValueError(f"Unexpected media filename for {source} group {index}.")
            media = directory / track["file"]
            if media.is_symlink() or not media.is_file():
                raise ValueError(f"Expected a committed media file for {source} group {index}.")
            pcm = decode(media, channels, track["sha256"])
            decoded = len(pcm) // width
            valid = end - start
            # An AAC writer can collapse a real source delivery interruption in
            # the compressed sample stream. The native manifest records exactly
            # where sound was absent. Put silence only at those declared ranges;
            # never pad unaccounted-for missing data.
            gaps = []
            previous = start
            for entry in track.get("audioGaps") or []:
                left = round((entry["startHostPTS"] - epoch) * RATE)
                right = round((entry["endHostPTS"] - epoch) * RATE)
                if not previous <= left < right <= end:
                    raise ValueError(f"Invalid audio gap metadata: {source} group {index}.")
                gaps.append((left-start, right-start))
                previous = right
            missing = sum(right-left for left,right in gaps)
            captured = valid-missing
            if decoded < captured or len(pcm) % width:
                raise ValueError(f"Decoded audio is shorter than the declared captured range: {source} group {index}.")
            trimmed += decoded-captured
            if gaps:
                pieces = []
                timeline_cursor = media_cursor = 0
                for left,right in gaps:
                    count = left-timeline_cursor
                    pieces.append(pcm[media_cursor*width:(media_cursor+count)*width])
                    pieces.append(bytes((right-left)*width))
                    timeline_cursor = right
                    media_cursor += count
                pieces.append(pcm[media_cursor*width:captured*width])
                pcm = b"".join(pieces)
                if len(pcm) != valid*width:
                    raise ValueError("Declared audio gap reconstruction did not match source span.")
                declared_gap_samples += missing
                interior_gaps += missing
            if start > cursor:
                gap = start - cursor
                if index:
                    interior_gaps += gap
                    boundary_gap_samples += gap
                while gap:
                    count = min(gap, RATE)
                    wav.writeframesraw(bytes(count * width))
                    gap -= count
                cursor = start
            skip = min(valid, max(0, cursor - start))
            overlap += skip
            if index and skip < valid:
                seams.append(cursor)
            wav.writeframesraw(pcm[skip * width:valid * width])
            cursor = max(cursor, end)
    return {
        "source": source, "samples": cursor, "channels": channels, "sampleRate": RATE,
        "trimmedPaddingSamples": trimmed, "interiorGapSamples": interior_gaps,
        "overlappingSourceSamples": overlap, "seamSamples": seams,
        "declaredGapSamples": declared_gap_samples, "boundaryGapSamples": boundary_gap_samples,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--estimate-legacy", action="store_true")
    args = parser.parse_args()
    epoch, groups = read_groups(args.run)
    args.output.mkdir()
    report = [
        stitch(groups, epoch, source, channels, args.output / f"{source}.wav", args.estimate_legacy)
        for source, channels in SOURCES.items()
    ]
    (args.output / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    for row in report:
        print(f"{row['source']}: {len(row['seamSamples'])} joins, {row['samples'] / RATE:.3f} s, "
              f"{row['trimmedPaddingSamples']} AAC padding samples trimmed, "
              f"{row['interiorGapSamples']} interior gap samples, {row['overlappingSourceSamples']} overlapping source samples")


if __name__ == "__main__":
    main()
