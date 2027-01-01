#!/usr/bin/env python3
"""Offline numbered-pulse detection and receipt-time analysis for F3."""
import json
import wave
from pathlib import Path

import numpy as np

ROOT = Path(__file__).resolve().parent / "results"
RAW = ROOT / "raw-f3"
RATE = 48000
BLOCK = 480  # 10 ms, all fixture frequencies fall on FFT bins.
BASE = {"game": 400, "unrelated": 2000, "mic": 3600}
THRESHOLD = 0.08


def read(name):
    return json.loads((RAW / name).read_text())


def stats(values):
    if len(values) == 0:
        return None
    return {key: round(float(value), 3) for key, value in
            zip(("min", "median", "p95", "max"), np.percentile(values, [0, 50, 95, 100]))}


def analyze(name):
    samples = np.fromfile(RAW / f"{name}.pcm", dtype="<i2").reshape(-1, 2)
    chunks = np.array(read(f"{name}-chunks.json"))
    ends = chunks[:, 0]
    times = chunks[:, 1]

    def receipt(position):
        index = min(np.searchsorted(ends, position, side="right"), len(ends) - 1)
        return times[index] - (ends[index] - position) / RATE

    count = len(samples) // BLOCK
    # Each 10 ms window is evaluated on both channels, retaining the higher amplitude.
    amplitudes = {source: [] for source in BASE}
    for start in range(0, count, 1000):
        section = samples[start * BLOCK:min(start + 1000, count) * BLOCK]
        spectrum = np.abs(np.fft.rfft(section.reshape(-1, BLOCK, 2), axis=1)) * (2 / BLOCK / 32768)
        for source, freq in BASE.items():
            amplitudes[source].extend(spectrum[:, freq // 100, :].max(axis=1))
    block_times = np.array([receipt(i * BLOCK) for i in range(count)])
    pulses = {}
    sustained = {}
    for source, freq in BASE.items():
        amp = np.array(amplitudes[source])
        sustained[source] = np.median(np.stack([amp[:-2], amp[1:-1], amp[2:]]), axis=0)
        active = np.flatnonzero(amp > THRESHOLD)
        groups = np.split(active, np.where(np.diff(active) > 1)[0] + 1)
        pulses[source] = []
        for group in groups:
            if len(group) < 3:
                continue
            # Refine the leading edge within the first carrier window. Use the
            # center 10 ms of each 20 ms digit to avoid edge transients.
            onset = int(group[0]) * BLOCK
            left = max(0, onset - BLOCK)
            segment = samples[left:onset + BLOCK, 0].astype(float)
            above = np.flatnonzero(np.abs(segment) > 1500)
            if len(above):
                onset = left + int(above[0])
            digits = []
            confidence = []
            for digit in range(3):
                start = onset + (45 + 20 * digit) * RATE // 1000
                window = samples[start:start + BLOCK, 0].astype(float)
                if len(window) != BLOCK:
                    break
                bins = np.abs(np.fft.rfft(window))[freq // 100 + 1:freq // 100 + 11]
                order = np.argsort(bins)
                digits.append(int(order[-1]))
                confidence.append(float(bins[order[-1]] / max(bins[order[-2]], 1)))
            if len(digits) == 3:
                pulses[source].append({"seq": 100 * digits[0] + 10 * digits[1] + digits[2],
                                       "time": receipt(onset), "end": receipt(onset + 4800),
                                       "confidence": min(confidence),
                                       "amplitude": float(np.max(amp[group]))})
    return pulses, sustained, block_times, stats(np.diff(np.r_[0, ends]) / RATE * 1000)


def active_edge():
    global RAW
    RAW = RAW / "active-edge"
    events = read("events.json")
    result = {**read("run.json"), "module_ids": read("modules.json"), "graph": read("graph.json")}
    for name in BASE:
        pulses, amplitudes, times, _ = analyze(name)
        game = pulses["game"]
        periods = {}
        for start, end in (("wrong_stop", "restore"), ("restore", "kill"),
                           ("kill", "restart"), ("restart", "revoke")):
            found = [p for p in game if events[start] <= p["time"] < events[end]
                     and p["confidence"] > 2]
            carrier = [p for p in game if events[start] <= p["time"] < events[end]]
            select = (times[:-2] >= events[start]) & (times[:-2] < events[end])
            periods[start] = {"complete_game_pulses": len(found),
                              "game_carrier_detections": len(carrier),
                              "max_sustained_game_carrier_amplitude": round(float(np.max(amplitudes["game"][select])), 6)
                              if np.any(select) else None,
                              "first_onset_ms": round((found[0]["time"] - events[start]) * 1000, 3)
                              if found else None}
        result[name] = periods
    pcm = np.fromfile(RAW / "game.pcm", dtype="<i2").reshape(-1, 2)
    chunks = np.array(read("game-chunks.json"))
    loud = np.flatnonzero(np.max(np.abs(pcm.astype(np.int32)), axis=1) > 1500)
    indices = np.minimum(np.searchsorted(chunks[:, 0], loud, side="right"), len(chunks) - 1)
    receipts = chunks[indices, 1]
    for start, end in (("kill", "restart"), ("revoke", "revoke_observed")):
        before_end = receipts[receipts < events[end]]
        result[start] = {"last_audio_chunk_relative_ms": round((before_end[-1] - events[start]) * 1000, 3),
                         "last_audio_in_100ms_before_event": bool(np.any((before_end >= events[start] - .1)
                                                                        & (before_end <= events[start]))),
                         "audio_chunks_after_event": int(len(np.unique(before_end[before_end > events[start]])))}
    result["revoke"].update({"capture_eof_ms": round((events["capture_eof"] - events["revoke"]) * 1000, 3),
                              "parec_exit_code": events["revoke_capture_exit_code"],
                              "player_exit_code": events["revoke_player_exit_code"],
                              "unload_command_ms": round((events["unload_return"] - events["revoke"]) * 1000, 3)})
    return result


def main():
    events = read("events.json")
    graph = read("graph.json")
    run = read("run.json")
    game, amps, times, chunk_ms = analyze("game")
    other, other_amps, _, _ = analyze("unrelated")
    mic, mic_amps, _, _ = analyze("mic")
    steady_start = events["steady_start"]
    steady_end = events["steady_end"]
    schedule = read("initial-schedule.json")
    expected = {p["sequence"]: p["monotonic"] for p in schedule
                if steady_start <= p["monotonic"] < steady_end}
    # Match by decoded ID, allowing the last scheduled pulse its full 250 ms deadline.
    matched = [p for p in game["game"] if p["seq"] in expected
               and steady_start <= p["time"] < steady_end + .25]
    delays = [(p["time"] - expected[p["seq"]]) * 1000 for p in matched]
    late = sum(not 0 <= delay <= 250 for delay in delays)
    missing = len(expected) - len(set(p["seq"] for p in matched))
    # The final scheduled marker may be truncated by the deliberate stop.
    # Retain the inclusive schedule score and separately check complete markers.
    full_expected = {seq: ts for seq, ts in expected.items() if ts + .1 + .25 <= steady_end}
    full_matched = [p for p in matched if p["seq"] in full_expected]
    select = (times[:-2] >= steady_start) & (times[:-2] < steady_end)
    selected = amps["game"][select]
    level = float(np.median(selected[selected > THRESHOLD]))
    # The phase-aligned source PCM is an independent calibration for
    # spectral leakage from the selected game's abrupt digit transitions.
    # Compare every sample (including silence) in the complete initial
    # periods against the WAV. Any residual is a conservative bound on
    # any additional signature, irrespective of its carrier frequency.
    pcm = np.fromfile(RAW / "game.pcm", dtype="<i2").reshape(-1, 2)
    with wave.open(str(RAW / "game.wav"), "rb") as fixture:
        reference = np.frombuffer(fixture.readframes(fixture.getnframes()), dtype="<i2").reshape(-1, 2)
    first = int(np.flatnonzero(pcm[:, 0])[0]) - 1
    period_frames = RATE // 2
    lo = min(full_expected) * period_frames
    hi = (max(full_expected) + 1) * period_frames
    residual = pcm[first + lo:first + hi].astype(np.int32) - reference[lo:hi]
    residual_peak = int(np.max(np.abs(residual)))
    # A full-scale sinusoidal correlation is bounded by twice peak error.
    residual_amp_bound = max(2 * residual_peak, 1) / 32768
    isolation = {}
    for source in ("unrelated", "mic"):
        unwanted = float(np.max(amps[source][select]))
        isolation[source] = {
            "max_sustained_amplitude": unwanted,
            "uncalibrated_carrier_attenuation_db": round(20 * np.log10(level / max(unwanted, 1 / 32768)), 2),
            "attenuation_db_lower_bound": round(20 * np.log10(level / residual_amp_bound), 2),
            "detections": sum(steady_start <= p["time"] < steady_end for p in game[source]),
        }
    controls = {}
    for source, detected, control_amps in (("unrelated", other, other_amps), ("mic", mic, mic_amps)):
        controls[source] = {"selected_pulses": len(detected[source]),
                            "game_pulses": len(detected["game"]),
                            "capture_seconds": round((RAW / f"{source}.pcm").stat().st_size / (RATE * 4), 3),
                            "max_sustained_amplitude": float(np.max(control_amps[source]))}

    def interval(label, start, end):
        pulses = [p for p in game["game"] if events[start] <= p["time"] < events[end]]
        return {"phase": label, "duration_s": round(events[end] - events[start], 3),
                "pulse_count": len(pulses), "sequence": [p["seq"] for p in pulses],
                "first_onset_ms": round((pulses[0]["time"] - events[start]) * 1000, 3) if pulses else None}

    phases = [interval("wrong route", "wrong_stop", "restore"),
              interval("restored", "restore", "kill"),
              interval("killed", "kill", "restart"),
              interval("restarted", "restart", "revoke")]
    stop_bounds = {}
    for action, end in (("wrong_stop", "restore"), ("kill", "restart"), ("revoke", "revoke_observed")):
        last = max((p["end"] for p in game["game"] if p["time"] < events[end] and p["confidence"] > 2), default=0)
        stop_bounds[action] = round(max(0, last - events[action]) * 1000, 3)
    # Any nonzero captured PCM after revoke, including truncated pulses.
    chunks = np.array(read("game-chunks.json"))
    audible = np.flatnonzero(np.max(np.abs(pcm.astype(np.int32)), axis=1) > 1500)
    last_sample = audible[-1]
    idx = min(np.searchsorted(chunks[:, 0], last_sample, side="right"), len(chunks) - 1)
    last_receipt = chunks[idx, 1]
    # Upper-bound receipt of any nontrivial PCM in each stop interval, even
    # when the last marker was cut short and failed the digit detector.
    audible_indices = np.searchsorted(chunks[:, 0], audible, side="right")
    audible_times = chunks[np.minimum(audible_indices, len(chunks) - 1), 1]
    last_audio = {}
    for action, end in (("wrong_stop", "restore"), ("kill", "restart"), ("revoke", "revoke_observed")):
        before_end = audible_times[audible_times < events[end]]
        last_audio[action] = round((before_end[-1] - events[action]) * 1000, 3)
    baseline = read("baseline.json")
    outcome = {**run, "baseline_counts": {k: len(v) for k,v in baseline["before"].items()},
               "last_audio_chunk_relative_to_event_ms": last_audio, "module_ids": read("modules.json"),
               "steady_seconds": round(steady_end - steady_start, 3),
               "expected_pulses": len(expected), "matched_pulses": len(matched),
               "missing": missing, "late_over_250ms": late,
               "late_or_missing_percent": round(100 * (late + missing) / len(expected), 3),
               "complete_window_expected": len(full_expected),
               "complete_window_matched": len(full_matched),
               "complete_window_sequence_integrity": [p["seq"] for p in full_matched] == sorted(full_expected),
               "inclusive_missing_ids": sorted(set(expected) - {p["seq"] for p in matched}),
               "source_calibration": {"compared_stereo_frames": len(residual), "peak_residual_lsb": residual_peak,
                                      "nonzero_residual_samples": int(np.count_nonzero(residual)),
                                      "correlation_floor_amplitude": residual_amp_bound},
               "digit_confidence_min": round(min(p["confidence"] for p in matched), 3),
               "schedule_to_receipt_ms": stats(delays), "capture_chunk_duration_ms": chunk_ms,
               "selected_sustained_amplitude": level, "isolation": isolation,
               "controls": controls, "phases": phases, "last_complete_pulse_after_event_ms": stop_bounds,
               "revoke": {"unload_command_ms": round((events["unload_return"] - events["revoke"]) * 1000, 3),
                          "last_nontrivial_audio_chunk_after_unload_request_ms": round((last_receipt - events["revoke"]) * 1000, 3),
                          "capture_eof_ms": round((events["capture_eof"] - events["revoke"]) * 1000, 3),
                          "parec_exit_code": events["revoke_capture_exit_code"],
                          "player_exit_code": events["revoke_player_exit_code"]},
               "graph": graph}
    if (RAW / "active-edge/run.json").exists():
        outcome["active_edge_followup"] = active_edge()
    (ROOT / "fedora-f3-summary.json").write_text(json.dumps(outcome, indent=2) + "\n")
    print(json.dumps({k: v for k,v in outcome.items() if k != "graph"}, indent=2))


if __name__ == "__main__":
    main()
