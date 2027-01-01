// Analyze the real-time playback callback, using the same calculation online
// and when regenerating the sanitized summary from raw samples.
const peers = ["A", "B"];
const percentile = (values, p) => values.length
  ? [...values].sort((a, b) => a - b)[Math.ceil(values.length * p) - 1]
  : null;
export const stats = values => ({
  n: values.length,
  median: percentile(values, 0.5),
  p95: percentile(values, 0.95),
  max: values.length ? Math.max(...values) : null,
});
// Each clock round trip bounds the browser epoch offset. Include 1 ms for
// browser timer quantization. Chromium has a stable offset; WebKit can drift
// against the runner over minutes, so validate successive ten-second windows
// when a single offset does not satisfy every sample.
function interval(samples) {
  const lower = Math.max(...samples.map(s => s.calibration.offset - s.calibration.rtt / 2 - 1));
  const upper = Math.min(...samples.map(s => s.calibration.offset + s.calibration.rtt / 2 + 1));
  return lower <= upper
    ? { lower, upper, offset: (lower + upper) / 2, bound: (upper - lower) / 2 }
    : { lower, upper, offset: null, bound: null };
}

function hostCalibration(samples) {
  const fixed = interval(samples);
  if (fixed.offset !== null) {
    for (const sample of samples) sample.alignedOffset = fixed.offset;
    return { ...fixed, method: "fixed", windows: 1 };
  }
  const windows = new Map();
  for (const sample of samples) {
    const key = Math.floor((sample.hostBefore - samples[0].hostBefore) / 10000);
    if (!windows.has(key)) windows.set(key, []);
    windows.get(key).push(sample);
  }
  const bounds = [...windows.values()].map(items => {
    const bound = interval(items);
    for (const sample of items) sample.alignedOffset = bound.offset ?? sample.calibration.offset;
    return bound;
  });
  const offsets = bounds.map(bound => bound.offset);
  const maxStep = Math.max(0, ...offsets.slice(1).map((offset, i) => Math.abs(offset - offsets[i])));
  const verified = bounds.every(bound => bound.offset !== null) && maxStep <= 2;
  return {
    ...fixed, method: "ten-second-windows", windows: bounds.length, maxStep,
    offsetRange: verified ? [Math.min(...offsets), Math.max(...offsets)] : null,
    bound: verified ? Math.max(...bounds.map(bound => bound.bound)) : null,
  };
}

const events = samples => samples.flatMap(sample =>
  sample.events.map(event => ({ ...event, offset: sample.alignedOffset })));
const epoch = event =>
  event.clock.time - event.offset + (event.frame - event.clock.frame) * 1000 / event.clock.rate;
const confident = event => event.confidence.every(value => value > 2);

function directionMetrics(receiver, sender, index, start, end, maxLatency) {
  const all = events(receiver);
  const sent = new Map(events(sender).filter(e => e.type === "sent").map(e => [e.id, epoch(e)]));
  const played = all.filter(e =>
    e.type === "played" && confident(e) && sent.has(e.id) &&
    epoch(e) >= sent.get(e.id) - 10 && e.id % 2 === 1 - index);
  const firstSample = receiver.find(sample => sample.started);
  const joinMs = played.length
    ? epoch(played[0]) - (firstSample.started - firstSample.alignedOffset)
    : null;

  const expected = [...sent].filter(([, time]) => time >= start && time < end);
  const received = new Map();
  let outOfOrder = 0;
  let duplicates = 0;
  let previous = -1;
  for (const event of played) {
    if (received.has(event.id)) {
      duplicates++;
      continue;
    }
    if (event.id < previous) outOfOrder++;
    previous = event.id;
    received.set(event.id, epoch(event));
  }
  const latencies = expected.filter(([id]) => received.has(id))
    .map(([id, time]) => received.get(id) - time);
  const late = latencies.filter(value => value > maxLatency).length;
  const missing = expected.length - latencies.length;
  const steadyPlayed = played.filter(e => sent.get(e.id) >= start && sent.get(e.id) < end);
  const gaps = steadyPlayed.slice(1).map((event, i) => epoch(event) - epoch(steadyPlayed[i]));
  const rejected = all.filter(e => e.type === "played" &&
    (!confident(e) || !sent.has(e.id) || e.id % 2 !== 1 - index)).length;
  return {
    from: peers[1 - index], to: peers[index], joinMs,
    latencyMs: stats(latencies), expected: expected.length, late, missing,
    lateMissingPct: expected.length ? 100 * (late + missing) / expected.length : null,
    outOfOrder, duplicates, rejected,
    stallsOver1s: gaps.filter(gap => gap > 1000).length,
  };
}

function clockRange(samples, key) {
  const offsets = samples.filter(sample => sample[key]).map(sample => {
    const clock = sample[key];
    return clock.time - sample.alignedOffset - clock.frame * 1000 / clock.rate;
  });
  return offsets.length ? Math.max(...offsets) - Math.min(...offsets) : null;
}

function treeMetrics(samples, key) {
  const items = samples.filter(sample => sample[key]);
  const peakRSS = Math.max(0, ...items.map(sample => sample[key].rssMiB));
  const intervals = items.slice(1).map((sample, i) =>
    (sample[key].cpu - items[i][key].cpu) * 1000 / (sample.now - items[i].now));
  const meanCpu = items.length > 1
    ? (items.at(-1)[key].cpu - items[0][key].cpu) * 1000 / (items.at(-1).now - items[0].now)
    : null;
  return { meanCpu, cpuIntervals: stats(intervals), peakRSS };
}

function participantMetrics(samples, index, calibration) {
  const steady = samples.filter(sample => sample.phase === "steady");
  const idle = samples.filter(sample => sample.phase === "idle");
  const first = steady[0];
  const last = steady.at(-1);
  const kbps = steady.length > 1 && first.encoder && last.encoder
    ? (last.encoder.bytes - first.encoder.bytes) * 8 / (last.now - first.now)
    : null;
  const receiveKbps = steady.length > 1 && first.decoder && last.decoder
    ? (last.decoder.bytes - first.decoder.bytes) * 8 / (last.now - first.now)
    : null;
  const decoderCounters = first?.decoder && last?.decoder
    ? Object.fromEntries(["frames", "bytes", "underruns", "skips", "late", "errors", "stalls"]
      .map(key => [key, last.decoder[key] - first.decoder[key]]))
    : undefined;
  const idleTree = treeMetrics(idle, "tree");
  const busyTree = treeMetrics(steady, "tree");
  return {
    peer: peers[index], kbps, receiveKbps, decoderCounters,
    idleCpu: idleTree.meanCpu, busyCpu: busyTree.meanCpu,
    cpuIntervals: busyTree.cpuIntervals,
    incrementalCpu: busyTree.meanCpu === null || idleTree.meanCpu === null
      ? null : busyTree.meanCpu - idleTree.meanCpu,
    idlePeakRSS: idleTree.peakRSS, busyPeakRSS: steady.length ? busyTree.peakRSS : null,
    incrementalPeakRSS: steady.length && idle.length ? busyTree.peakRSS - idleTree.peakRSS : null,
    clockOffsetRangesMs: [clockRange(steady, "sourceClock"), clockRange(steady, "playbackClock")],
    hostCalibration: calibration,
    hostClockOffsetsMs: stats(samples.map(sample => sample.calibration.offset)),
    hostClockBoundsMs: stats(samples.map(sample => sample.calibration.rtt / 2)),
    sinkMode: samples.at(-1).sinkMode,
    catalog: samples.at(-1).catalog,
    selected: samples.at(-1).selected,
    processCounts: [...new Set(samples.map(sample => sample.tree.count))],
  };
}

export function measureVoice(row, result, samples) {
  const clean = row === "clean" || row === "probe";
  const wt = clean || row === "shaped" || row === "restore";
  const maxLatency = clean ? 200 : row === "shaped" ? 300 : 350;
  const maxLoss = clean ? 1 : 3;
  const joinLimit = clean || row === "shaped" ? 2000 : 5000;
  const { steadySeconds } = result;
  const calibrations = samples.map(hostCalibration);
  const first = samples.map(items => items.find(sample => sample.started));
  // The original measurement boundaries use the uncorrected page epoch.
  const correction = first.every(Boolean)
    ? Math.min(...first.map(s => s.started - s.alignedOffset)) - Math.min(...first.map(s => s.started))
    : 0;
  result.calibration = "host-interval-intersection-or-windowed";
  delete result.measurementBlocked;
  result.directions = samples.map((receiver, i) => directionMetrics(
    receiver, samples[1 - i], i, result.measuredStart + correction,
    result.measuredEnd + correction, maxLatency));
  result.participants = samples.map((items, i) => participantMetrics(items, i, calibrations[i]));
  const relay = samples[0].filter(s => s.phase === "steady" && s.relayTree);
  if (relay.length > 1) result.relay = treeMetrics(relay, "relayTree");

  for (const [i, direction] of result.directions.entries()) {
    const sender = result.participants[1 - i];
    const receiver = result.participants[i];
    const ranges = [sender.clockOffsetRangesMs[0], receiver.clockOffsetRangesMs[1]];
    direction.clockUncertaintyMs = [...ranges, sender.hostCalibration.bound, receiver.hostCalibration.bound].every(Number.isFinite)
      ? (ranges[0] + ranges[1]) / 2 + sender.hostCalibration.bound + receiver.hostCalibration.bound
      : null;
  }

  if (row === "bad-cert") {
    result.status = result.transports.every(t => !t.length) &&
      result.directions.every(d => d.joinMs === null) &&
      result.failures.every(f => f.length) ? "PASS" : "FAIL";
    return result;
  }
  const wanted = wt ? "webtransport" : "websocket";
  const transportOk = result.transports.every(t =>
    t.length === 1 && (row === "webkit" || t[0] === wanted));
  const joined = result.directions.every(d => d.joinMs !== null && d.joinMs <= joinLimit);
  const timingOk = !steadySeconds || result.directions.every(d =>
    d.latencyMs.p95 !== null && d.latencyMs.p95 <= maxLatency && d.lateMissingPct <= maxLoss);
  const resourceDataOk = !steadySeconds || row !== "clean" || result.participants.every(p =>
    [p.kbps, p.incrementalCpu, p.incrementalPeakRSS].every(Number.isFinite) &&
    p.processCounts.every(count => count > 0));
  const resourcesOk = resourceDataOk && (!steadySeconds || row !== "clean" || result.participants.every(p =>
    p.kbps >= 20 && p.kbps <= 64 && p.incrementalCpu <= 0.75 && p.incrementalPeakRSS <= 300));
  const stallsOk = row !== "webkit" || result.directions.every(d => d.stallsOver1s === 0);
  result.status = transportOk && joined && timingOk && resourcesOk && stallsOk ? "PASS" : "FAIL";
  const invalidMeasurement = steadySeconds && result.directions.every(d => d.joinMs !== null) &&
    result.directions.some(d => d.clockUncertaintyMs === null ||
      d.clockUncertaintyMs > 10 || d.expected < steadySeconds * 2 - 2);
  if (invalidMeasurement || !resourceDataOk) {
    result.measurementBlocked = true;
    // Transport and resource failures are independent of latency calibration.
    const missingFailure = result.directions.some(d => d.expected >= steadySeconds * 2 - 2 &&
      100 * d.missing / d.expected > maxLoss);
    result.status = !transportOk || (resourceDataOk && !resourcesOk) || missingFailure ? "FAIL" : "BLOCKED";
  }
  return result;
}
