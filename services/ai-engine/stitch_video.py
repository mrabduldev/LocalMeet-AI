"""Join decoded video groups on the source timeline and verify every frame."""

import argparse
import hashlib
import json
from pathlib import Path
import statistics
import subprocess
import tempfile
from concurrent.futures import ThreadPoolExecutor

# Keep simultaneous FFmpeg input/decoder count bounded regardless of recording length.
BATCH_GROUPS = 16


def probe(path, *options):
    return json.loads(subprocess.check_output([
        "ffprobe", "-v", "error", "-select_streams", "v:0", *options, "-of", "json", path
    ]))


def presentation_times(path, rows=None):
    if rows is None:
        rows = probe(path, "-show_frames", "-show_entries", "frame=best_effort_timestamp_time")["frames"]
    timestamps = [float(row["best_effort_timestamp_time"]) for row in rows]
    if not timestamps or any(b <= a for a, b in zip(timestamps, timestamps[1:])):
        raise ValueError(f"Display timestamps are not strictly increasing in {path}.")
    return timestamps


def stitch(groups, source, directory, epoch):
    def inspect(entry):
        group, manifest = entry
        track = next(entry for entry in manifest["tracks"] if entry["source"] == source)
        path = group / track["file"]
        with path.open("rb") as stream:
            if hashlib.file_digest(stream, "sha256").hexdigest() != track["sha256"]:
                raise ValueError(f"Checksum mismatch: {path}.")
        keys = ("width", "height", "pix_fmt")
        data = probe(path, "-show_frames", "-show_entries",
                     "stream=" + ",".join(keys) + ":frame=best_effort_timestamp_time")
        stream = tuple(data["streams"][0][key] for key in keys)
        return (path, track["firstHostPTS"], presentation_times(path, data["frames"]), stream)

    # At most four probe/decoder subprocesses; use one probe per group, not two.
    with ThreadPoolExecutor(max_workers=4) as pool:
        inputs = list(pool.map(inspect, groups))
    profile = inputs[0][3]
    profiles = {entry[3] for entry in inputs}
    profile_changes = sum(entry[3] != profile for entry in inputs)

    base = inputs[0][1]
    # Keep one stable even-sized canvas for every batch. Device/route renegotiation can
    # change resolution between committed files (observed during a concurrent meeting).
    # Originals and host timestamps are untouched; only the playback derivative is scaled/padded.
    canvas_width = (int(profile[0]) + 1) // 2 * 2
    canvas_height = (int(profile[1]) + 1) // 2 * 2
    output = directory / f"{source}.mov"
    expected = []
    boundaries = []
    for index, (_, start, frames, _) in enumerate(inputs):
        if index:
            boundaries.append(len(expected))
        expected.extend(start - base + frame - frames[0] for frame in frames)
    if any(b <= a for a, b in zip(expected, expected[1:])):
        raise ValueError(f"{source} groups contain overlapping display timestamps.")

    def encode_batch(batch, destination):
        filters, arguments = [], []
        batch_base = batch[0][1]
        for index, (path, start, _, stream) in enumerate(batch):
            offset = round((start - batch_base) * 60_000)
            arguments.extend(["-threads", "1", "-i", path])
            normalize = ""
            if stream[:2] != (canvas_width, canvas_height):
                normalize = (f"scale={canvas_width}:{canvas_height}:force_original_aspect_ratio=decrease:force_divisible_by=2,"
                             f"pad={canvas_width}:{canvas_height}:(ow-iw)/2:(oh-ih)/2:black,")
            filters.append(f"[{index}:v:0]{normalize}setsar=1,format=yuv420p,settb=1/60000,setpts=PTS-STARTPTS+{offset}[s{index}]")
        streams = "".join(f"[s{index}]" for index in range(len(batch)))
        filters.append(f"{streams}interleave=nb_inputs={len(batch)}:duration=longest[out]" if len(batch) > 1 else "[s0]null[out]")
        subprocess.run([
            "ffmpeg", "-v", "error", "-nostdin", "-xerror", "-n", *arguments,
            "-filter_complex_threads", "1", "-filter_complex", ";".join(filters), "-map", "[out]",
            "-c:v", "libx264", "-preset", "ultrafast", "-threads:v", "2", "-bf", "0",
            "-fps_mode", "passthrough", "-enc_time_base", "1/60000", "-video_track_timescale", "60000", destination,
        ], check=True)

    if len(inputs) <= BATCH_GROUPS:
        encode_batch(inputs, output)
    else:
        # Each batch has a zero-relative timeline. Explicit concat durations
        # place it at the next batch's exact source-clock offset, including gaps.
        with tempfile.TemporaryDirectory(prefix=f"{source}-batches-", dir=directory) as work:
            batch_dir = Path(work)
            batches = [inputs[i:i+BATCH_GROUPS] for i in range(0, len(inputs), BATCH_GROUPS)]
            rows = ["ffconcat version 1.0"]
            for index, batch in enumerate(batches):
                name = f"batch-{index:06d}.mov"
                encode_batch(batch, batch_dir / name)
                rows.append(f"file {name}")
                if index + 1 < len(batches):
                    rows.append(f"duration {batches[index+1][0][1]-batch[0][1]:.9f}")
            listing = batch_dir / "list.ffconcat"
            listing.write_text("\n".join(rows) + "\n")
            subprocess.run(["ffmpeg", "-v", "error", "-nostdin", "-xerror", "-n",
                            "-f", "concat", "-safe", "1", "-i", listing,
                            "-map", "0:v:0", "-c:v", "copy", "-video_track_timescale", "60000", output], check=True)
    observed = presentation_times(output)
    if len(observed) != len(expected):
        raise ValueError(f"{source} frame count changed during stitch.")
    initial = observed[0]
    errors = [abs(observation - initial - target) for observation, target in zip(observed, expected)]
    if max(errors) > 0.002:
        raise ValueError(f"{source} stitched timestamps differ from the originating timeline by over 2 ms.")
    gaps = [observed[index] - observed[index - 1] for index in boundaries]
    return {
        "source": source, "frames": len(observed), "joins": len(boundaries),
        "outputCanvas": [canvas_width, canvas_height],
        "originalProfiles": [list(value) for value in sorted(profiles)],
        "groupsNormalizedToCanvas": profile_changes,
        "timelineOffsetMilliseconds": (base - epoch) * 1000,
        "maxTimestampErrorMilliseconds": max(errors) * 1000,
        "maxJoinStepMilliseconds": max(gaps, default=0) * 1000,
        "medianJoinStepMilliseconds": (statistics.median(gaps) if gaps else 0) * 1000,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    paths = sorted(
        (path for path in (args.run / "segments").glob("group-*") if path.is_dir() and not path.suffix),
        key=lambda path: int(path.name.split("-")[-1]),
    )
    if not paths:
        raise ValueError("At least one committed group is required.")
    groups = [(path, json.loads((path / "group.json").read_text())) for path in paths]
    epoch = groups[0][1]["timelineHostZero"]
    if any(group["sequence"] != i or group["timelineHostZero"] != epoch for i, (_, group) in enumerate(groups)):
        raise ValueError("Inconsistent group sequence or host-clock origin.")
    args.output.mkdir()
    report = [stitch(groups, name, args.output, epoch) for name in ("screen", "camera")]
    (args.output / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    for row in report:
        print(f"{row['source']}: {row['frames']} frames across {row['joins']} joins; "
              f"largest join step {row['maxJoinStepMilliseconds']:.1f} ms; "
              f"maximum timestamp error {row['maxTimestampErrorMilliseconds']:.2f} ms")


if __name__ == "__main__":
    main()
