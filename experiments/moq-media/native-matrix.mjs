import { spawn, execFileSync } from "node:child_process";
import { createInterface } from "node:readline";
import { mkdirSync, readFileSync, writeFileSync, appendFileSync, mkdtempSync, rmSync } from "node:fs";
import { X509Certificate, createHash } from "node:crypto";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { chromium } from "playwright";
import { createServer } from "vite";
import { stats } from "./voice-measure.mjs";

const row = process.argv[2] ?? "browser";
if (!["browser", "native"].includes(row)) throw Error("row must be browser or native");
const id = process.env.VOICE_ID ?? new Date().toISOString().replace(/\W/g, "").slice(0,14);
const dir = join("results/raw", id+"-"+row);
mkdirSync(dir, {recursive:true});
const hash = new X509Certificate(readFileSync("certs/localhost.pem")).fingerprint256.replaceAll(":","").toLowerCase();
const now = () => performance.timeOrigin + performance.now();
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
const url = "https://127.0.0.1:4443";
const trust = process.env.VOICE_TRUST ?? "certs/localhost.pem";
const raw = (name, data) => appendFileSync(join(dir,name+".jsonl"),JSON.stringify(data,(_,v)=>typeof v==="bigint"?String(v):v)+"\n");
const cpuSeconds = t => t.split(":").reduce((a,b)=>a*60+Number(b),0);
function tree(pid) {
  const rows = execFileSync("ps",["-axo","pid=,ppid=,rss=,time="],{encoding:"utf8"}).trim().split("\n").map(r=>r.trim().split(/\s+/));
  const pids = new Set([String(pid)]);
  for(let size=0;size!==pids.size;) {
    size=pids.size;
    for(const [p,parent] of rows) if(pids.has(parent)) pids.add(p);
  }
  const selected=rows.filter(([p])=>pids.has(p));
  return {count:selected.length,rssMiB:selected.reduce((s,r)=>s+Number(r[2]),0)/1024,cpu:selected.reduce((s,r)=>s+cpuSeconds(r[3]),0)};
}
function native(peer,run,name) {
  const child=spawn("target/release/native-voice",[JSON.stringify({url,trust,run,peer})],{stdio:["pipe","pipe","pipe"]});
  const samples=[];
  const events=[];
  let error,commands=0;
  const done=new Promise(resolve=>child.once("exit",(code,signal)=>{error={code,signal};resolve();}));
  child.stderr.on("data",data=>raw(name+"-"+peer+"-stderr",{message:String(data)}));
  createInterface({input:child.stdout}).on("line",line=>{
    const status=JSON.parse(line);
    // Explicit schema allowlist: no media fields or arbitrary strings.
    if(Object.keys(status).sort().join()!=="events,gate,now,protocol,received_bytes,source,started,transport" ||
      status.events.some(e=>Object.keys(e).sort().join()!=="confidence,id,kind,source,time")) throw Error("unexpected IPC schema");
    samples.push(status);
    events.push(...status.events);
    raw(name+"-"+peer+"-ipc",status);
  });
  const command = data => {commands++;child.stdin.write(JSON.stringify(data)+"\n");};
  return {peer,kind:"native",samples,events,resources:[],command,
    sample(){if(!error){const sample={now:now(),clockOffset:Date.now()-now(),...tree(child.pid)};this.resources.push(sample);raw(name+"-"+peer+"-resource",sample);}},
    get started(){return samples[0]?.started;},
    get bytes(){return samples.at(-1)?.received_bytes;},
    get ipc(){return {commands,statusMessages:samples.length,maxRate:samples.length>1?(samples.length-1)*1000/(samples.at(-1).now-samples[0].now):null};},
    get error(){return error;},
    async stop(){if(!error){command({command:"stop"});child.stdin.end();await Promise.race([done,sleep(1500)]);if(!error)child.kill();await done;}}
  };
}
async function browser(peer,run,name) {
  const profile=mkdtempSync(join(tmpdir(),"moq-native-peer-"));
  const context=await chromium.launchPersistentContext(profile,{headless:true,args:["--autoplay-policy=no-user-gesture-required","--disable-background-timer-throttling","--disable-renderer-backgrounding"]});
  const page=context.pages()[0];
  page.on("pageerror",e=>raw(name+"-browser-errors",{error:String(e)}));
  page.on("console",m=>{if(["warning","error"].includes(m.type()))raw(name+"-browser-errors",{error:m.text()});});
  await page.goto("http://127.0.0.1:5179/voice.html");
  await page.click("#unlock");
  await page.waitForFunction(()=>window.ready?.());
  await page.evaluate(p=>window.prepare(p),peer);
  const samples=[],events=[];
  return {peer,kind:"browser",samples,events,resources:[],
    async start(){await page.evaluate(config=>{void window.startVoice(config);},{peer,run,url,hash,mode:"wt"});},
    async sample(){
      const pings=[];
      for(let i=0;i<3;i++){
        const before=now();
        const remote=await page.evaluate(()=>performance.timeOrigin+performance.now());
        const after=now();
        pings.push({offset:remote-(before+after)/2,bound:(after-before)/2+1});
      }
      const calibration=pings.sort((a,b)=>a.bound-b.bound)[0];
      const offset=calibration.offset;
      const s=await page.evaluate(()=>window.sampleVoice());
      s.calibration=calibration;
      samples.push(s);
      for(const e of s.events) events.push({kind:e.type,id:e.id,time:e.clock.time-offset+(e.frame-e.clock.frame)*1000/e.clock.rate,confidence:e.confidence});
      raw(name+"-"+peer,s);
    },
    get started(){const s=samples.find(s=>s.started);return s&&s.started-s.calibration.offset;},
    get bytes(){return samples.at(-1)?.decoder?.bytes;},
    async stop(){try{await page.evaluate(()=>window.stopVoice());}finally{await context.close();rmSync(profile,{recursive:true,force:true});}}
  };
}
const server=row==="browser"?await createServer({root:join(process.cwd(),"browser"),server:{host:"127.0.0.1",port:5179,strictPort:true,fs:{deny:["**/certs/**","**/*.key","**/*.pem"]}}}):null;
const summary=[];
function matched(receiver,sender) {
  const sent=new Map(sender.events.filter(e=>e.kind==="sent").map(e=>[e.id,e]));
  return receiver.events.filter(e=>["decoded","played"].includes(e.kind)&&e.confidence?.every(c=>c>2)&&sent.has(e.id)&&e.time>=sent.get(e.id).time-10).map(e=>({...e,sent:sent.get(e.id)}));
}
function directions(peers,start,end) {
  return peers.map((receiver,i)=>{
    const sender=peers[1-i], detected=matched(receiver,sender);
    const unique=new Map();
    for(const e of detected)if(!unique.has(e.id))unique.set(e.id,e);
    const expected=sender.events.filter(e=>e.kind==="sent"&&e.time>=start&&e.time<end);
    const latencies=expected.filter(e=>unique.has(e.id)).map(e=>unique.get(e.id).time-e.time);
    const missing=expected.length-latencies.length,late=latencies.filter(v=>v>200).length;
    const samples=receiver.samples.filter(s=>(s.now-(s.calibration?.offset??0))>=start&&(s.now-(s.calibration?.offset??0))<end);
    const bytes=s=>s.received_bytes??s.decoder?.bytes;
    const first=samples[0],last=samples.at(-1);
    const kbps=first&&last&&last.now>first.now?(bytes(last)-bytes(first))*8/(last.now-first.now):null;
    return {from:sender.peer+"-"+sender.kind,to:receiver.peer+"-"+receiver.kind,method:receiver.kind==="native"?"decode callback onset":"S2 digital playout callback",joinMs:detected.length?detected[0].time-receiver.started:null,latencyMs:stats(latencies),expected:expected.length,late,missing,lateMissingPct:expected.length?100*(late+missing)/expected.length:null,kbps};
  });
}
function resources(peer,start,end) {
  const samples=peer.resources.filter(s=>s.now>=start&&s.now<end);
  const first=samples[0],last=samples.at(-1);
  return {peer:peer.peer,n:samples.length,meanCpu:first&&last&&first!==last?(last.cpu-first.cpu)*1000/(last.now-first.now):null,cpuIntervals:stats(samples.slice(1).map((s,i)=>(s.cpu-samples[i].cpu)*1000/(s.now-samples[i].now))),peakRSS:samples.length?Math.max(...samples.map(s=>s.rssMiB)):null,processCounts:[...new Set(samples.map(s=>s.count))],hostEpochOffsetMs:stats(samples.map(s=>s.clockOffset))};
}
function calibration(peer,start,end) {
  const samples=peer.samples.filter(s=>s.calibration&&s.now>=start&&s.now<end);
  const ranges=["sourceClock","playbackClock"].map(key=>{
    const offsets=samples.filter(s=>s[key]).map(s=>s[key].time-s.calibration.offset-s[key].frame*1000/s[key].rate);
    return offsets.length?Math.max(...offsets)-Math.min(...offsets):null;
  });
  const bounds=samples.map(s=>s.calibration.bound);
  return {ranges,roundTripBound:stats(bounds),offset:stats(samples.map(s=>s.calibration.offset))};
}
async function trial(name,seconds=0,cycles=false) {
  const peers=[];
  const run=id+"-"+row+"-"+name;
  try {
    if(row==="browser")peers.push(await browser("B",run,name));
    const a=native("A",run,name);peers.unshift(a);
    if(row==="native")peers.push(native("B",run,name));else await peers[1].start();
    const start=now(),warmup=seconds?30:0,end=start+(warmup+seconds)*1000;
    let next=start;
    let steps=0;
    const deadline=cycles?start+36000:seconds?end+1500:start+10000;
    while(now()<deadline){
      await Promise.all(peers.map(p=>p.sample()));
      if(peers.some(p=>p.error))break;
      if(cycles&&now()-start>=3000+steps*1500&&steps<22){
        if(steps===0)a.command({command:"select",source:1});
        else if(steps<=20)a.command({command:"gate",open:steps%2===0});
        steps++;
      }
      if(!seconds&&!cycles&&peers.every((p,i)=>matched(p,peers[1-i]).length))break;
      next+=seconds?1000:cycles?500:100;
      await sleep(Math.max(0,next-now()));
    }
    const result={name,seconds,actualSeconds:(now()-start)/1000,directions:directions(peers,start+warmup*1000,end),resources:peers.filter(p=>p.kind==="native").map(p=>resources(p,start+warmup*1000,end)),browser:peers.filter(p=>p.kind==="browser").map(p=>calibration(p,start+warmup*1000,end)),transports:peers.map(p=>[...new Set(p.samples.map(s=>s.transport).filter(Boolean))]),protocols:peers.map(p=>[...new Set(p.samples.map(s=>s.protocol).filter(Boolean))]),ipc:peers.filter(p=>p.kind==="native").map(p=>p.ipc),errors:peers.map(p=>p.error??p.samples.at(-1)?.failure??null)};
    if(cycles){
      const detected=matched(peers[1],a);
      const correlates=peers[1].events.filter(e=>["played","decoded"].includes(e.kind)&&e.confidence?.every(c=>c>2)&&a.events.some(s=>["sent","suppressed"].includes(s.kind)&&s.id===e.id));
      const select=a.events.find(e=>e.kind==="select");
      result.switchMs=select?detected.find(e=>e.sent.source===1&&e.sent.time>=select.time)?.time-select.time:null;
      result.cycles=a.events.filter(e=>e.kind==="close").map(close=>{
        const open=a.events.find(e=>e.kind==="open"&&e.time>close.time);
        const nextClose=a.events.find(e=>e.kind==="close"&&e.time>(open?.time??Infinity));
        return {closed:close.time,open:open?.time,after200:correlates.filter(e=>e.time>close.time+200&&e.time<(open?.time??Infinity)).length,recoveryMs:open?detected.find(e=>e.sent.time>=open.time&&e.sent.time<(nextClose?.time??Infinity))?.time-open.time:null};
      });
    }
    summary.push(result);
    writeFileSync(join(dir,"summary.json"),JSON.stringify(summary,null,2)+"\n");
    console.log(JSON.stringify(result));
  }finally{await Promise.allSettled(peers.map(p=>p.stop()));}
}
try {
  await server?.listen();
  raw("environment",{id,row,started:new Date().toISOString(),commit:execFileSync("git",["rev-parse","HEAD"],{encoding:"utf8"}).trim(),node:process.version,platform:process.platform,arch:process.arch,fixtureSha256:createHash("sha256").update(readFileSync("browser/pulses.js")).digest("hex"),trust:"scoped test PEM / WT leaf pin"});
  const only=process.env.VOICE_TRIAL;
  if(only==="probe")await trial("probe");
  else {
    for(let i=1;i<=10;i++)if(!only||only==="join-"+i)await trial("join-"+i);
    if(!only||only==="steady")await trial("steady",Number(process.env.VOICE_SECONDS??300));
    if(!only||only==="cycles")await trial("cycles",0,true);
  }
}finally{await server?.close();}
