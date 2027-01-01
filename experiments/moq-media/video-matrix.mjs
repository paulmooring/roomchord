import { spawn, execFileSync } from "node:child_process";
import { createInterface } from "node:readline";
import { mkdirSync, readFileSync, writeFileSync, appendFileSync, mkdtempSync, rmSync, existsSync, readdirSync, renameSync } from "node:fs";
import { X509Certificate, createHash } from "node:crypto";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { chromium } from "playwright";
import { createServer } from "vite";
import { stats } from "./voice-measure.mjs";

const row = process.argv[2];
const variants = {
  "browser-native": {publisher:"browser", fps:60, width:1920,height:1080,bitrate:8000000,codec:"avc1"},
  "native-browser": {publisher:"native", fps:60,width:1920,height:1080,bitrate:8000000,codec:"avc1"},
  "camera": {publisher:"native", fps:30,width:1920,height:1080,bitrate:4000000,codec:"avc1"},
  "vp8": {publisher:"browser", fps:30,width:1280,height:720,bitrate:2000000,codec:"vp8"},
};
const config = variants[row];
if(config)config.paintedObserver=process.env.VIDEO_PAINT_OBSERVER!=="0";
if (!config) throw Error("unknown row");
const id = process.env.VIDEO_ID ?? new Date().toISOString().replace(/\W/g,"").slice(0,14);
if(!/^[a-zA-Z0-9-]+$/.test(id))throw Error("VIDEO_ID must be alphanumeric or hyphenated");
const dir = join("results/raw", id+"-"+row);
mkdirSync(dir,{recursive:true});
const now = () => performance.timeOrigin + performance.now();
const sleep = ms => new Promise(resolve=>setTimeout(resolve,ms));
const hash = new X509Certificate(readFileSync("certs/localhost.pem")).fingerprint256.replaceAll(":","").toLowerCase();
const raw = (name,data) => appendFileSync(join(dir,name+".jsonl"),JSON.stringify(data,(_,v)=>typeof v==="bigint"?String(v):v)+"\n");
const cpuSeconds = t=>t.split(":").reduce((a,b)=>a*60+Number(b),0);
function tree(pid,profile) {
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
function native(publisher,run,name) {
  const child=spawn("target/release/native-video",[JSON.stringify({...config,run,publish:publisher})],{stdio:["ignore","pipe","pipe"]});
  const events=[]; const samples=[]; let error,backend=[],catalog,connection;
  const done=new Promise(resolve=>{
    child.once("exit",(code,signal)=>{error={code,signal};resolve();});
    child.once("error",e=>{error=String(e);raw(name+"-native-stderr",{message:error});resolve();});
  });
  child.stderr.on("data",data=>{
    const message=String(data); raw(name+"-native-stderr",{message});
    if(message.includes("hardware") || message.includes("encoder preset"))backend.push(message.trim());
  });
  createInterface({input:child.stdout}).on("line",line=>{
    try {
      const e=JSON.parse(line); raw(name+"-native",e);
      if(e.kind==="catalog")catalog=e.catalog;
      if(e.kind==="connection")connection=e;
      events.push(e);
    } catch(e) {raw(name+"-native-stderr",{message:String(e)});}
  });
  return {kind:"native",events,samples,get error(){return error;},get backend(){return backend;},get catalog(){return catalog;},get connection(){return connection;},
    async sample(){const s={time:now(),tree:tree(child.pid),bytes:events.findLast(e=>e.kind==="stats")?.bytes};samples.push(s);raw(name+"-native-resources",s);},
    async stop(){child.kill("SIGTERM");await done;}
  };
}
async function browser(publisher,run,name) {
  const role=publisher?"publisher":"watcher";
  const profile=mkdtempSync(join(tmpdir(),"moq-video-"));
  let context;
  try {
  context=await chromium.launchPersistentContext(profile,{headless:true,viewport:{width:1920,height:1080},args:["--disable-background-timer-throttling","--disable-renderer-backgrounding","--disable-backgrounding-occluded-windows","--enable-logging=stderr","--vmodule=*video_encoder*=2,*video_decoder*=2"]});
  const page=context.pages()[0];
  const cdp=await context.newCDPSession(page);
  const media=[];
  const browserVersion=await cdp.send("Browser.getVersion");
  raw(name+"-"+role+"-version",browserVersion);
  for(const event of ["playerPropertiesChanged","playerEventsAdded","playerMessagesLogged","playerErrorsRaised"])cdp.on("Media."+event,data=>{media.push(data);raw(name+"-"+role+"-media",data);});
  await cdp.send("Media.enable");
  page.on("pageerror",e=>raw(name+"-"+role+"-errors",{error:String(e)}));
  page.on("console",m=>{if(["warning","error"].includes(m.type()))raw(name+"-"+role+"-errors",{error:m.text()});});
  await page.goto("http://127.0.0.1:5179/video.html");
  await page.waitForFunction(()=>window.startVideo);
  const samples=[],events=[],configs=[];
  let failure;
  return {kind:"browser",samples,events,get error(){return failure;},get backend(){return {configs,media};},get catalog(){return samples.findLast(s=>s.catalog)?.catalog;},get connection(){return samples.findLast(s=>s.transport);},
    async start(){await page.evaluate(c=>{void window.startVideo(c);},{...config,publisher,run,url:"https://127.0.0.1:4443",hash});},
    async sample(){
      const pings=[];
      for(let i=0;i<3;i++){
        const before=now(),remote=await page.evaluate(()=>performance.timeOrigin+performance.now()),after=now();
        pings.push({offset:remote-(before+after)/2,bound:(after-before)/2+1});
      }
      const calibration=pings.sort((a,b)=>a.bound-b.bound)[0];
      const data=await page.evaluate(()=>window.sampleVideo());
      const s={...data,time:data.now-calibration.offset,calibration,tree:tree(null,profile),bytes:data.encoder?.bytes??data.decoder?.bytes,hostEpochDelta:Date.now()-now()};
      failure=data.failure??(data.errors.length?data.errors:null);
      samples.push(s); configs.push(...data.configs);
      if(!events.length && data.started)events.push({kind:"start",time:data.started-calibration.offset});
      events.push(...data.events.map(e=>({...e,rawTime:e.time,time:e.time-calibration.offset})));
      raw(name+"-"+role,s);
    },
    async stop(){try{await page.evaluate(()=>window.stopVideo());}finally{await context.close();rmSync(profile,{recursive:true,force:true});}}
  };
  } catch(e) {
    await context?.close();
    rmSync(profile,{recursive:true,force:true});
    throw e;
  }
}
function resources(p,start,end) {
  const samples=p.samples.filter(s=>s.time>=start&&s.time<=end);
  const cores=[];
  for(let i=1;i<samples.length;i++)cores.push((samples[i].tree.cpu-samples[i-1].tree.cpu)*1000/(samples[i].time-samples[i-1].time));
  return {samples:samples.length,cores:{...stats(cores),mean:cores.length?(samples.at(-1).tree.cpu-samples[0].tree.cpu)*1000/(samples.at(-1).time-samples[0].time):null},peakRSSMiB:Math.max(0,...samples.map(s=>s.tree.rssMiB)),processCounts:[...new Set(samples.map(s=>s.tree.count))]};
}
function summarize(sender,receiver,start,end,seconds) {
  const sent=new Map(sender.events.filter(e=>e.kind==="sent").map(e=>[e.id,e]));
  const received=receiver.events.filter(e=>["decoded","rendered"].includes(e.kind));
  // Reject corrupt or unrelated chart IDs by matching both counter and low epoch timestamp.
  const unique=new Map();
  for(const e of received){
    const source=sent.get(e.id);
    if(source && Math.abs((e.stamp-((source.rawTime??source.time)>>>0))|0)<=2 && !unique.has(e.id))unique.set(e.id,e);
  }
  const first=[...unique.values()][0];
  const join=first&&receiver.events.find(e=>e.kind==="start");
  const expected=[...sent.values()].filter(e=>e.time>=start&&e.time<end);
  const latency=expected.filter(e=>unique.has(e.id)).map(e=>unique.get(e.id).time-e.time);
  const windows=Array.from({length:seconds},()=>0);
  for(const e of unique.values())if(e.time>=start&&e.time<end)windows[Math.floor((e.time-start)/1000)]++;
  const min=config.fps===60?55:29;
  const rafEvents=receiver.events.filter(e=>e.kind==="raf"&&e.time>=start&&e.time<end);
  const rafDistinct=seconds?new Set(rafEvents.map(e=>e.id)).size/seconds:null;
  const rate=p=>{
    const samples=p.samples.filter(s=>s.time>=start&&s.time<=end&&s.bytes!==undefined);
    const a=samples[0],b=samples.at(-1);
    return a&&b&&a!==b?(b.bytes-a.bytes)*8/(b.time-a.time)/1000:null;
  };
  const browserPeers=[sender,receiver].filter(p=>p.kind==="browser");
  const bounds=browserPeers.flatMap(p=>p.samples.map(s=>s.calibration.bound));
  const clockAlignment=browserPeers.map(p=>{
    const samples=p.samples.filter(s=>!seconds||s.time>=start&&s.time<=end);
    const lower=Math.max(...samples.map(s=>s.calibration.offset-s.calibration.bound));
    const upper=Math.min(...samples.map(s=>s.calibration.offset+s.calibration.bound));
    const wallDelta=Math.max(0,...samples.map(s=>Math.abs(s.hostEpochDelta)));
    return {lower,upper,intersection:lower<=upper,wallDelta,
      maxPerSampleBound:Math.max(0,...samples.map(s=>s.calibration.bound))};
  });
  return {joinMs:join?first.time-join.time:null,seconds,expectedFrames:seconds*config.fps,generated:expected.length,
    distinct:windows.reduce((a,b)=>a+b,0),distinctFps:seconds?windows.reduce((a,b)=>a+b,0)/seconds:null,
    rafDistinctFps:rafDistinct,windowCompliance:seconds?windows.filter(v=>v>=min).length/seconds:null,
    missingLatePercent:seconds?100*(1-latency.filter(v=>v<=300&&v>=-10).length/(seconds*config.fps)):null,
    latencyMs:stats(latency),clockBoundMs:stats(bounds),clockAlignment,payloadMbps:rate(sender),receiveMbps:rate(receiver),
    publisherResources:resources(sender,start,end),watcherResources:resources(receiver,start,end),
    encodedStats:[sender.samples.findLast(s=>s.encoder)?.encoder??sender.events.findLast(e=>e.kind==="stats"),receiver.samples.findLast(s=>s.decoder)?.decoder],observedGeometry:[...new Set(received.map(e=>e.width+"x"+e.height))],catalog:[sender.catalog,receiver.catalog],backend:[sender.backend,receiver.backend],
    transport:[sender.connection?.transport,receiver.connection?.transport],protocol:[sender.connection?.protocol,receiver.connection?.protocol],
    errors:[sender.error??null,receiver.error??null]};
}
const server=await createServer({root:join(process.cwd(),"browser"),server:{host:"127.0.0.1",port:5179,strictPort:true,fs:{deny:["**/certs/**","**/*.key","**/*.pem"]}}});
const summaryFile=join(dir,"summary.json");
let stopRequested=false;
for(const signal of ["SIGTERM","SIGINT"])process.on(signal,()=>{stopRequested=true;});
const summary=process.env.VIDEO_RESUME==="1"&&existsSync(summaryFile)?JSON.parse(readFileSync(summaryFile)):[];
async function trial(name,seconds) {
  if(stopRequested||summary.some(s=>s.name===name&&s.completed))return;
  const previous=summary.findIndex(s=>s.name===name);
  if(previous>=0)summary.splice(previous,1);
  // Move incomplete attempt files aside before retrying, preserving raw evidence.
  const partial=readdirSync(dir).filter(file=>file.startsWith(name+"-"));
  if(partial.length){
    if(process.env.VIDEO_RESUME!=="1")throw Error("existing trial files; use VIDEO_RESUME=1 or a new VIDEO_ID");
    const archive=join(dir,"interrupted-"+name+"-"+Date.now());
    mkdirSync(archive);
    for(const file of partial)renameSync(join(dir,file),join(archive,file));
  }
  let sender,receiver;
  try {
    const run=id+"-"+row+"-"+name;
    sender=config.publisher==="native"?native(true,run,name):await browser(true,run,name);
    await sender.start?.();
    await sleep(1500);
    receiver=config.publisher==="native"||row==="vp8"?await browser(false,run,name):native(false,run,name);
    await receiver.start?.();
    const start=now()+(seconds?30000:0),end=start+seconds*1000;
    let next=now();
    const deadline=seconds?end+1000:now()+8000;
    while(!stopRequested&&now()<deadline) {
      await Promise.all([sender.sample(),receiver.sample()]);
      if(seconds&&process.env.VIDEO_RELAY_PID)raw(name+"-relay-resources",{time:now(),tree:tree(Number(process.env.VIDEO_RELAY_PID))});
      if(sender.error||receiver.error)break;
      if(!seconds&&receiver.events.some(e=>["rendered","decoded"].includes(e.kind)))break;
      next+=seconds?1000:100;
      if(seconds&&next<now())next=now()+1000;
      await sleep(Math.max(0,next-now()));
    }
    const result={name,start,end,...summarize(sender,receiver,start,end,seconds),completed:!stopRequested&&(!seconds||now()>=end)};
    // Do not duplicate raw browser samples in the sanitized summary.
    summary.push(result);
    writeFileSync(summaryFile,JSON.stringify(summary,null,2)+"\n");
    console.log(JSON.stringify({...result,backend:undefined}));
  } finally {
    await Promise.allSettled([sender?.stop(),receiver?.stop()]);
  }
}
try {
  await server.listen();
  raw("environment",{id,row,config,started:new Date().toISOString(),node:process.version,os:execFileSync("sw_vers",{encoding:"utf8"}),arch:process.arch,hardware:execFileSync("sysctl",["-n","machdep.cpu.brand_string"],{encoding:"utf8"}).trim(),commit:execFileSync("git",["rev-parse","HEAD"],{encoding:"utf8"}).trim(),pins:["moq-video 0.22.11","hang 0.22.7","@moq/publish 0.22.2","@moq/watch 0.22.1"],fixtureSha256:["browser/video.js","src/bin/native-video.rs"].map(p=>createHash("sha256").update(readFileSync(p)).digest("hex")),trust:"scoped S1 PEM / WT leaf pin",browser:chromium.executablePath().split("/").slice(-4).join("/")});
  const only=process.env.VIDEO_TRIAL;
  if(only==="probe")await trial("probe",Number(process.env.VIDEO_SECONDS??10));
  else {
    for(let i=1;i<=Number(process.env.VIDEO_JOINS??5);i++)if(!only||only==="join-"+i)await trial("join-"+i,0);
    if(!only||only==="steady")await trial("steady",Number(process.env.VIDEO_SECONDS??300));
  }
} finally {await server.close();}
if(stopRequested)process.exitCode=143;
