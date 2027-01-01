// Gate 4, reusing S4's native video process and process-tree accounting.
import { spawn, execFileSync } from "node:child_process";
import { createInterface } from "node:readline";
import { mkdirSync, appendFileSync, writeFileSync, readFileSync } from "node:fs";
import { createHash } from "node:crypto";
import { stats } from "./voice-measure.mjs";
import { tree, resources } from "./process-measure.mjs";

const id = process.env.VIDEO_ID;
if (!/^[a-zA-Z0-9-]+$/.test(id)) throw Error("fresh VIDEO_ID required");
const dir = "results/raw/" + id + "-game";
mkdirSync(dir, {recursive:false});
const now = () => performance.timeOrigin + performance.now();
const sleep = ms => new Promise(resolve => setTimeout(resolve, Math.max(0, ms)));
const raw = (name, value) => appendFileSync(dir+"/"+name+".jsonl", JSON.stringify(value)+"\n");
const seconds = Number(process.env.GAME_SECONDS ?? 300);
const warmup = Number(process.env.GAME_WARMUP ?? 30);
const joinCount = Number(process.env.GAME_JOINS ?? 5);
const config = {width:1920,height:1080,fps:30,bitrate:4000000};
const children = new Set();
let stopping = false;
for (const signal of ["SIGINT","SIGTERM"]) process.on(signal, () => {
  stopping = true;
  for (const child of children) child.kill("SIGTERM");
});
function native(name, cfg) {
  const requested = now();
  const child = spawn("target/release/native-video", [JSON.stringify({...config,...cfg})], {stdio:["ignore","pipe","pipe"]});
  children.add(child);
  const events = [], samples = [];
  let exit;
  const done = new Promise(resolve => child.once("exit",(code,signal) => {
    exit = {code,signal}; children.delete(child); resolve();
  }));
  child.stderr.on("data", data => raw(name+"-stderr",{message:String(data)}));
  createInterface({input:child.stdout}).on("line", line => {
    const event = JSON.parse(line);
    events.push(event);
    raw(name,event);
  });
  return {events,samples,requested,get exit(){return exit;},sample(){
    if(exit) throw Error(name+" exited "+JSON.stringify(exit));
    const sample = {time:now(),tree:tree(child.pid),hostEpochDelta:Date.now()-now()};
    samples.push(sample); raw(name+"-resources",sample);
  },async stop(){child.kill("SIGTERM");await done;}};
}
const of = (p,kind,source) => p.events.filter(e=>e.kind===kind && (!source || e.source===source));
const inRange = (events,start,end) => events.filter(e=>e.time>=start && e.time<end);
async function until(predicate, deadline, peers=[]) {
  while (!predicate()) {
    if(stopping || now()>=deadline || peers.some(p=>p.exit)) throw Error("deadline or peer exit");
    await sleep(50);
  }
}
// A signature is a sustained tone over the 100 ms numbered impulse.
// Median of three consecutive 20 ms windows rejects codec onset/offset
// transients; retain single-window peaks separately. Use the same statistic
// for controls and the game subscription.
function sustained(frames,i) {
  const values=[];
  for(let j=2;j<frames.length;j++){
    const window=frames.slice(j-2,j+1);
    if(window.every(e=>e.samples===960)&&window[2].packets-window[0].packets===2)
      values.push(window.map(e=>e.levels[i]).sort((a,b)=>a-b)[1]);
  }
  return values;
}
function audioScore(p,start,end,epoch) {
  const frames=inRange(of(p,"audio_frame","game"),start,end);
  const impulses=of(p,"impulse","game");
  const first=Math.ceil((start-epoch)/500), last=Math.ceil((end-epoch)/500);
  const matched=[], duplicates=[];
  for(let n=first;n<last;n++){
    const matches=impulses.filter(e=>e.id===n);
    if(matches.length>1)duplicates.push(n);
    if(matches.length)matched.push({...matches[0],scheduled:epoch+n*500});
  }
  const latency=matched.map(e=>e.time-e.scheduled);
  const selected=frames.filter(e=>e.levels[0]>=0.08);
  const quiet=frames.filter(e=>e.levels[0]<0.02);
  const peak=(rows,i)=>Math.max(0,...rows.map(e=>e.levels[i]));
  const signal=stats(sustained(frames,0).filter(v=>v>=0.08)).median;
  const levels=[1,2].map(i=>{
    const max=Math.max(0,...sustained(frames,i));
    return {source:["game","unrelated","mic"][i],sustainedPeak:max,singleWindowPeak:peak(frames,i),quietP95:stats(sustained(quiet,i)).p95,
      belowSelectedDb:signal&&max?20*Math.log10(signal/max):null};
  });
  const a=frames[0], b=frames.at(-1);
  return {expected:last-first,received:matched.length,duplicates,latencyMs:stats(latency),
    missingLatePercent:100*(1-latency.filter(v=>v>=-10&&v<=250).length/(last-first)),
    payloadKbps:a&&b&&a!==b?(b.bytes-a.bytes)*8/(b.time-a.time):null,
    selectedAmplitude:signal,levels,frames:frames.length,decoderErrors:b?.errors,
    unexpectedIds:inRange(impulses,start,end).filter(e=>e.id<first-1||e.id>=last).map(e=>e.id),
    matched};
}
function skewScore(pub,watch,matched) {
  const sent=new Map(of(pub,"sent").map(e=>[e.id,e]));
  const video=of(watch,"decoded").filter(e=>sent.has(e.id)&&Math.abs((e.stamp-(sent.get(e.id).time>>>0))|0)<=2);
  const available=video.map(e=>({...e,generated:sent.get(e.id).time}));
  const skew=[], sourceOffset=[];
  for(const audio of matched){
    // Match by generation time first, independent of receiver timing.
    const nearest=available.reduce((best,e)=>!best||Math.abs(e.generated-audio.scheduled)<Math.abs(best.generated-audio.scheduled)?e:best,null);
    if(nearest && Math.abs(nearest.generated-audio.scheduled)<=34){
      sourceOffset.push(nearest.generated-audio.scheduled);
      skew.push(Math.abs(nearest.time-audio.time));
    }
  }
  return {matched:skew.length,expected:matched.length,absoluteMs:stats(skew),sourceOffsetMs:stats(sourceOffset),videoFrames:video.length};
}
const summary = {id,started:new Date().toISOString(),config,seconds,warmup,joinCount,
  environment:{os:execFileSync("sw_vers",{encoding:"utf8"}),hardware:execFileSync("sysctl",["-n","machdep.cpu.brand_string"],{encoding:"utf8"}).trim(),arch:process.arch,commit:execFileSync("git",["rev-parse","HEAD"],{encoding:"utf8"}).trim(),node:process.version,pins:["hang 0.22.7","moq-audio/video/mux 0.22.11","moq-net/tokio 0.22.6"],fixtureSha256:["src/game_audio.rs","src/bin/native-video.rs"].map(p=>createHash("sha256").update(readFileSync(p)).digest("hex")),trust:"scoped S1 PEM, loopback WT"}};
function save(){writeFileSync(dir+"/summary.json",JSON.stringify(summary,null,2)+"\n");}
async function trial(combined) {
  const label=combined?"combined":"baseline", run=id+"-"+label;
  const epoch=Math.ceil((Date.now()+1500)/500)*500;
  const start=epoch+warmup*1000+2000, end=start+seconds*1000;
  const disable=end+2000,restart=disable+4000;
  const peers=[];
  const launch=(name,cfg)=>{const p=native(label+"-"+name,{run,epoch,...cfg});peers.push(p);return p;};
  try {
    const pub=launch("publisher",{publish:true,audio:combined?[0]:[],disable,restart});
    const control=combined?launch("other-publisher",{publish:true,audio_only:true,audio:[1,2]}):null;
    await sleep(epoch+500-now());
    const watch=launch("watcher",{publish:false,audio:combined?[0]:[]});
    if(combined){
      await until(()=>of(watch,"impulse","game").length,now()+8000,peers);
      const diag=launch("diagnostic",{publish:false,audio_only:true,audio:[1,2]});
      await until(()=>of(diag,"impulse","unrelated").length>=4&&of(diag,"impulse","mic").length>=4,now()+8000,peers);
      summary.control=[1,2].map(i=>{
        const source=["game","unrelated","mic"][i], frames=of(diag,"audio_frame",source), impulses=of(diag,"impulse",source);
        return {source,ids:impulses.map(e=>e.id),peak:Math.max(...frames.map(e=>e.levels[i])),sustainedPeak:Math.max(...sustained(frames,i)),pulseMedian:stats(sustained(frames,i).filter(v=>v>=0.08)).median,quietP95:stats(sustained(frames,i).filter(v=>v<0.02)).p95,subscription:of(diag,"audio_subscription",source)[0]};
      });
      await diag.stop(); peers.splice(peers.indexOf(diag),1);
      summary.joins=[];
      for(let i=0;i<joinCount;i++){
        const j=launch("join-"+(i+1),{publish:false,audio_only:true,audio:[0]});
        await until(()=>of(j,"impulse","game").length,now()+8000,[j,pub]);
        summary.joins.push({ms:of(j,"impulse","game")[0].confirmed-j.requested,id:of(j,"impulse","game")[0].id});
        await j.stop();peers.splice(peers.indexOf(j),1);
      }
      save();
    }
    let next=now();
    while(now()<end+1000){
      if(stopping)throw Error("interrupted");
      pub.sample();watch.sample();control?.sample();
      if(process.env.VIDEO_RELAY_PID) raw(label+"-relay",{time:now(),tree:tree(Number(process.env.VIDEO_RELAY_PID))});
      next+=1000;if(next<now())next=now()+1000;
      await sleep(next-now());
    }
    const result={start,end,publisher:resources(pub,start,end),watcher:resources(watch,start,end),
      clockDeltaMs:stats(pub.samples.concat(watch.samples).map(s=>Math.abs(s.hostEpochDelta))),
      videoCatalog:of(pub,"catalog")[0],videoBackend:of(pub,"backend")[0],transport:of(pub,"connection")[0],
      videoFrames:inRange(of(watch,"decoded"),start,end).length,videoStats:of(pub,"stats").at(-1)};
    if(combined){
      const {matched,...audio}=audioScore(watch,start,end,epoch);
      result.audio=audio; result.skew=skewScore(pub,watch,matched);
      result.audioCatalog=of(pub,"audio_catalog","game")[0];
      result.subscription=of(watch,"audio_subscription","game")[0];
      result.sources=of(control,"audio_catalog").map(e=>e.source);
      result.publisherPulses=inRange(of(pub,"pulse","game"),start,end).length;
      result.otherPublisherPulses=["unrelated","mic"].map(source=>({source,count:inRange(of(control,"pulse",source),start,end).length}));
      result.scheduleLagMs=stats(inRange(of(pub,"pulse","game"),start,end).map(e=>e.actual-e.time));
      result.audioErrors=of(watch,"audio_error"); result.publisherAudioErrors=of(pub,"audio_error");
      summary[label]=result;save();
      await sleep(restart+750-now());
      const disabled=of(pub,"disabled","game")[0];
      const cutoff=disabled?.time+1000;
      const frames=of(watch,"audio_frame","game");
      result.disable={event:disabled,afterOneSecond:frames.filter(e=>e.time>=cutoff&&e.time<restart).length,
        impulsesAfterOneSecond:of(watch,"impulse","game").filter(e=>e.time>=cutoff&&e.time<restart).length,
        bytesAtCutoff:frames.findLast(e=>e.time<cutoff)?.bytes,bytesBeforeRestart:frames.findLast(e=>e.time<restart)?.bytes,
        lastFrame:frames.at(-1),end:of(watch,"audio_end","game"),errors:of(watch,"audio_error","game")};
      await sleep(restart+1000-now());
      const resumed=launch("resubscribe",{publish:false,audio_only:true,audio:[0]});
      await until(()=>of(resumed,"impulse","game").length>=6,now()+8000,[resumed,pub]);
      const resumedFrames=of(resumed,"audio_frame","game");
      result.resubscribe={records:of(resumed,"audio_subscription"),ids:of(resumed,"impulse","game").map(e=>e.id),
        levels:[0,1,2].map(i=>Math.max(...sustained(resumedFrames,i))),singleWindowLevels:[0,1,2].map(i=>Math.max(...resumedFrames.map(e=>e.levels[i]))),publisherCatalogs:of(pub,"audio_catalog","game")};
    }
    summary[label]=result;save();console.log(JSON.stringify(result));
  }finally{await Promise.allSettled(peers.map(p=>p.stop()));}
}
try{
  save();
  if(process.env.GAME_ONLY!=="combined")await trial(false);
  if(process.env.GAME_ONLY!=="baseline")await trial(true);
  if(summary.combined&&summary.baseline)summary.added={meanCpu:summary.combined.publisher.cores.mean-summary.baseline.publisher.cores.mean,peakRSSMiB:summary.combined.publisher.peakRSSMiB-summary.baseline.publisher.peakRSSMiB};
  summary.finished=new Date().toISOString();save();
}finally{for(const child of children)child.kill("SIGTERM");}
