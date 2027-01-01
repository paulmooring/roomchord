// Preserve sanitized per-trial evidence and score the Mac control thresholds.
// Raw JSONL and browser process logs remain in the ignored results/raw tree.
import { readFileSync, writeFileSync, existsSync } from "node:fs";
import { join } from "node:path";
import { stats } from "./voice-measure.mjs";

const id=process.argv[2];
const vp8Id=process.argv[3];
const retryId=process.argv[4];
if(!id)throw Error("usage: node summarize-video.mjs <interop-id> [vp8-id] [paint-retry-id]");
const rows={};
const readLines=path=>existsSync(path)?readFileSync(path,"utf8").trim().split("\n").filter(Boolean).map(JSON.parse):[];
const verdict=(valid,pass)=>!valid?"BLOCKED":pass?"PASS":"FAIL";
function backendReport(backends){
  return backends.map(b=>Array.isArray(b)?b.filter(s=>s.includes("hardware")):({
    configs:b?.configs,
    properties:b?.media.flatMap(m=>(m.properties??[]).filter(p=>/EncoderName|DecoderName|IsPlatform/i.test(p.name))),
    messages:b?.media.flatMap(m=>(m.messages??[]).filter(p=>/Configured|Initialized VideoDecoder/.test(p.message))),
  }));
}
function sanitizedTrial(trial){
  const {backend,...metrics}=trial;
  return {...metrics,backendEvidence:backendReport(backend)};
}
function processResources(samples,start,end){
  const steady=samples.filter(s=>s.time>=start&&s.time<=end);
  const cores=steady.slice(1).map((s,i)=>(s.tree.cpu-steady[i].tree.cpu)*1000/(s.time-steady[i].time));
  return {samples:steady.length,cores:{...stats(cores),mean:cores.length?(steady.at(-1).tree.cpu-steady[0].tree.cpu)*1000/(steady.at(-1).time-steady[0].time):null},
    peakRSSMiB:steady.length?Math.max(...steady.map(s=>s.tree.rssMiB)):null,processCounts:[...new Set(steady.map(s=>s.tree.count))]};
}
const cases=["browser-native","native-browser","camera","vp8"].map(row=>({row,key:row,sourceId:row==="vp8"?vp8Id??id:id}));
if(retryId)for(const row of ["native-browser","camera"])cases.push({row,key:row+"-paint-retry",sourceId:retryId});
for(const {row,key,sourceId} of cases){
  const dir=join("results/raw",sourceId+"-"+row);
  const summaryPath=join(dir,"summary.json");
  if(!existsSync(summaryPath)){
    rows[key]={status:"BLOCKED",reason:"no completed trial summary"};
    continue;
  }
  const environment=readLines(join(dir,"environment.jsonl")).at(-1);
  const trials=JSON.parse(readFileSync(summaryPath));
  const joins=trials.filter(t=>t.name.startsWith("join-"));
  const steady=trials.find(t=>t.name==="steady")??trials.find(t=>t.name==="probe");
  const joinStats=stats(joins.map(t=>t.joinMs).filter(v=>v!==null));
  const joinStatus=verdict(joins.length>=3&&joins.every(t=>t.completed),joinStats.n===joins.length&&joinStats.p95<=3000);
  if(!steady){rows[key]={environment,join:joinStats,joinStatus,trials:trials.map(sanitizedTrial),status:"BLOCKED"};continue;}
  const fps=environment.config.fps;
  // The exact interval is present in newer summaries. In the initial
  // browser-native run, source/receiver sampling began just after the
  // receiver start, so use the original interval-scored metrics and
  // calibrate the browser sample offsets across the whole trial.
  const browserVersions=["publisher","watcher"].flatMap(role=>readLines(join(dir,steady.name+"-"+role+"-version.jsonl")).map(v=>v.product));
  const native=readLines(join(dir,steady.name+"-native.jsonl"));
  const browserRole=environment.config.publisher==="browser"?"publisher":"watcher";
  const browser=readLines(join(dir,steady.name+"-"+browserRole+".jsonl"));
  const extraBrowser=row==="vp8"?readLines(join(dir,steady.name+"-watcher.jsonl")):[];
  const browserSets=[browser,extraBrowser].filter(s=>s.length);
  const alignments=browserSets.map(samples=>{
    const lower=Math.max(...samples.map(s=>s.calibration.offset-s.calibration.bound));
    const upper=Math.min(...samples.map(s=>s.calibration.offset+s.calibration.bound));
    // All clock intervals must overlap, or latency is blocked. A fixed
    // intersection bounds errors in the per-sample clock mapping used by
    // the runner. Score its worst possible offset across the steady window.
    const offset=(lower+upper)/2;
    const uncertainty=Math.max(...samples.map(s=>Math.abs(s.calibration.offset-offset)))+Math.max(0,(upper-lower)/2);
    const wallDelta=Math.max(0,...samples.map(s=>Math.abs(s.hostEpochDelta??0)));
    return {lower,upper,offset,intersection:lower<=upper,uncertainty,wallDelta};
  });
  const clockUncertaintyMs=alignments.reduce((sum,c)=>sum+c.uncertainty+c.wallDelta,0);
  // Fixed intersection recalibrates matched ID/timestamp from raw events.
  const publisher=environment.config.publisher;
  const sender=publisher==="native"?native.filter(e=>e.kind==="sent"):browser.flatMap(s=>s.events.filter(e=>e.kind==="sent").map(e=>({...e,rawTime:e.time,time:e.time-alignments[0].offset})));
  const receiver=row==="browser-native"?native.filter(e=>e.kind==="decoded"):(row==="vp8"?extraBrowser:browser).flatMap(s=>s.events.filter(e=>e.kind==="rendered").map(e=>({...e,time:e.time-alignments.at(-1).offset})));
  const sourceMap=new Map(sender.map(e=>[e.id,e]));
  const received=new Map();
  for(const e of receiver){
    const source=sourceMap.get(e.id);
    if(source&&Math.abs((e.stamp-((source.rawTime??source.time)>>>0))|0)<=2&&!received.has(e.id))received.set(e.id,e);
  }
  const firstSample=browser[0]?.time;
  const start=steady.start??firstSample+30000;
  const end=steady.end??start+steady.seconds*1000;
  const relayResources=processResources(readLines(join(dir,steady.name+"-relay-resources.jsonl")),start,end);
  const nativeSamples=readLines(join(dir,steady.name+"-native-resources.jsonl"));
  const publisherResources=processResources(publisher==="native"?nativeSamples:browser,start,end);
  const watcherResources=processResources(row==="browser-native"?nativeSamples:row==="vp8"?extraBrowser:browser,start,end);
  const expected=sender.filter(e=>e.time>=start&&e.time<end);
  const latencies=expected.filter(e=>received.has(e.id)).map(e=>received.get(e.id).time-e.time);
  const fixedLatency=stats(latencies);
  const late=latencies.filter(v=>v>300).length;
  const missing=steady.seconds*fps-latencies.length;
  const fixedMissingLatePercent=100*(1-latencies.filter(v=>v>=-10&&v<=300).length/(steady.seconds*fps));
  const fixedClockBoundMs=alignments.reduce((sum,c)=>sum+Math.max(0,(c.upper-c.lower)/2)+c.wallDelta,0)+1;
  const timingValid=alignments.length===(row==="vp8"?2:1)&&alignments.every(c=>c.intersection)&&fixedClockBoundMs<=1000/fps&&fixedLatency.n>0;
  const goodSteady=steady.completed&&!steady.errors.some(Boolean)&&steady.seconds>=300;
  const painted=environment.config.paintedObserver===true||receiver.some(e=>e.pts!==undefined);
  const rafSamples=(row==="vp8"?extraBrowser:browser).flatMap(s=>s.events.filter(e=>e.kind==="raf").map(e=>({...e,time:e.time-alignments.at(-1).offset})));
  const rafDistinctFps=row==="browser-native"?null:painted?new Set(rafSamples.filter(e=>e.time>=start&&e.time<end).map(e=>e.id)).size/steady.seconds:steady.distinctFps;
  const geometry=steady.catalog[0]?.codedWidth===environment.config.width&&steady.catalog[0]?.codedHeight===environment.config.height;
  const payload=steady.payloadMbps;
  const resources=[publisherResources,watcherResources];
  const resourcePass=resources.every(r=>r.samples>=290&&r.cores.mean<=2&&r.peakRSSMiB<=750&&r.processCounts.every(n=>n>0));
  const backendEvidence=backendReport(steady.backend);
  const observer=row==="browser-native"?"decode-only":painted?"painted-timestamp":"rAF-only";
  const cells={
    geometry:verdict(!!steady.catalog[0],geometry),
    distinctFps:verdict(goodSteady,steady.distinctFps>=(fps===60?57:29)),
    windows:verdict(goodSteady,steady.windowCompliance>=0.95),
    missingLate:verdict(goodSteady&&timingValid,fixedMissingLatePercent<=5),
    join:joinStatus,
    latency:verdict(goodSteady&&timingValid,fixedLatency.p95<=300),
    payload:fps===60?verdict(goodSteady&&payload!==null,payload>=5&&payload<=10):"diagnostic",
    resources:verdict(goodSteady,resourcePass),
  };
  const status=row==="vp8"&&steady.seconds<300?"DIAGNOSTIC":Object.values(cells).includes("FAIL")?"FAIL":Object.values(cells).includes("BLOCKED")?"BLOCKED":"PASS";
  const {backend,...steadyMetrics}=steady;
  rows[key]={environment,observer,join:joinStats,joinStatus,trials:trials.filter(t=>t!==steady).map(sanitizedTrial),steady:{...steadyMetrics,publisherResources,watcherResources,browserVersions,backendEvidence,nativeEncoder:native.find(e=>e.kind==="backend"),relayResources,rafDistinctFps,fixedLatency,fixedMissingLatePercent,fixedClockBoundMs,clockAlignment:alignments,clockUncertaintyMs,timingValid,scorerInterval:{start,end,exact:steady.start!==undefined},matched:received.size,observed:receiver.length,generated:sender.length,steadyGenerated:expected.length,missing,late,nativeGaps:native.filter(e=>e.kind==="gap"&&e.time>=start&&e.time<end).length},cells,status};
}
writeFileSync("results/s4-video-summary.json",JSON.stringify({scope:"Mac synthetic controls only; Fedora Gate 3 blocked",id,rows},null,2)+"\n");
for(const [row,data] of Object.entries(rows))console.log(row,data.status,data.cells??"");
