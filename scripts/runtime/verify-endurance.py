"""Audit a completed endurance run without modifying any original files."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
from pathlib import Path
import subprocess
import sys

parser = argparse.ArgumentParser()
parser.add_argument("run", type=Path)
parser.add_argument("--workers", type=int, default=4)
args = parser.parse_args()
run = args.run
summary = json.loads((run/"run-summary.json").read_text())
sources = {"screen": "video", "camera": "video", "system_audio": "audio", "microphone": "audio"}
groups = sorted((run/"segments").glob("group-*/group.json"), key=lambda path: int(path.parent.name.split("-")[1]))
errors = []
def check(condition, message):
    if not condition: errors.append(message)
check(summary["exitCode"] == 0 and summary["stopSentAfterTarget"] and summary["failure"] is None, "Native capture did not complete its timed interval.")
check(len(groups) >= 2400 if summary["targetSeconds"] >= 7200 else len(groups)>0, f"Insufficient committed groups: {len(groups)}")
check(not list((run/"segments").glob("*.part")), "Unfinalized staged groups remain.")
epoch = None
totals = {s: {"count": 0, "buffers": 0, "bytes": 0, "first": None, "last": None, "validEnd": None, "maxRolloverStepMs": 0.0, "maxAudioGapMs": 0.0, "maxAudioOverlapMs": 0.0, "audioGapCountOver1ms": 0, "minFullGroupBuffers": None} for s in sources}
jobs = []
for index, path in enumerate(groups):
    try:
        m = json.loads(path.read_text())
        if epoch is None: epoch = m["timelineHostZero"]
        check(m["sequence"] == index and m["timelineHostZero"] == epoch and m["startSeconds"] == index * 3, f"Group {index}: non-contiguous origin/sequence")
        check({track["source"] for track in m["tracks"]} == set(sources) and len(m["tracks"]) == 4, f"Group {index}: wrong source set")
        for track in m["tracks"]:
            source = track["source"]
            row = totals[source]
            file = path.parent / track["file"]
            start, end = track["firstHostPTS"], track["lastHostPTS"]
            check(epoch + index*3 <= start <= end < epoch + (index+1)*3, f"Group {index}/{source}: invalid range")
            if index < len(groups)-1:
                check(end-start >= 2.5, f"Group {index}/{source}: insufficient time coverage")
                row["minFullGroupBuffers"] = track["buffers"] if row["minFullGroupBuffers"] is None else min(row["minFullGroupBuffers"], track["buffers"])
            if row["last"] is not None:
                step = 1000*(start-row["last"])
                check(0 < step <= 150, f"Group {index}/{source}: rollover PTS step {step:.3f} ms")
                row["maxRolloverStepMs"] = max(row["maxRolloverStepMs"], step)
            if row["validEnd"] is not None:
                gap = 1000*(start-row["validEnd"])
                row["maxAudioGapMs"] = max(row["maxAudioGapMs"], gap)
                row["maxAudioOverlapMs"] = max(row["maxAudioOverlapMs"], -gap)
                row["audioGapCountOver1ms"] += gap > 1
            if sources[source]=="audio":
                check(track.get("validHostEndPTS", 0) > end, f"Group {index}/{source}: missing valid audio end")
            row["validEnd"] = track.get("validHostEndPTS")
            row["first"] = start if row["first"] is None else row["first"]
            row["last"] = end
            row["count"] += 1
            row["buffers"] += track["buffers"]
            row["bytes"] += file.stat().st_size
            jobs.append((file, source, track["sha256"]))
    except Exception as exc:
        errors.append(f"{path}: {exc}")

def decode(job):
    file, source, digest = job
    with file.open("rb") as data:
        if hashlib.file_digest(data, "sha256").hexdigest()!=digest:
            return f"{file}: checksum mismatch"
    probe = subprocess.run(["ffprobe","-v","error","-show_entries","stream=codec_type","-of","json",file], capture_output=True)
    if probe.returncode or [s.get("codec_type") for s in json.loads(probe.stdout)["streams"]] != [sources[source]]:
        return f"{file}: wrong or unreadable media stream"
    command = ["ffmpeg","-v","error","-nostdin","-xerror","-threads","1","-i",file]
    if sources[source]=="video":
        command += ["-fps_mode","passthrough","-enc_time_base","demux"]
    result = subprocess.run(command + ["-f","null","-"],capture_output=True)
    if result.returncode:
        return f"{file}: decode failed {result.stderr.decode(errors='replace')[:400]}"

with ThreadPoolExecutor(max_workers=args.workers) as executor:
    for i, err in enumerate(executor.map(decode, jobs), 1):
        if err: errors.append(err)
        if i%400==0:
            print(f"Checked {i}/{len(jobs)} original media files; {len(errors)} issues", flush=True)
for source, row in totals.items():
    if row["first"] is not None:
        row["durationSeconds"] = (row["validEnd"] or row["last"]) - row["first"]
        if summary["targetSeconds"] >= 7200:
            check(row["durationSeconds"] >= 7200, f"{source}: duration below two hours")
        check(row["audioGapCountOver1ms"] == 0, f"{source}: audio gaps >1ms at {row['audioGapCountOver1ms']} joins")
timing = json.loads((run/"timing.json").read_text()) if (run/"timing.json").exists() else {}
for source, row in timing.items():
    check(row["outOfOrder"] == 0 and row["unavailableClock"] == 0, f"{source}: source-clock errors")
report = {"groups":len(groups), "originalFiles":len(jobs), "sourceSummary": totals, "sourceTiming": timing, "capture":summary, "errors":errors}
(run/"verification.json").write_text(json.dumps(report,indent=2)+"\n")
print(json.dumps({k:v for k,v in report.items() if k!="errors"},indent=2),flush=True)
print(f"Issues: {len(errors)}",flush=True)
if errors:
    print("\n".join(errors[:20]),flush=True)
    sys.exit(1)
