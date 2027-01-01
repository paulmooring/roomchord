#!/usr/bin/env python3
"""Loopback S7 relay/scale diagnostics. Raw logs remain ignored."""
import json
import os
from pathlib import Path
import signal
import statistics
import subprocess
import time

ROOT = Path(__file__).resolve().parent
os.chdir(ROOT)
RUN = Path(os.environ.get("S7_RAW", "results/raw/s7-host"))
RUN.mkdir(parents=True, exist_ok=False)
processes = []
summary = {"started": time.strftime("%Y-%m-%dT%H:%M:%S%z"), "topologies": {}, "scale": []}


def command(args, **kwargs):
    return subprocess.run(args, check=True, text=True, capture_output=True, **kwargs).stdout


def start(name, args):
    with (RUN / f"{name}.log").open("w") as log:
        process = subprocess.Popen(args, stdout=log, stderr=log)
    processes.append(process)
    return process


def request(port, path, tls=False):
    args = ["curl", "-fsS", "--max-time", "1"]
    if tls:
        args += ["--cacert", "certs/localhost.pem"]
    return command(args + [f"{'https' if tls else 'http'}://127.0.0.1:{port}{path}"])


def ready(process, port):
    deadline = time.monotonic() + 8
    while time.monotonic() < deadline:
        if process.poll() is not None:
            raise RuntimeError(f"relay exited: {process.returncode}")
        try:
            request(port, "/certificate.sha256", True)
            return
        except subprocess.CalledProcessError:
            time.sleep(.025)
    raise RuntimeError("relay readiness deadline")


def relay(name, port, internal, prefix="spike", embedded=False, auth_url=None):
    config = RUN / f"{name}.toml"
    config.write_text(Path("relay.toml").read_text().replace("4443", str(port)).replace('public = "spike"', f'public = "{prefix}"') + f'''
[limits.client]
announces = 2
[cache]
capacity = "32MiB"
duration = "1s"
[internal]
listen = "127.0.0.1:{internal}"
''')
    if auth_url:
        config.write_text(config.read_text().replace(f'public = "{prefix}"', f'url = "{auth_url}"'))
    begin = time.monotonic()
    p = start(name, ["target/release/embedded-relay" if embedded else "bin/bin/moq-relay", str(config)])
    ready(p, port)
    return p, (time.monotonic()-begin)*1000


def stop(p, sig=signal.SIGINT):
    if p.poll() is None:
        p.send_signal(sig)
        try:
            p.wait(timeout=14)
        except subprocess.TimeoutExpired:
            p.kill()
            p.wait()
    return p.returncode


def peer(name, port, publish=(), subscribe=(), principal=None):
    return start(name, ["target/release/s7-peer", json.dumps({
        "url": f"https://127.0.0.1:{port}" + (f"?principal={principal}" if principal else ""), "publish": publish, "subscribe": subscribe
    })])


def events(name):
    result = []
    for line in (RUN / f"{name}.log").read_text().splitlines():
        try:
            result.append(json.loads(line))
        except ValueError:
            pass
    return result


def sample(p):
    rss, cpu = command(["ps", "-o", "rss=,time=", "-p", str(p.pid)]).split()
    return {"time": time.monotonic(), "rssMiB": int(rss)/1024,
            "cpuSeconds": sum(float(x)*60**i for i, x in enumerate(reversed(cpu.split(":"))))}


def resources(samples):
    cores = [(b["cpuSeconds"]-a["cpuSeconds"])/(b["time"]-a["time"]) for a,b in zip(samples,samples[1:])]
    return {"samples":len(samples), "meanCores": statistics.mean(cores), "peakCores":max(cores),
            "peakRSSMiB":max(s["rssMiB"] for s in samples), "lastRSSMiB":samples[-1]["rssMiB"]}


def collect(p, seconds):
    samples = []
    for _ in range(seconds+1):
        samples.append(sample(p))
        time.sleep(1)
    return samples


def save():
    Path(os.environ.get("S7_SUMMARY", "results/s7-host-summary.json")).write_text(json.dumps(summary, indent=2)+"\n")


def received(name):
    return {e["path"]:e["bytes"] for e in events(name) if e["kind"]=="received"}


def topology(name, embedded, port, internal):
    p, startup = relay(name, port, internal, embedded=embedded)
    idle = collect(p, 10)
    (RUN / f"{name}-idle.json").write_text(json.dumps(idle))
    a = peer(name+"-a",port,["spike/A/voice"])
    b = peer(name+"-b",port,["spike/B/voice"])
    w = peer(name+"-watch",port,subscribe=["spike/A/voice","spike/B/voice"])
    time.sleep(5)
    allowed = received(name+"-watch")
    offender = peer(name+"-over",port,["spike/over/1","spike/over/2","spike/over/3"])
    time.sleep(3)
    quota = events(name+"-over")
    control_after = received(name+"-watch")
    metrics = request(internal,"/metrics")
    (RUN/f"{name}-metrics.txt").write_text(metrics)
    canary = request(4451,"/health") if embedded else None
    for client in [a,b,w,offender]:
        stop(client)
    begin = time.monotonic()
    if embedded:
        p.send_signal(signal.SIGUSR1)
        time.sleep(.5)
        canary_after = request(4451,"/health")
        p.wait(timeout=14)
    else:
        stop(p,signal.SIGTERM)
        canary_after = None
    summary["topologies"][name] = {
        "startupMs":startup, "idle":resources(idle), "sharedAudienceBytes":allowed,
        "quotaEvents":quota, "healthyWatcherAfterQuota":control_after,
        "cacheGauges":[line for line in metrics.splitlines() if line.startswith("moq_relay_cache_")],
        "canaryAfterQuota":canary,"canaryAfterRelayStop":canary_after,
        "shutdownMsIncludingCanary":(time.monotonic()-begin)*1000,"exit":p.returncode}
    save()


def isolation():
    a,_ = relay("isolated-a",4443,4463,prefix="spike/A")
    b,_ = relay("isolated-b",4445,4465,prefix="spike/B")
    clients = [peer("iso-pub-a",4443,["spike/A/voice"]),
               peer("iso-pub-b",4445,["spike/B/voice"]),
               peer("iso-watch-a",4443,subscribe=["spike/A/voice","spike/B/voice"]),
               peer("iso-watch-b",4445,subscribe=["spike/B/voice"])]
    time.sleep(7)
    summary["isolation"] = {"a":received("iso-watch-a"),"b":received("iso-watch-b"),
                            "aEvents":events("iso-watch-a")[-8:]}
    for p in clients+[a,b]:
        stop(p)
    save()


def scale():
    p,_ = relay("scale",4443,4463)
    idle = collect(p, 5)
    summary["scaleIdle"] = resources(idle)
    for n in [10,25,50]:
        prefix = f"scale-{n}"
        paths = [f"spike/load/{i}" for i in range(n)]
        publishers = [peer(f"{prefix}-p{i}",4443,[path]) for i,path in enumerate(paths)]
        watchers = [peer(f"{prefix}-w{i}",4443,subscribe=paths) for i in range(2)]
        time.sleep(10)
        before = [received(f"{prefix}-w{i}") for i in range(2)]
        start_time = time.monotonic()
        samples = collect(p,int(os.environ.get("S7_SCALE_SECONDS","60")))
        seconds = time.monotonic()-start_time
        after = [received(f"{prefix}-w{i}") for i in range(2)]
        joins = [e["ms"] for i in range(n) for e in events(f"{prefix}-p{i}") if e["kind"]=="joined"]
        payload = sum(sum(v-before[i].get(k,0) for k,v in values.items()) for i,values in enumerate(after))
        summary["scale"].append({"publishers":n,"joined":len(joins),"joinMedianMs":statistics.median(joins) if joins else None,
                                 "joinMaxMs":max(joins,default=None),"subscriberTracks":[len(x) for x in after],
                                 "measuredSeconds":seconds,"egressPayloadMbps":payload*8/seconds/1e6,
                                 "relay":resources(samples)})
        (RUN/f"{prefix}-samples.json").write_text(json.dumps(samples))
        (RUN/f"{prefix}-metrics.txt").write_text(request(4463,"/metrics"))
        for client in watchers+publishers:
            stop(client)
        save()
        time.sleep(3)
    stop(p)


def interrupted(signum, frame):
    raise KeyboardInterrupt


signal.signal(signal.SIGTERM, interrupted)
signal.signal(signal.SIGINT, interrupted)


if __name__ == "__main__":
    try:
        topology("standalone",False,4443,4463)
        topology("embedded",True,4445,4465)
        isolation()
        scale()
    finally:
        for p in reversed(processes):
            stop(p)
        summary["ended"] = time.strftime("%Y-%m-%dT%H:%M:%S%z")
        save()
