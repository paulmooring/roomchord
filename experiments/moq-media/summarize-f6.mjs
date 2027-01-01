// Preserve only numeric metrics, catalog geometry and codec/backend evidence.
import { readFileSync, writeFileSync } from "node:fs";
import { stats } from "./voice-measure.mjs";

const id = process.argv[2] ?? "fedora-f6";
const rows = {};
for (const row of ["f6-native", "f6-browser"]) {
  const dir = "results/raw/" + id + "-" + row;
  const trials = JSON.parse(readFileSync(dir + "/summary.json"));
  const environment = JSON.parse(readFileSync(dir + "/environment.jsonl", "utf8").trim().split("\n").at(-1));
  const steady = trials.find(t => t.name === "steady");
  const joinTrials = trials.filter(t => t.name.startsWith("join-"));
  const joins = stats(joinTrials.map(t => t.joinMs).filter(v => v !== null));
  const { backend, ...metrics } = steady;
  const backendEvidence = backend.map(b => Array.isArray(b) ? b.filter(s => /hardware|encoder preset/i.test(s)) : {
    configs: b.configs,
    properties: b.media.flatMap(m => (m.properties ?? []).filter(p => /EncoderName|DecoderName|IsPlatform/i.test(p.name))),
  });
  const good = steady.completed && steady.seconds >= 120 && !steady.errors.some(Boolean);
  const timing = good && steady.clockAlignment.every(c =>
    c.intersection && c.maxPerSampleBound + c.wallDelta < 1000/30) && steady.latencyMs.n > 0;
  const sourceFile = row === "f6-native" ? "steady-native.jsonl" : "steady-publisher.jsonl";
  const sourceSamples = readFileSync(dir + "/" + sourceFile, "utf8").trim().split("\n")
    .map(JSON.parse).filter(e => e.time >= steady.start && e.time <= steady.end)
    .filter(e => row === "f6-native" ? e.kind === "stats" : e.encoder)
    .map(e => ({time:e.time, frames:row === "f6-native" ? e.frames : e.encoder.frames}));
  const first = sourceSamples[0], last = sourceSamples.at(-1);
  const encoderFps = sourceSamples.length >= 2 ?
    (last.frames-first.frames)*1000/(last.time-first.time) : null;
  const verdict = (valid, pass) => !valid ? "BLOCKED" : pass ? "PASS" : "FAIL";
  const resource = r => verdict(good && r.samples > 1, r.cores.mean <= 2 && r.peakRSSMiB <= 750);
  const cells = {
    geometry: verdict(!!steady.catalog[0], steady.catalog[0]?.codedWidth === 1920 && steady.catalog[0]?.codedHeight === 1080 && steady.observedGeometry.includes("1920x1080")),
    fps: verdict(good, steady.distinctFps >= 29),
    windows: verdict(good, steady.windowCompliance >= .95),
    missingLate: verdict(timing, steady.missingLatePercent <= 5),
    joins: verdict(joinTrials.length >= 3, joins.n === joinTrials.length && joins.p95 <= 2000),
    latency: verdict(timing, steady.latencyMs.p95 <= 300),
    payload: verdict(good && steady.payloadMbps !== null, steady.payloadMbps >= 2.5 && steady.payloadMbps <= 5),
    publisherResources: resource(steady.publisherResources),
    watcherResources: resource(steady.watcherResources),
  };
  const browserRole = row === "f6-native" ? "watcher" : "publisher";
  const browserVersion = JSON.parse(readFileSync(dir + "/steady-" + browserRole + "-version.jsonl", "utf8").trim()).product;
  rows[row] = {environment, browserVersion, observer: row === "f6-native" ? "canvas paint" : "decode callback",
    joins, joinTrials: joinTrials.map(t => ({name:t.name, joinMs:t.joinMs, completed:t.completed, errors:t.errors})),
    steady: {...metrics, encoderFps, backendEvidence}, cells};
}
writeFileSync("results/fedora-f6-synthetic.json", JSON.stringify({rows}, null, 2)+"\n");
