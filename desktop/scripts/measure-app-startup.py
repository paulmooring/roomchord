#!/usr/bin/env python3
"""Sample process-tree idle resources of a freshly launched or running desktop app."""
import argparse
import json
import os
import subprocess
import time
from pathlib import Path

parser = argparse.ArgumentParser()
parser.add_argument("executable", type=Path, nargs="?")
parser.add_argument("--pid", type=int, help="Sample an existing process without stopping it")
parser.add_argument("--window-probe", type=Path)
parser.add_argument("--sample-seconds", type=float, default=10)
parser.add_argument("--details", action="store_true", help="Include per-process Linux PSS and memory categories")
args = parser.parse_args()
if (args.executable is None) == (args.pid is None):
    parser.error("provide exactly one executable or --pid")
if args.executable is not None and args.window_probe is None:
    parser.error("--window-probe is required when launching an executable")
if args.pid is not None and args.pid <= 0:
    parser.error("--pid must be positive")
if args.sample_seconds <= 0:
    parser.error("--sample-seconds must be positive")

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
    if root not in processes:
        raise RuntimeError("sampled process exited")
    tree = {root}
    while True:
        children = {pid for pid, (parent, _, _) in processes.items() if parent in tree}
        if children <= tree:
            break
        tree.update(children)
    details = []
    memory_fields = ("Rss", "Pss", "Pss_Anon", "Pss_File", "Pss_Shmem", "Private_Clean", "Private_Dirty", "SwapPss")
    for pid in sorted(tree):
        values = {}
        try:
            for line in Path(f"/proc/{pid}/smaps_rollup").read_text().splitlines():
                field, _, value = line.partition(":")
                if field in memory_fields:
                    values[field] = round(int(value.split()[0]) / 1024, 2)
        except OSError:
            pass
        try:
            command = Path(f"/proc/{pid}/cmdline").read_bytes().split(b"\0", 1)[0]
            name = Path(os.fsdecode(command)).name if command else Path(f"/proc/{pid}/comm").read_text().strip()
        except OSError:
            name = "unknown"
        details.append({"pid": pid, "name": name, **values})
    proportional = [row["Pss"] for row in details if "Pss" in row]
    return (
        sum(processes[pid][1] for pid in tree if pid in processes) / 1024,
        sum(processes[pid][2] for pid in tree if pid in processes),
        len(tree),
        sum(proportional) if len(proportional) == len(tree) else None,
        details,
        {pid: processes[pid][2] for pid in tree if pid in processes},
    )

start = time.monotonic()
process = None
if args.executable is not None:
    process = subprocess.Popen([str(args.executable)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
root = process.pid if process is not None else args.pid
try:
    window_ms = None
    if process is not None:
        while time.monotonic() - start < 10:
            if process.poll() is not None:
                raise RuntimeError("app exited before startup observation")
            if subprocess.run([str(args.window_probe), str(root)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0:
                window_ms = round((time.monotonic() - start) * 1000)
                break
            time.sleep(0.1)
        time.sleep(3)
    first = sample(root)
    idle_start = time.monotonic()
    time.sleep(args.sample_seconds)
    second = sample(root)
    duration = time.monotonic() - idle_start
    result = {
        "window_ms": window_ms,
        "sample_seconds": round(duration, 2),
        "tree_rss_mib": round(second[0], 1),
        "tree_cpu_percent_one_core": round((second[1] - first[1]) / duration * 100, 2),
        "processes": second[2],
        "tree_pss_mib": round(second[3], 1) if second[3] is not None else None,
    }
    if args.details:
        result["process_memory_mib"] = second[4]
        result["process_cpu_percent_one_core"] = [
            {"pid": row["pid"], "name": row["name"], "percent": round((second[5][row["pid"]] - first[5].get(row["pid"], 0)) / duration * 100, 2)}
            for row in second[4] if row["pid"] in second[5]
        ]
        result["tree_pss_change_mib"] = round(second[3] - first[3], 1) if first[3] is not None and second[3] is not None else None
    print(json.dumps(result))
finally:
    if process is not None:
        process.terminate()
        process.wait(timeout=5)
