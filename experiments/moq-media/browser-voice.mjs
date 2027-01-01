import { X509Certificate, createHash } from "node:crypto";
import { execFileSync } from "node:child_process";
import { appendFileSync, mkdirSync, readFileSync, writeFileSync, mkdtempSync, rmSync, renameSync, existsSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium, webkit } from "playwright";
import { createServer } from "vite";
import { measureVoice } from "./voice-measure.mjs";

const here = fileURLToPath(new URL(".", import.meta.url));
process.chdir(here);
const row = process.argv[2] ?? "clean";
const diagnostic = row === "probe";
const browserType = row === "webkit" ? webkit : chromium;
const url = process.env.VOICE_URL ?? "https://127.0.0.1:4443";
const cert = new X509Certificate(readFileSync("certs/localhost.pem"));
const hash = cert.fingerprint256.replaceAll(":", "").toLowerCase();
const root = fileURLToPath(new URL("./browser/", import.meta.url));
const id = process.env.VOICE_ID ?? new Date().toISOString().replace(/[^0-9]/g, "").slice(0, 14);
const dir = join("results", "raw", id + "-" + row);
mkdirSync(dir, { recursive: true });
const write = (file, data) => appendFileSync(join(dir, file), JSON.stringify(data, (_, v) => typeof v === "bigint" ? String(v) : v) + "\n");
const sleep = ms => new Promise(r => setTimeout(r, ms));
const now = () => performance.timeOrigin + performance.now();
const cpuSeconds = t => t.split(":").reduce((a,b) => a*60+Number(b),0);

function processTree(profile, relayPid = null) {
  const processes = execFileSync("ps", ["-axo", "pid=,ppid=,rss=,time=,command="], { encoding: "utf8" }).trim().split("\n").map(line => {
    const [,pid,ppid,rss,time,command] = line.trim().match(/^(\d+)\s+(\d+)\s+(\d+)\s+(\S+)\s+(.*)$/) ?? [];
    return { pid: Number(pid), ppid: Number(ppid), rss: Number(rss), cpu: cpuSeconds(time ?? "0"), command };
  });
  const pids = new Set(relayPid ? [Number(relayPid)] : processes.filter(p => p.command?.includes("--user-data-dir=" + profile)).map(p => p.pid));
  let size;
  do {
    size = pids.size;
    for (const p of processes) if (pids.has(p.ppid)) pids.add(p.pid);
  } while (size !== pids.size);
  const tree = processes.filter(p => pids.has(p.pid));
  return { count: tree.length, rssMiB: tree.reduce((s,p)=>s+p.rss,0)/1024, cpu: tree.reduce((s,p)=>s+p.cpu,0) };
}
const server = await createServer({ root, server: { host:"127.0.0.1", port:5179, strictPort:true, fs:{ deny:["**/certs/**","**/*.key","**/*.pem"] } } });
const summary = [];
const contexts = [];
const only = process.env.VOICE_TRIAL;
const resume = process.env.VOICE_RESUME === "1";
if (resume) {
  try { summary.push(...JSON.parse(readFileSync(join(dir, "summary.json"), "utf8"))); }
  catch (e) { if (e.code !== "ENOENT") throw e; }
}
const skipJoins = process.env.VOICE_SKIP_JOINS === "1";
const router = process.env.VOICE_ROUTER;
const routerCounters = () => router ? {
  tc:execFileSync("docker",["exec",router,"tc","-s","qdisc","show","dev","eth0"],{encoding:"utf8"}),
  firewall:execFileSync("docker",["exec",router,"iptables","-nvxL"],{encoding:"utf8"}),
} : undefined;
const profiles = [];
const mode = ["clean","shaped","probe","restore"].includes(row) ? "wt" : "auto";
async function trial(name, steadySeconds = 0) {
  if (summary.some(s=>s.name===name) || (only && only !== name) || (skipJoins && name.startsWith("join-"))) return;
  // Restarting an interrupted trial must not mingle its old samples with the new profile.
  for (const suffix of ["A", "B", "browser"]) {
    const path = join(dir, name + "-" + suffix + ".jsonl");
    if (existsSync(path)) renameSync(path, path + ".partial-" + Date.now());
  }
  const samples = [[],[]];
  const networkBefore=routerCounters();
  const pages = [];
  const socketAttempts = [[], []];
  try {
    for (const peer of ["A","B"]) {
      const profile = mkdtempSync(join(tmpdir(),"moq-voice-"));
      profiles.push(profile);
      const args = ["--autoplay-policy=no-user-gesture-required","--disable-background-timer-throttling","--disable-renderer-backgrounding"];
      const context = await browserType.launchPersistentContext(profile, { headless:true, ...(browserType === chromium ? {args} : {}) });
      contexts.push(context);
      const page = context.pages()[0];
      pages.push(page);
      write(name+"-browser.jsonl",{peer,version:context.browser()?.version(),userAgent:await page.evaluate(()=>navigator.userAgent)});
      const sockets = socketAttempts[pages.length - 1];
      page.on("websocket", socket => {
        if (!socket.url().startsWith("wss://")) return;
        const attempt = { name: "WebSocket", time: now(), observed: "playwright" };
        sockets.push(attempt);
        write(name+"-browser.jsonl", { peer, attempt });
      });
      page.on("console", message => {
        const text = message.text();
        if (message.type() === "error" || message.type() === "warn") {
          write(name+"-browser.jsonl", { peer, type: message.type(), text });
        }
        if (text.includes("WebSocket connection to 'wss://")) {
          sockets.push({ name: "WebSocket", time: now(), observed: "browser-error" });
        }
      });
      page.on("pageerror", e => write(name+"-browser.jsonl",{peer,error:String(e)}));
      await page.goto("http://127.0.0.1:5179/voice.html");
      await page.click("#unlock");
      await page.waitForFunction(()=>window.ready?.(),null,{timeout:10000});
      await page.evaluate(peer=>window.prepare(peer),peer);
    }
    const sample = async phase => {
      await Promise.all(pages.map(async (page,i) => {
        const before = now();
        const pings = [];
        for (let j=0;j<3;j++) {
          const a=now();
          const b=await page.evaluate(()=>performance.timeOrigin+performance.now());
          const c=now();
          pings.push({offset:b-(a+c)/2,rtt:c-a});
        }
        const calibration=pings.sort((a,b)=>a.rtt-b.rtt)[0];
        const data = await page.evaluate(()=>window.sampleVoice());
        const after = now();
        const entry = { phase, hostBefore:before,hostAfter:after,calibration,...data,tree:processTree(profiles[i]),relayTree: i===0 && process.env.VOICE_RELAY_PID ? processTree(null,process.env.VOICE_RELAY_PID) : undefined };
        samples[i].push(entry);
        write(name+"-"+["A","B"][i]+".jsonl", entry);
      }));
    };
    for(let i=0;i<(steadySeconds ? 10 : 1);i++){ await sample("idle"); await sleep(1000); }
    const run = id+"-"+row+"-"+name;
    await Promise.all(pages.map((p,i)=>p.evaluate(config=>{void window.startVoice(config);},{peer:["A","B"][i],run,url,hash,mode})));
    const start = Math.min(...await Promise.all(pages.map(p=>p.evaluate(()=>window.voiceStarted()))));
    const warmup = steadySeconds ? (diagnostic ? 2 : 30) : 0;
    const end = start + (warmup+steadySeconds)*1000;
    const deadline = steadySeconds ? end+1500 : start+10000;
    const step = process.env.VOICE_STEP === "1";
    if (step && (!router || !diagnostic || steadySeconds < 240)) throw new Error("step requires router and >=240s probe");
    const transitions = [];
    let nextSample=now();
    while (now() < deadline) {
      if (step && transitions.length === 0 && now() >= start+60000) {
        execFileSync("./voice-router.sh", ["shape"]);
        transitions.push({ kind:"shape", time:now(), counters:routerCounters() });
        write(name+"-transitions.jsonl", transitions.at(-1));
      }
      if (step && transitions.length === 1 && now() >= start+180000) {
        const counters=routerCounters();
        execFileSync("./voice-router.sh", ["unshape"]);
        transitions.push({ kind:"restore", time:now(), counters });
        write(name+"-transitions.jsonl", transitions.at(-1));
      }
      await sample(now() < start+warmup*1000 ? "warmup" : now() < end ? "steady" : "tail");
      const hasPlayout = samples.every(items=>items.some(s=>s.events.some(e=>e.type==="played" && e.confidence.every(c=>c>2))));
      if (!steadySeconds && row !== "bad-cert" && hasPlayout) break;
      if (steadySeconds && now()-start>15000 && !hasPlayout && samples.every(items=>items.at(-1).failure)) break;
      nextSample+=steadySeconds ? 1000 : 100;
      await sleep(Math.max(0,nextSample-now()));
    }
    const result = { name, steadySeconds, completedAt:new Date().toISOString(), actualSeconds:(now()-start)/1000, measuredStart:start+warmup*1000, measuredEnd:end, networkBefore,networkAfter:routerCounters(), directions:[], participants:[], transports:samples.map(s=>[...new Set(s.map(x=>x.transport).filter(Boolean))]), protocols:samples.map(s=>[...new Set(s.map(x=>x.protocol).filter(Boolean))]), failures:samples.map(s=>[...new Set(s.flatMap(x=>[x.failure,...x.errors]).filter(Boolean))]), attempts:samples.map((s,i)=>[...s.at(-1).attempts,...socketAttempts[i]]) };
    if (step) result.transitions = transitions;
    measureVoice(row, result, samples);
    summary.push(result);
    writeFileSync(join(dir,"summary.json.tmp"),JSON.stringify(summary,null,2)+"\n");
    renameSync(join(dir,"summary.json.tmp"),join(dir,"summary.json"));
    console.log(JSON.stringify(result));
  } finally {
    await Promise.allSettled(pages.map(p=>p.evaluate(()=>window.stopVoice())));
    await Promise.allSettled(contexts.splice(0).map(c=>c.close()));
    for(const p of profiles.splice(0))rmSync(p,{recursive:true,force:true});
  }
}
try {
  await server.listen();
  write("environment.jsonl",{row,url,mode,started:new Date().toISOString(),node:process.version,platform:process.platform,arch:process.arch,certificateMode:cert.issuer===cert.subject?"self-signed leaf":"test CA signed leaf",fixtureSha256:createHash("sha256").update(readFileSync("browser/pulses.js")).digest("hex"),commit:execFileSync("git",["rev-parse","HEAD"],{encoding:"utf8"}).trim()});
  if(diagnostic)await trial("probe",Number(process.env.VOICE_PROBE_SECONDS ?? 8));
  else if (["clean", "shaped", "fallback"].includes(row)) {
    for (let i = 1; i <= 10; i++) await trial("join-" + i);
    const joins = summary.filter(t => t.name.startsWith("join-"));
    if (row !== "fallback" || !joins.length || joins.some(t => t.transports.every(p => p.includes("websocket")))) {
      for (let i = 1; i <= 3; i++) await trial("steady-" + i, 300);
    }
  }
  else if(row==="webkit")await trial("steady",900);
  else if(["bad-cert","restore"].includes(row))await trial(row);
  else throw new Error("Unknown row "+row);
  if (!summary.length) throw new Error("No matching trial");
  process.exitCode=summary.some(s=>s.status==="FAIL")?1:summary.some(s=>s.status==="BLOCKED")?2:0;
} catch(e){write("error.jsonl",{error:String(e),stack:e.stack});console.error(e);process.exitCode=2;}
finally {await server.close();}
