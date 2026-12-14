"""Sample a known local test process tree and its scratch size; no content is read."""
import argparse
import json
from pathlib import Path
import shutil
import subprocess
import time

parser = argparse.ArgumentParser()
parser.add_argument("pid", type=int)
parser.add_argument("root", type=Path)
args = parser.parse_args()
begin = time.monotonic()
with (args.root/"telemetry.jsonl").open("w", buffering=1) as out:
    while True:
        rows = []
        for line in subprocess.check_output(["ps","-axo","pid=,ppid=,rss=,%cpu="], text=True).splitlines():
            p,pp,rss,cpu = line.split()
            rows.append((int(p),int(pp),int(rss),float(cpu)))
        if not any(r[0] == args.pid for r in rows): break
        members = {args.pid}
        while True:
            previous = len(members)
            members.update(p for p,pp,r,c in rows if pp in members)
            if len(members) == previous: break
        sample = [r for r in rows if r[0] in members]
        result = subprocess.run(["du","-sk",str(args.root/"work")],capture_output=True,text=True)
        work = int(result.stdout.split()[0]) if result.returncode == 0 and result.stdout else 0
        out.write(json.dumps({"elapsedSeconds":time.monotonic()-begin, "processCount":len(sample), "aggregateRSSKiB":sum(r[2] for r in sample), "aggregateCPUPercent":sum(r[3] for r in sample), "workKiB":work,"freeBytes":shutil.disk_usage(args.root).free})+"\n")
        time.sleep(10)
