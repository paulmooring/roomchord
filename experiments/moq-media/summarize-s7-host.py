#!/usr/bin/env python3
"""Add derived, sanitized counters to the host summary from its raw samples."""
import json
import math
from pathlib import Path
import re
import os
import subprocess

raw = Path("results/raw/s7-host")
path = Path("results/s7-host-summary.json")
summary = json.loads(path.read_text())


def p95(values):
    return sorted(values)[math.ceil(.95*len(values))-1]


def read_events(file):
    for line in file.read_text().splitlines():
        try:
            yield json.loads(line)
        except ValueError:
            continue


for name, row in summary["topologies"].items():
    # Preserve upstream rejection terminology without endpoint/session IDs.
    log = (raw/f"{name}.log").read_text()
    row["relayTooManyRequests"] = "err=too many requests" in log
    row["drainLog"] = next((line.split("moq_relay::relay: ",1)[1]
                             for line in log.splitlines()
                             if "moq_relay::relay: drain ended" in line),None)

summary["isolation"]["rejectedRequests"]=[
    event for event in read_events(raw/"iso-watch-a.log")
    if event["kind"]=="subscription-ended" and event["path"]=="spike/B/voice"
]

for row in summary["scale"]:
    n=row["publishers"]
    samples=json.loads((raw/f"scale-{n}-samples.json").read_text())
    cores=[(b["cpuSeconds"]-a["cpuSeconds"])/(b["time"]-a["time"]) for a,b in zip(samples,samples[1:])]
    row["relay"]["p95Cores"]=p95(cores)
    joins=[e["ms"] for i in range(n) for e in read_events(raw/f"scale-{n}-p{i}.log") if e["kind"]=="joined"]
    row["joinP95Ms"]=p95(joins)
    metrics=(raw/f"scale-{n}-metrics.txt").read_text()
    row["activeSessions"]=int(re.search(r'^moq_relay_sessions_connected\{tier="",state="active"\} (\d+)',metrics,re.M)[1])
    row["cumulativeRelayPayloadBytes"]={
        role:int(re.search(r'^moq_relay_bytes_total\{tier="",role="'+role+r'"\} (\d+)',metrics,re.M)[1])
        for role in ["publisher","subscriber"]}
    row["cumulativeStaleBytes"]={
        role:int(re.search(r'^moq_relay_stale_bytes_total\{tier="",role="'+role+r'"\} (\d+)',metrics,re.M)[1])
        for role in ["publisher","subscriber"]}
    row["cacheUsedBytes"]=int(re.search(r'^moq_relay_cache_used_bytes (\d+)',metrics,re.M)[1])
    row["averageSampleIntervalSeconds"]=(samples[-1]["time"]-samples[0]["time"])/(len(samples)-1)

last=summary["scale"][-1]
idle=summary["scaleIdle"]
logical_cores=os.cpu_count()
memory_mib=int(subprocess.check_output(["sysctl","-n","hw.memsize"],text=True))/1024**2
summary["extrapolation"]={
    "referencePublishers":last["publishers"],"watchers":2,
    "meanCoresPerPublisherWithTwoWatcherLoad":(last["relay"]["meanCores"]-idle["meanCores"])/last["publishers"],
    "incrementalRSSMiBPerPublisherWithTwoWatcherLoad":(last["relay"]["peakRSSMiB"]-idle["peakRSSMiB"])/last["publishers"],
    "receivedKbpsPerDirectedSubscription":last["egressPayloadMbps"]*1000/(2*last["publishers"]),
    "hostLogicalCores":logical_cores,"hostMemoryMiB":memory_mib,
    "referenceMeanCoresPercentOfHost":100*last["relay"]["meanCores"]/logical_cores,
    "referencePeakRSSPercentOfHost":100*last["relay"]["peakRSSMiB"]/memory_mib,
    "scope":"Mac voice-only model; mixed video workload, 4-vCPU Linux budget and production sizing remain unmeasured",
}
path.write_text(json.dumps(summary,indent=2)+"\n")
