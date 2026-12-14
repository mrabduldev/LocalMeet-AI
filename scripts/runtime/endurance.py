"""Two-hour production-path isolated live recording supervisor."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time

parser = argparse.ArgumentParser()
parser.add_argument("run", type=Path)
parser.add_argument("--seconds", type=int, default=7205)
parser.add_argument("--mic-id", help="Explicit AVFoundation microphone ID; avoid system default changes.")
parser.add_argument("--camera-id", help="Explicit AVFoundation camera ID.")
args = parser.parse_args()
root = Path(__file__).resolve().parents[2]
run = args.run.resolve()
run.mkdir(mode=0o700)
helper = root / "target/LocalMeet Capture Bridge.app/Contents/MacOS/CaptureProbe"
fixture = root / "target/LocalMeet Tone Fixture.app/Contents/MacOS/ToneFixture"
options = {"systemAudio": True, "camera": True, "microphone": True, "isolateToneFixture": True}
if args.mic_id: options["microphoneDevice"] = args.mic_id
if args.camera_id: options["cameraDevice"] = args.camera_id
(run/"capture-options.json").write_text(json.dumps(options, indent=2)+"\n")
output = run / "capture.log"
errors = run / "capture-errors.log"
expected = {"screen", "system_audio", "camera", "microphone"}
start = None
failure = None
stop_sent = False
peak_rss = peak_cpu = count = 0
low_disk = 15 * 1024**3
with (run/"fixture.log").open("wb") as fixture_log, output.open("wb") as out, errors.open("wb") as err, (run/"telemetry.jsonl").open("w", buffering=1) as telemetry:
    fixture_proc = subprocess.Popen([fixture, "--endurance"], stdout=fixture_log, stderr=subprocess.STDOUT)
    child = None
    try:
        time.sleep(2)
        if fixture_proc.poll() is not None:
            raise RuntimeError("Synthetic tone window failed to start.")
        child = subprocess.Popen([helper, "--record-desktop", run, json.dumps(options)], stdin=subprocess.PIPE, stdout=out, stderr=err)
        launched = time.monotonic()
        print("Waiting for capture permissions and isolated Tone Fixture selection...", flush=True)
        last_new = launched
        last_count = 0
        next_sample = launched
        last_report = -300
        while child.poll() is None:
            now = time.monotonic()
            if start is None and "LOCALMEET recording" in output.read_text(errors="replace"):
                start = now
                last_new = now
                print(f"Actual native recording started; {args.seconds}-second timed run.", flush=True)
            if start is None and now - launched > 240:
                failure = "Picker/permissions timed out."
                break
            if fixture_proc.poll() is not None:
                failure = "Synthetic fixture quit unexpectedly."
                break
            if start is not None:
                elapsed = now - start
                if elapsed >= args.seconds:
                    child.stdin.write(b"stop\n")
                    child.stdin.flush()
                    stop_sent = True
                    print("Full timed interval elapsed; finalizing.", flush=True)
                    break
                if now >= next_sample:
                    next_sample = now + 5
                    groups = sorted((run/"segments").glob("group-*/group.json"))
                    count = len(groups)
                    if count != last_count:
                        last_new = now
                        last_count = count
                    if elapsed > 30 and now - last_new > 22:
                        failure = "Committed group count stalled (>22 seconds)."
                        break
                    if count > 0:
                        newest = run/"segments"/f"group-{count-1}"/"group.json"
                        manifest = json.loads(newest.read_text())
                        if {t["source"] for t in manifest["tracks"]} != expected:
                            failure = "Unexpected group source set."
                            break
                    free = shutil.disk_usage(run).free
                    if free < low_disk:
                        failure = "Disk safety floor reached."
                        break
                    ps = subprocess.run(["ps", "-p", str(child.pid), "-o", "rss=,%cpu="], capture_output=True, text=True)
                    cols = ps.stdout.split()
                    rss, cpu = (int(cols[0]), float(cols[1])) if len(cols) == 2 else (0, 0.0)
                    peak_rss, peak_cpu = max(peak_rss, rss), max(peak_cpu, cpu)
                    telemetry.write(json.dumps({"elapsedSeconds": elapsed, "committedGroups": count, "rssKiB": rss, "cpuPercent": cpu, "freeBytes": free})+"\n")
                    if elapsed - last_report >= 300 or (elapsed >= 30 and last_report < 30):
                        last_report = elapsed
                        print(f"{elapsed:.1f}s: {count} committed groups, RSS {rss/1024:.1f} MiB, CPU {cpu:.1f}%, free {free/1024**3:.1f} GiB", flush=True)
            time.sleep(1)
        if child.poll() is None and not stop_sent:
            child.stdin.write(b"stop\n")
            child.stdin.flush()
        try:
            status = child.wait(timeout=40)
        except subprocess.TimeoutExpired:
            child.terminate()
            status = child.wait(timeout=10)
            failure = failure or "Finalization timed out."
        elapsed = None if start is None else time.monotonic()-start
        result = {"exitCode": status, "stopSentAfterTarget": stop_sent, "elapsedIncludingFinalization": elapsed,
                  "peakSampledRSSKiB": peak_rss, "peakSampledCPUPercent": peak_cpu, "failure": failure,
                  "committedGroups": len(list((run/"segments").glob("group-*/group.json"))), "targetSeconds": args.seconds}
        (run/"run-summary.json").write_text(json.dumps(result, indent=2)+"\n")
        print(json.dumps(result), flush=True)
        if status != 0 or failure or not stop_sent:
            sys.exit(1)
    finally:
        if child and child.poll() is None:
            child.terminate()
            child.wait(timeout=10)
        fixture_proc.terminate()
        try:
            fixture_proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            fixture_proc.kill()
