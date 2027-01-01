import { spawn } from "node:child_process";
import { createInterface } from "node:readline";
import { readFileSync, writeFileSync, mkdtempSync, rmSync } from "node:fs";
import { X509Certificate } from "node:crypto";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { chromium } from "playwright";
import { createServer } from "vite";
import { tree, resources } from "./process-measure.mjs";

const mode = process.argv[2];
const fps = mode === "f6" ? 30 : 60;
const f2c = mode === "f2c" || mode === "f2d" || mode === "f6";
const run = f2c ? `fedora-${mode}-live` : "fedora-f2b-" + mode;
const steadySeconds = f2c ? 120 : 300;
const sleep = ms => new Promise(r => setTimeout(r, ms));
const now = () => Date.now();
const hash = new X509Certificate(readFileSync("certs/localhost.pem")).fingerprint256.replaceAll(":","").toLowerCase();
const server = await createServer({root:join(process.cwd(),"browser"),server:{host:"127.0.0.1",port:5179,strictPort:true,fs:{deny:["**/certs/**","**/*.key","**/*.pem"]}}});
await server.listen();
const events = [], portal = [], joins = [], watcherSamples = [], publisherSamples = [], painted = [];
let capture, context, profile, exited, start, end, watcherErrors = [], catalog, configs = [], stop = false, transport, protocol;
const stopCapture = () => { if(capture && !exited) { try { process.kill(-capture.pid,"SIGTERM"); } catch(e) { if(e.code!=="ESRCH") throw e; } } };
for (const signal of ["SIGTERM","SIGINT"]) process.on(signal,()=>{stop=true; stopCapture();});
async function closeWatcher(){
  if(context) await context.close();
  if(profile) rmSync(profile,{recursive:true,force:true});
  context = profile = undefined;
}
async function watcher(){
  profile = mkdtempSync(join(tmpdir(),"f2b-chrome-"));
  context = await chromium.launchPersistentContext(profile,{channel:"chrome",headless:true,viewport:{width:1920,height:1080},args:["--disable-background-timer-throttling","--disable-renderer-backgrounding","--disable-backgrounding-occluded-windows"]});
  const page=context.pages()[0];
  page.on("pageerror",e=>watcherErrors.push(String(e)));
  await page.goto("http://127.0.0.1:5179/video.html");
  await page.waitForFunction(()=>window.startVideo);
  await page.evaluate(c=>{void window.startVideo(c);},{run,url:"https://127.0.0.1:4443",hash,publisher:false,width:1920,height:1080,fps,bitrate:fps===30?4000000:8000000,cellWidth:12,cellHeight:12});
  return page;
}
const percentile = (values,p)=>values.length?[...values].sort((a,b)=>a-b)[Math.ceil(values.length*p)-1]:null;
try {
  capture=spawn("portal-probe/target/release/portal-probe",["live",...(process.env.F2C_APP_ID?["--app-id",process.env.F2C_APP_ID]:[])],{env:{...process.env,F2B_RUN:run,F2B_SECONDS:mode==="f6"?"140":f2c?"210":mode==="revoke"?"90":"340"},detached:true,stdio:["ignore","pipe","inherit"]});
  capture.on("exit",(code,signal)=>{exited={code,signal,time:now()};});
  createInterface({input:capture.stdout}).on("line",line=>{
    try {const e=JSON.parse(line);events.push(e);if(e.kind!=="capture_frame")console.log(line);}
    catch {portal.push(line);console.log(line);}
  });
  while(!stop&&!exited&&!events.some(e=>e.kind==="capture_frame")) await sleep(100);
  if(exited||stop) throw Error("capture failed before first chart frame");
  console.log("PUBLISH ACTIVE",new Date().toISOString());
  let page=await watcher(), joinCount=0, joined=false, lastResourceSample=0;
  const deadline=now()+350000;
  let announced=false;
  while(!stop&&now()<deadline){
    const data=await page.evaluate(()=>window.sampleVideo());
    configs.push(...data.configs);
    catalog=data.catalog??catalog;
    transport=data.transport??transport;
    protocol=data.protocol??protocol;
    if(data.failure||data.errors.length) watcherErrors.push(data.failure??data.errors);
    const valid=data.events.filter(e=>e.kind==="rendered"&&((Math.floor(e.time)-e.stamp)>>>0)<5000);
    if(!joined&&valid.length){
      joins.push(valid[0].time-data.started);
      joined=true;joinCount++;
      console.log("JOIN",joinCount,joins.at(-1));
      if((mode==="steady"||f2c)&&joinCount<3){
        await closeWatcher();page=await watcher();joined=false;continue;
      }
      start=now()+1000;end=start+steadySeconds*1000;
    }
    if(joined){
      painted.push(...valid);
      if(now()-lastResourceSample>=1000){
        lastResourceSample=now();
        watcherSamples.push({time:now(),tree:tree(null,profile)});
        if(!exited)publisherSamples.push({time:now(),tree:tree(capture.pid)});
      }
    }
    if(exited&&now()-exited.time>3000)break;
    if(f2c&&end&&now()>end&&!announced){console.log(mode==="f6"?"STEADY COMPLETE; waiting for automatic close":"STEADY COMPLETE; stop sharing now");announced=true;}
    if(mode==="steady"&&end&&now()>end+1000)break;
    await sleep(500);
  }
} finally {
  if(capture&&!exited){
    // Normal steady completion waits for the portal's own client-close deadline.
    if(!stop&&mode==="steady"&&end&&now()>end) {
      for(let i=0;i<90&&!exited;i++)await sleep(500);
    }
    if(!exited){stopCapture();await sleep(500);}
  }
  await closeWatcher();
  await server.close();
  const source=new Set(events.filter(e=>e.kind==="capture_frame").map(e=>e.id+":"+e.stamp));
  const unique=new Map();
  for(const e of painted)if(source.has(e.id+":"+e.stamp)&&!unique.has(e.id))unique.set(e.id,e);
  const actualEnd=Math.min(end??now(),exited?.time??now());
  const seconds=start?Math.max(0,Math.floor((actualEnd-start)/1000)):0;
  const windows=Array(seconds).fill(0);const lat=[];
  for(const e of unique.values())if(start&&e.time>=start&&e.time<start+seconds*1000){
    windows[Math.floor((e.time-start)/1000)]++;lat.push((Math.floor(e.time)-e.stamp)>>>0);
  }
  const stats=events.filter(e=>e.kind==="stats"&&e.time>=start&&e.time<=start+seconds*1000);
  const a=stats[0],b=stats.at(-1);
  const closeLine=portal.find(line=>line.startsWith("portal user-revoke")||line.startsWith("portal client-close"));
  const closeMatch=closeLine?.match(/portal (user-revoke(?:-after-worker-exit)?|client-close) monotonic_ns=(\d+) epoch_ms=(\d+)/);
  const captureEnd=events.findLast(e=>e.kind==="capture_end");
  const stopOutcome=closeMatch?{kind:closeMatch[1],notificationNs:Number(closeMatch[2]),notificationEpochMs:Number(closeMatch[3]),lastFrameMinusNotificationMs:captureEnd?.last_frame_monotonic_ns?(captureEnd.last_frame_monotonic_ns-Number(closeMatch[2]))/1e6:null,workerEndMinusNotificationMs:captureEnd?(captureEnd.monotonic_ns-Number(closeMatch[2]))/1e6:null}:null;
  const publisherEnd=events.findLast(e=>e.kind==="end");
  if(stopOutcome&&publisherEnd?.last_published_ms!=null){
    stopOutcome.lastPublishedMinusNotificationMs=publisherEnd.last_published_ms-stopOutcome.notificationEpochMs;
  }
  const summary={mode,portal,transport,protocol,exited,joins,joinP95:percentile(joins,.95),stopOutcome,publisherEndAfterCaptureEndMs:publisherEnd&&captureEnd?publisherEnd.time-captureEnd.time:null,seconds,start,actualEnd,distinct:lat.length,distinctFps:seconds?lat.length/seconds:null,windows,windowCompliance:seconds?windows.filter(v=>v>=(fps===30?29:55)).length/seconds:null,missingLatePercent:seconds?100*(1-lat.filter(v=>v<=300).length/(seconds*fps)):null,latencyP95:percentile(lat,.95),payloadMbps:a&&b&&b!==a?(b.bytes-a.bytes)*8/(b.time-a.time)/1000:null,publisherResources:resources({samples:publisherSamples},start,start+seconds*1000),watcherResources:resources({samples:watcherSamples},start,start+seconds*1000),catalog,configs,watcherErrors:[...new Set(watcherErrors.map(JSON.stringify))],captureStart:events.find(e=>e.kind==="capture_start"),captureEnd,captureBus:events.findLast(e=>e.kind==="capture_bus"),backend:events.find(e=>e.kind==="backend"),lastStats:events.findLast(e=>e.kind==="stats"),publisherEnd,lastPaint:[...unique.values()].at(-1),watcherObservedThrough:watcherSamples.at(-1)?.time};
  if(mode==="f6"){
    Object.assign(summary,{requestedFps:fps,requestedBitrate:4000000,requestedGeometry:"1920x1080",requestedSteadySeconds:steadySeconds,pickerTimeoutSeconds:180});
    if(!source.size){
      summary.status="BLOCKED";
      summary.reason="No chart frames acquired";
      summary.publisherResources.peakRSSMiB=null;
      summary.watcherResources.peakRSSMiB=null;
    }
  }
  writeFileSync("results/"+run+".json",JSON.stringify(summary,null,2)+"\n");
  console.log(JSON.stringify(summary));
}
