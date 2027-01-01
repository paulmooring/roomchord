#!/usr/bin/env python3
"""Launch a disposable local desktop app and sample its process-tree idle resources."""
import argparse
import json
import subprocess
import time
from pathlib import Path

parser = argparse.ArgumentParser()
parser.add_argument("executable", type=Path)
parser.add_argument("--window-probe", type=Path, required=True)
parser.add_argument("--sample-seconds", type=float, default=10)
args = parser.parse_args()

def seconds(value):
    total = 0.0
    for part in value.split(":"):
        total = total * 60 + float(part)
    return total

def sample(root):
    processes = {}
    for line in subprocess.check_output(["ps", "-axo", "pid=,ppid=,rss=,time="], text=True).splitlines():
        pid, parent, rss, cpu = line.split()
        processes[int(pid)] = (int(parent), int(rss), seconds(cpu))
    tree = {root}
    while True:
        children = {pid for pid, (parent, _, _) in processes.items() if parent in tree}
        if children <= tree:
            break
        tree.update(children)
    proportional = []
    for pid in tree:
        try:
            for line in Path(f"/proc/{pid}/smaps_rollup").read_text().splitlines():
                if line.startswith("Pss:"):
                    proportional.append(int(line.split()[1]))
                    break
        except OSError:
            pass
    return (
        sum(processes[pid][1] for pid in tree if pid in processes) / 1024,
        sum(processes[pid][2] for pid in tree if pid in processes),
        len(tree),
        sum(proportional) / 1024 if len(proportional) == len(tree) else None,
    )

start = time.monotonic()
process = subprocess.Popen([str(args.executable)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
try:
    window_ms = None
    while time.monotonic() - start < 10:
        if process.poll() is not None:
            raise RuntimeError("app exited before startup observation")
        if subprocess.run([str(args.window_probe), str(process.pid)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0:
            window_ms = round((time.monotonic() - start) * 1000)
            break
        time.sleep(0.1)
    time.sleep(3)
    first = sample(process.pid)
    idle_start = time.monotonic()
    time.sleep(args.sample_seconds)
    second = sample(process.pid)
    assert process.poll() is None
    print(json.dumps({
        "window_ms": window_ms,
        "sample_seconds": round(time.monotonic() - idle_start, 2),
        "tree_rss_mib": round(second[0], 1),
        "tree_cpu_percent_one_core": round((second[1] - first[1]) / (time.monotonic() - idle_start) * 100, 2),
        "processes": second[2],
        "tree_pss_mib": round(second[3], 1) if second[3] is not None else None,
    }))
finally:
    process.terminate()
    process.wait(timeout=5)
