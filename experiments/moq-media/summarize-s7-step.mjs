// S2 callback scorer, partitioned at the actual tc transition timestamps.
import { readFileSync, writeFileSync } from "node:fs";
import { measureVoice } from "./voice-measure.mjs";

const directory = "results/raw/s7-step-probe";
const [run] = JSON.parse(readFileSync(directory+"/summary.json"));
const rows = ["A","B"].map(peer => readFileSync(directory+"/probe-"+peer+".jsonl","utf8")
  .trim().split("\n").map(JSON.parse));
const [shape,restore] = run.transitions;
function window(start,end,shaped) {
  const samples = rows.map(items => items.map(item => ({
    ...item, phase:item.hostBefore >= start && item.hostBefore < end ? "steady" : "idle",
  })));
  const result = {...run, measuredStart:start, measuredEnd:end, steadySeconds:(end-start)/1000,
    directions:[],participants:[]};
  measureVoice(shaped?"shaped":"probe",result,samples);
  return {
    start,end, status:result.status, measurementBlocked:result.measurementBlocked??false,
    directions:result.directions, payload:result.participants.map(p=>({peer:p.peer,sendKbps:p.kbps,receiveKbps:p.receiveKbps})),
  };
}
const before=window(run.measuredStart+5000,shape.time-1000,false);
const during=window(shape.time+1000,restore.time-1000,true);
const after=window(restore.time+1000,run.measuredEnd-1000,false);
const recoveryWindows = [];
for(let second=0;second<=15;second++) {
  const start=restore.time+second*1000;
  const result=window(start,start+5000,false);
  const meetsBaseline=!result.measurementBlocked && result.directions.every((d,i)=>
    d.expected>=9 && d.latencyMs.p95!==null && d.lateMissingPct<=1 &&
    d.latencyMs.p95<=Math.min(200,(before.directions[i].latencyMs.p95??0)+25));
  recoveryWindows.push({second,meetsBaseline,directions:result.directions.map(d=>({
    p95Ms:d.latencyMs.p95,missing:d.missing,expected:d.expected,clockUncertaintyMs:d.clockUncertaintyMs,
  }))});
}
const first=recoveryWindows.find((w,i)=>w.meetsBaseline && recoveryWindows[i+1]?.meetsBaseline);
const transitions=run.transitions.map(({kind,time,counters})=>({
  kind,time, queues:[...counters.tc.matchAll(/qdisc netem (\S+).*?\n Sent (\d+) bytes (\d+) pkt \(dropped (\d+), overlimits (\d+) requeues (\d+)\)/g)]
    .map(([,handle,bytes,packets,drops,overlimits,requeues])=>({
      handle,bytes:Number(bytes),packets:Number(packets),drops:Number(drops),overlimits:Number(overlimits),requeues:Number(requeues),
    })),
}));
const output={transports:run.transports,protocols:run.protocols,fixture:"S2 numbered impulses",
  measuredSeconds:run.actualSeconds,before,during,after,transitions,
  recoveryConfirmedAtSeconds:first?first.second+6:null,
  recoveryCriterion:"two adjacent five-second windows with <=1% late/missing and p95 <= min(200ms, baseline p95+25ms); confirmation at end of second window",
  recoveryWindows};
writeFileSync("results/s7-step-summary.json",JSON.stringify(output,null,2)+"\n");
