import { execFileSync } from "node:child_process";
import { stats } from "./voice-measure.mjs";
const cpuSeconds = t=>t.split(":").reduce((a,b)=>a*60+Number(b),0);
export function tree(pid,profile) {
  const rows=execFileSync("ps",["-axo","pid=,ppid=,rss=,time=,command="],{encoding:"utf8"}).trim().split("\n").map(r=>r.trim().split(/\s+/,5));
  // Profile may occur after the command's first token, so collect browser root separately.
  const roots=profile?execFileSync("ps",["-axo","pid=,command="],{encoding:"utf8"}).split("\n").filter(r=>r.includes("--user-data-dir="+profile)).map(r=>r.trim().split(/\s+/)[0]):[String(pid)];
  const pids=new Set(roots);
  for(let size=0;size!==pids.size;) {
    size=pids.size;
    for(const [p,parent] of rows) if(pids.has(parent)) pids.add(p);
  }
  const selected=rows.filter(([p])=>pids.has(p));
  return {count:selected.length,rssMiB:selected.reduce((s,r)=>s+Number(r[2]),0)/1024,cpu:selected.reduce((s,r)=>s+cpuSeconds(r[3]),0)};
}
export function resources(p,start,end) {
  const samples=p.samples.filter(s=>s.time>=start&&s.time<=end);
  const cores=[];
  for(let i=1;i<samples.length;i++)cores.push((samples[i].tree.cpu-samples[i-1].tree.cpu)*1000/(samples[i].time-samples[i-1].time));
  return {samples:samples.length,cores:{...stats(cores),mean:cores.length?(samples.at(-1).tree.cpu-samples[0].tree.cpu)*1000/(samples.at(-1).time-samples[0].time):null},peakRSSMiB:Math.max(0,...samples.map(s=>s.tree.rssMiB)),processCounts:[...new Set(samples.map(s=>s.tree.count))]};
}
