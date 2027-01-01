#!/usr/bin/env python3
"""Fedora F3: isolated virtual sink playback and monitor capture."""
import datetime
import json
import math
import os
from pathlib import Path
import signal
import subprocess
import sys
import threading
import time
import wave

import numpy as np

ROOT = Path(__file__).resolve().parent / "results"
RAW = ROOT / "raw-f3"
RATE = 48000
PERIOD = 0.5
BASE = {"game": 400, "unrelated": 2000, "mic": 3600}
FLAGS = {"node.dont-reconnect": True, "node.dont-fallback": True,
         "node.dont-move": True}
PROCESSES = []
MODULES = []
EVENTS = {}
GRAPH = {}
SCHEDULES = {}


def now():
    return time.monotonic()


def pactl(*args):
    return subprocess.check_output(["pactl", *args], text=True).strip()


def inventory():
    return {kind: sorted(line.split()[1] for line in pactl("list", "short", kind).splitlines())
            for kind in ("sinks", "sources")}


def make_wave(name):
    path = RAW / f"{name}.wav"
    with wave.open(str(path), "wb") as out:
        out.setparams((2, 2, RATE, 0, "NONE", "not compressed"))
        for seq in range(360):
            frequencies = [BASE[name]] * 2 + [BASE[name] + 100 * (int(d) + 1)
                                              for d in f"{seq:03}"]
            samples = bytearray()
            for freq in frequencies:
                for i in range(960):
                    sample = int(14000 * math.sin(2 * math.pi * freq * i / RATE))
                    samples.extend(sample.to_bytes(2, "little", signed=True))
                    samples.extend((-sample).to_bytes(2, "little", signed=True))
            samples.extend(bytes((RATE // 2 - 4800) * 4))
            out.writeframes(samples)
    return path


def load(name):
    module = pactl("load-module", "module-null-sink", f"sink_name=spec009_{name}",
                   "rate=48000", "channels=2", "channel_map=front-left,front-right",
                   "format=s16le")
    MODULES.append(module)
    (RAW / "modules.json").write_text(json.dumps(MODULES))
    return module


def stop(proc):
    if proc.poll() is None:
        proc.kill()
    proc.wait(timeout=5)


def play(name, route, label):
    assert f"spec009_{route}" in inventory()["sinks"]
    # Native explicit target plus WirePlumber no-fallback/no-reconnect policy.
    props = {**FLAGS, "node.name": f"spec009_f3_{label}",
             "application.name": f"spec009_f3_{label}"}
    start = now()
    proc = subprocess.Popen(["pw-cat", "--playback", "--target", f"spec009_{route}",
                             "--latency", "20ms", "--properties", json.dumps(props),
                             str(RAW / f"{name}.wav")],
                            stdout=subprocess.DEVNULL,
                            stderr=(RAW / f"{label}.stderr").open("wb"))
    PROCESSES.append(proc)
    SCHEDULES[label] = start
    (RAW / f"{label}-schedule.json").write_text(json.dumps([
        {"sequence": i, "monotonic": start + i * PERIOD} for i in range(360)]))
    return proc


class Capture:
    def __init__(self, name):
        self.name = name
        self.chunks = []
        self.proc = subprocess.Popen(
            ["parec", "-d", f"spec009_{name}.monitor", "--format=s16le",
             "--rate=48000", "--channels=2", "--latency-msec=20",
             "--process-time-msec=10", "--client-name=spec009_f3_capture",
             "--stream-name=spec009_f3_" + name,
             *[f"--property={k}=true" for k in FLAGS]],
            stdout=subprocess.PIPE, stderr=(RAW / f"capture-{name}.stderr").open("wb"))
        PROCESSES.append(self.proc)
        self.thread = threading.Thread(target=self.read)
        self.thread.start()

    def read(self):
        offset = 0
        with (RAW / f"{self.name}.pcm").open("wb") as out:
            while data := os.read(self.proc.stdout.fileno(), 65536):
                timestamp = now()
                out.write(data)
                offset += len(data)
                self.chunks.append((offset // 4, timestamp))
        self.eof = now()

    def finish(self):
        stop(self.proc)
        self.thread.join(timeout=5)
        assert not self.thread.is_alive()
        (RAW / f"{self.name}-chunks.json").write_text(json.dumps(self.chunks))


def graph(label):
    # Keep only experiment node names, IDs, and their target names in aggregates.
    sinks = {str(x["index"]): x["name"] for x in json.loads(pactl("-f", "json", "list", "sinks"))}
    sources = {str(x["index"]): x["name"] for x in json.loads(pactl("-f", "json", "list", "sources"))}
    rows = []
    for kind, destination, names in (("sink-inputs", "sink", sinks),
                                     ("source-outputs", "source", sources)):
        for item in json.loads(pactl("-f", "json", "list", kind)):
            props = item["properties"]
            if not any("spec009_f3" in str(props.get(k, "")) for k in
                       ("node.name", "application.name", "media.name")):
                continue
            target = names[str(item[destination])]
            assert target.startswith("spec009_"), (kind, target)
            rows.append({"kind": kind, "index": item["index"], "target": target,
                         "name": props.get("node.name", props.get("media.name")),
                         "flags": {k: props.get(k) for k in FLAGS}})
    GRAPH[label] = rows
    print(label, rows, flush=True)
    return rows


def pause(seconds):
    time.sleep(seconds)


def event(name):
    EVENTS[name] = now()


def capture_run(active_edge=False):
    if not active_edge:
        for name in BASE:
            make_wave(name)
    baseline = inventory()
    assert not any("spec009_" in n for names in baseline.values() for n in names)
    started = datetime.datetime.now().astimezone().isoformat()
    game_capture = None
    try:
        game_module = load("game")
        load("unrelated")
        load("mic")
        pause(0.5)
        assert all(f"spec009_{n}.monitor" in inventory()["sources"] for n in BASE)
        game_capture = Capture("game")
        pause(0.5)
        game = play("game", "game", "initial")
        unrelated = play("unrelated", "unrelated", "unrelated")
        mic = play("mic", "mic", "mic")
        pause(2)
        assert len(graph("steady")) == 4
        event("steady_start")
        if not active_edge:
            pause(90)
        other_capture = Capture("unrelated")
        mic_capture = Capture("mic")
        pause(1)
        assert len(graph("controls")) == 6
        if not active_edge:
            pause(31)
        event("steady_end")
        if not active_edge:
            other_capture.finish()
            mic_capture.finish()
        event("wrong_stop")
        stop(game)
        wrong = play("game", "unrelated", "wrong")
        pause(3)
        graph("wrong_route")
        event("restore")
        stop(wrong)
        game = play("game", "game", "restored")
        pause(1 if active_edge else 4)
        graph("restored")
        if active_edge:
            pause(max(0, SCHEDULES["restored"] + 2.07 - now()))
        event("kill")
        stop(game)
        pause(3)
        graph("killed")
        event("restart")
        game = play("game", "game", "restarted")
        pause(1 if active_edge else 4)
        graph("restarted")
        if active_edge:
            pause(max(0, SCHEDULES["restarted"] + 2.07 - now()))
        event("revoke")
        pactl("unload-module", game_module)
        event("unload_return")
        MODULES.remove(game_module)
        pause(2)
        event("revoke_observed")
        EVENTS["revoke_capture_exit_code"] = game_capture.proc.poll()
        EVENTS["revoke_player_exit_code"] = game.poll()
        graph("revoked")
        game_capture.finish()
        EVENTS["capture_eof"] = game_capture.eof
        stop(game)
        if active_edge:
            other_capture.finish()
            mic_capture.finish()
    finally:
        cleanup_errors = []
        for proc in PROCESSES:
            try:
                stop(proc)
            except Exception as error:
                cleanup_errors.append(f"PID {proc.pid}: {error}")
        for module in reversed(MODULES):
            try:
                pactl("unload-module", module)
            except Exception as error:
                cleanup_errors.append(f"module {module}: {error}")
        after = inventory()
        # Raw baseline includes local device names; published aggregates redact them.
        (RAW / "baseline.json").write_text(json.dumps({"before": baseline, "after": after}, indent=2))
        (RAW / "events.json").write_text(json.dumps(EVENTS, indent=2))
        (RAW / "graph.json").write_text(json.dumps(GRAPH, indent=2))
        print("cleanup", baseline == after, flush=True)
        if cleanup_errors:
            raise RuntimeError("Cleanup failures: " + "; ".join(cleanup_errors))
        assert baseline == after
    return started, datetime.datetime.now().astimezone().isoformat(), baseline == after


if __name__ == "__main__":
    active_edge = sys.argv[1:] == ["--active-edge"]
    if active_edge:
        original = RAW
        RAW = RAW / "active-edge"
        RAW.mkdir(parents=True, exist_ok=True)
        for name in BASE:
            link = RAW / f"{name}.wav"
            if not link.exists():
                link.symlink_to(original / f"{name}.wav")
    RAW.mkdir(parents=True, exist_ok=True)

    def terminate(*_):
        raise SystemExit(1)

    signal.signal(signal.SIGTERM, terminate)
    started, ended, clean = capture_run(active_edge)
    (RAW / "run.json").write_text(json.dumps({"started": started, "ended": ended,
                                             "baseline_restored": clean}))
