// Sanitize completed native-matrix runs, retaining metrics and failures.
import { readFileSync, writeFileSync, existsSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { stats } from "./voice-measure.mjs";
import { chromium } from "playwright";

const ids = process.argv.slice(2);
if (!ids.length) throw Error("Supply at least one native-matrix run ID");
const output = { contract: "Spec 009 §4, §5.2 Mac synthetic control",
  generatedAt: new Date().toISOString(),
  host: {os:execFileSync("sw_vers",[],{encoding:"utf8"}).trim(),cpu:execFileSync("sysctl",["-n","machdep.cpu.brand_string"],{encoding:"utf8"}).trim(),rust:execFileSync("rustc",["--version"],{encoding:"utf8"}).trim()},
  pins: {moqAudio:"0.22.11",moqMux:"0.22.11",hang:"0.22.7",moqNet:"0.22.6",moqTokio:"0.22.6",moqRelay:"0.22.6",kodecsOpus:"0.2.1",sonora:"0.3.0",browser:"@moq/net 0.22.3, @moq/publish 0.22.2, @moq/watch 0.22.1"},
  nativeFixtureSha256:createHash("sha256").update(readFileSync("src/native_voice.rs")).digest("hex"),
  processingFixtureSha256:createHash("sha256").update(readFileSync("src/bin/processing-probe.rs")).digest("hex"),
  chromiumVersion:execFileSync(chromium.executablePath(),["--version"],{encoding:"utf8"}).trim(),
  methods: {native:"generated PCM input schedule to upstream decode callback timestamp at detected onset frame; actual device playout blocked",browser:"S2 digital playout worklet with browser/host epoch calibration",resource:"ps cumulative CPU seconds differences and peak summed RSS at 1 Hz, no idle subtraction",payload:"receiver upstream decoder cumulative bytes / elapsed sample time"},
  rows:[]};
const readLines = path => readFileSync(path,"utf8").trim().split("\n").map(s=>JSON.parse(s));
for(const id of ids){
  for(const row of ["browser","native"]){
    const path="results/raw/"+id+"-"+row;
    let trials;
    try { trials=JSON.parse(readFileSync(path+"/summary.json","utf8")); }
    catch(e){if(e.code==="ENOENT")continue;throw e;}
    const joins=trials.filter(t=>t.name.startsWith("join-"));
    const directions=joins[0]?.directions.map((d,i)=>{
      const times=joins.map(t=>t.directions[i].joinMs).filter(Number.isFinite);
      return {from:d.from,to:d.to,method:d.method,attempts:joins.length,joinMs:stats(times),missing:joins.length-times.length,status:joins.length===10&&times.length===10&&Math.max(...times)<=2000?"PASS":joins.length===10?"FAIL":"BLOCKED"};
    });
    const steady=trials.filter(t=>t.seconds>0).map(t=>{
      // Native SystemTime uses the OS epoch; Node's performance epoch is
      // checked against its Date clock each resource sample. Add 1 ms
      // quantization margin to its worst absolute offset.
      const resourceRows=t.resources.flatMap(r=>readLines(path+"/"+t.name+"-"+r.peer+"-resource.jsonl"));
      const epochBound=1+Math.max(...resourceRows.map(r=>Math.abs(r.clockOffset)));
      const browser=t.browser[0];
      const metrics=t.directions.map(d=>{
        const clockRange=browser?.ranges[d.to.endsWith("browser")?1:0];
        const uncertainty=browser?(Number.isFinite(clockRange)&&Number.isFinite(browser.roundTripBound.max)?epochBound+clockRange/2+browser.roundTripBound.max:null):epochBound*2;
        const coverage=d.expected>=t.seconds*2-2;
        return {...d,clockUncertaintyMs:Number.isFinite(uncertainty)?uncertainty:null,
          latencyStatus:!coverage||!Number.isFinite(uncertainty)||uncertainty>10?"BLOCKED":d.latencyMs.p95!==null&&d.latencyMs.p95<=200?"PASS":"FAIL",
          pulseStatus:!coverage?"BLOCKED":d.lateMissingPct<=1?"PASS":"FAIL",
          payloadStatus:d.kbps===null||!Number.isFinite(d.kbps)?"BLOCKED":d.kbps>=20&&d.kbps<=64?"PASS":"FAIL"};
      });
      // Record actual browser selected catalog and encoder/decoder counters.
      let catalog;
      if(row==="browser"){
        const samples=readLines(path+"/"+t.name+"-B.jsonl");
        const last=samples.at(-1);
        catalog={selected:last.selected,encoder:last.encoder,decoder:last.decoder,sinkMode:last.sinkMode};
      }
      return {...t,directions:metrics,catalog,resources:t.resources.map(r=>({...r,status:r.n<t.seconds-2||r.meanCpu===null||r.peakRSS===null?"BLOCKED":r.meanCpu<=1&&r.peakRSS<=450?"PASS":"FAIL"}))};
    });
    const cycles=trials.find(t=>t.name==="cycles");
    const cycleResult=cycles?{
      switchMs:cycles.switchMs,switchStatus:Number.isFinite(cycles.switchMs)&&cycles.switchMs<=2000?"PASS":"FAIL",
      count:cycles.cycles.length,cycles:cycles.cycles,gateStatus:cycles.cycles.length===10&&cycles.cycles.every(c=>c.after200===0&&Number.isFinite(c.recoveryMs)&&c.recoveryMs<=2000)?"PASS":"FAIL",ipc:cycles.ipc,errors:cycles.errors}:null;
    const transportStatus=trials.every(t=>t.transports.every(values=>values.length===1&&values[0].toLowerCase()==="webtransport")&&t.protocols.every(values=>values.length===1&&values[0]==="moq-lite-07"))?"PASS":"FAIL";
    const ipc=trials.map(t=>({trial:t.name,participants:t.ipc.map((p,i)=>{
      const peer=i===0?"A":"B";
      const statuses=readLines(path+"/"+t.name+"-"+peer+"-ipc.jsonl");
      const intervals=statuses.slice(1).map((s,i)=>s.now-statuses[i].now);
      const minInterval=intervals.length?Math.min(...intervals):null;
      const stderr=path+"/"+t.name+"-"+peer+"-stderr.jsonl";
      const retries=existsSync(stderr)?readLines(stderr).length:0;
      return {...p,peer,totalStatusMessagesIncludingStopInterval:statuses.length,minStatusIntervalMs:minInterval,retryLogLines:retries,metadataSchema:"checked by runner"};
    })}));
    output.rows.push({id,row,transportStatus,ipc,environment:readLines(path+"/environment.jsonl")[0],joins:directions,joinTrials:joins,steady,cycles:cycleResult});
  }
}
const file="results/s3-native-summary.json";
writeFileSync(file,JSON.stringify(output,null,2)+"\n");
console.log(file);
