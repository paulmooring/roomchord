// Sanitize G4 aggregate and preserve the threshold decisions separately from raw JSONL.
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { stats } from "./voice-measure.mjs";
import { resources } from "./process-measure.mjs";

const id = process.argv[2];
if (!id || !/^[a-zA-Z0-9-]+$/.test(id)) throw Error("run identifier required");
const dir = "results/raw/" + id + "-game";
const summary = JSON.parse(readFileSync(dir + "/summary.json"));
if (!summary.finished || !summary.baseline || !summary.combined) throw Error("complete matched trial required");
const read = name => readFileSync(dir + "/" + name + ".jsonl", "utf8").trim().split("\n").map(JSON.parse);
const range = (events, row) => events.filter(e => e.time >= row.start && e.time < row.end);
const {baseline, combined} = summary;
summary.environment.pins.push("kodecs-opus 0.2.1");
summary.environment.command="VIDEO_ID="+id+" VIDEO_ROWS=game ./video-matrix.sh";
summary.environment.fixtureFiles=["src/game_audio.rs","src/bin/native-video.rs"];
for (const [name,row] of [["baseline",baseline],["combined",combined]]) {
  row.relay = resources({samples:read(name+"-relay")}, row.start,row.end);
  const pub = read(name+"-publisher");
  const watcher = read(name+"-watcher");
  const videoStats = range(pub.filter(e=>e.kind==="stats"),row);
  const a=videoStats[0],b=videoStats.at(-1);
  row.videoPayloadMbps=(b.bytes-a.bytes)*8/(b.time-a.time)/1000;
  row.videoDecodedFps=row.videoFrames/summary.seconds;
  // Same conservative native clock bound as S3: one ms quantization
  // per participant plus the worst runner wall/monotonic epoch offset.
  row.clockUncertaintyMs=2*(1+row.clockDeltaMs.max);
  row.watcherTransport=watcher.find(e=>e.kind==="connection");
  row.hardwareVideo={
    encoder:read(name+"-publisher-stderr").some(e=>e.message.includes("opened video encoder")&&e.message.includes("hardware=Some(true)")),
    decoder:read(name+"-watcher-stderr").some(e=>e.message.includes("opened video decoder")&&e.message.includes("hardware=Some(true)"))
  };
}
combined.controlPublisher = resources({samples:read("combined-other-publisher-resources")},combined.start,combined.end);
const watcher=read("combined-watcher");
const frames=range(watcher.filter(e=>e.kind==="audio_frame"),combined);
const impulses=watcher.filter(e=>e.kind==="impulse");
const sent=range(read("combined-publisher").filter(e=>e.kind==="pulse"),combined);
const sentById=new Map(sent.map(e=>[e.id,e]));
const matching=impulses.filter(e=>sentById.has(e.id));
combined.audio.confirmedLatencyMs=stats(matching.map(e=>e.confirmed-sentById.get(e.id).time));
combined.audio.actualGenerationLatencyMs=stats(matching.map(e=>e.time-sentById.get(e.id).actual));
combined.audio.decodedSamplesPerChannel=frames.reduce((sum,e)=>sum+e.samples,0);
combined.audio.packetDelta=frames.at(-1).packets-frames[0].packets;
combined.audio.payloadBytesDelta=frames.at(-1).bytes-frames[0].bytes;
combined.audio.signatureDetectionThreshold=0.08;
combined.audio.fortyDbCorrelationThreshold=combined.audio.selectedAmplitude/100;
for(const [i,level] of combined.audio.levels.entries()){
  level.singleWindowBelowSelectedDb=20*Math.log10(combined.audio.selectedAmplitude/level.singleWindowPeak);
  level.singleWindowAboveDetectionThreshold=frames.filter(e=>e.levels[i+1]>=combined.audio.signatureDetectionThreshold).length;
  level.aboveFortyDbThreshold=level.sustainedPeak>=combined.audio.fortyDbCorrelationThreshold;
  level.controlPulseMedian=summary.control[i].pulseMedian;
  level.controlQuietP95=summary.control[i].quietP95;
}
const resubscribe=combined.resubscribe;
resubscribe.belowSelectedDb=resubscribe.levels.slice(1).map(v=>20*Math.log10(resubscribe.levels[0]/v));
resubscribe.consecutiveIds=resubscribe.ids.every((id,i)=>!i||id===resubscribe.ids[i-1]+1);
const restartedAt=resubscribe.publisherCatalogs.at(-1).time;
const restartedIds=new Set(read("combined-publisher").filter(e=>e.kind==="pulse"&&e.time>=restartedAt-5).map(e=>e.id));
resubscribe.publishedIdsMatch=resubscribe.ids.every(id=>restartedIds.has(id));
summary.joinMs=stats(summary.joins.map(e=>e.ms));
const catalog=combined.subscription.catalog;
const audio=combined.audio;
const disable=combined.disable;
const checks = {
  stereoOpus:catalog.codec==="opus"&&catalog.sampleRate===48000&&catalog.numberOfChannels===2,
  payload:audio.payloadKbps>=48&&audio.payloadKbps<=160,
  join:summary.joins.length>=5&&summary.joinMs.p95<=2000,
  callbackLatency:audio.latencyMs.n>0&&audio.latencyMs.p95<=250,
  missingLate:audio.missingLatePercent<=1&&audio.duplicates.length===0&&audio.unexpectedIds.length===0,
  isolation:audio.levels.every(level=>level.belowSelectedDb>=40&&level.singleWindowAboveDetectionThreshold===0)&&summary.control.every(c=>c.ids.length>=4&&c.pulseMedian>=audio.signatureDetectionThreshold),
  callbackSkew:combined.skew.absoluteMs.n>0&&combined.skew.absoluteMs.p95<=80&&combined.skew.matched>=0.99*combined.skew.expected,
  addedCpu:summary.added.meanCpu<=0.5,
  addedRss:summary.added.peakRSSMiB<=100,
  disable:!!disable.event&&disable.afterOneSecond===0&&disable.impulsesAfterOneSecond===0&&Number.isFinite(disable.bytesAtCutoff)&&disable.bytesAtCutoff===disable.bytesBeforeRestart,
  resubscribe:resubscribe.records.length===1&&resubscribe.records[0].source==="game"&&resubscribe.ids.length>=6&&resubscribe.consecutiveIds&&resubscribe.publishedIdsMatch&&resubscribe.belowSelectedDb.every(v=>v>=40)
};
summary.macSubResults=Object.fromEntries(Object.entries(checks).map(([k,v])=>[k,v?"PASS":"FAIL"]));
if(combined.clockUncertaintyMs>10) {
  summary.macSubResults.callbackLatency="BLOCKED";
  summary.macSubResults.callbackSkew="BLOCKED";
}
if(existsSync(dir+"/network.jsonl")){
  const samples=read("network").map(e=>{
    const [,bytesIn,bytesOut]=e.nettop.trim().split("\n").at(-1).split(",");
    return {role:e.role,time:e.time,bytesIn:Number(bytesIn),bytesOut:Number(bytesOut)};
  });
  summary.partialNetworkCounters=Object.fromEntries([...new Set(samples.map(s=>s.role))].map(role=>{
    const rows=samples.filter(s=>s.role===role);
    const first=rows[0],last=rows.at(-1);
    return [role,{samples:rows.length,start:first.time,end:last.time,
      bytesInDelta:last.bytesIn-first.bytesIn,bytesOutDelta:last.bytesOut-first.bytesOut}];
  }));
}
summary.fedoraGate="BLOCKED";
summary.deviation="One matched 300 s steady interval per scenario and five fresh joins, native decode-detector callbacks only.";
writeFileSync("results/s5-game-summary.json",JSON.stringify(summary,null,2)+"\n");
console.log(JSON.stringify({macSubResults:summary.macSubResults,joinMs:summary.joinMs,audio,skew:combined.skew,added:summary.added,disable,resubscribe},null,2));
