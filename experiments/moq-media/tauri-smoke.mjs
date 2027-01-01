// Direct-binary smoke with the webview driving actual invokes.
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";
import { mkdirSync, appendFileSync, writeFileSync } from "node:fs";
const id=process.env.VOICE_ID??new Date().toISOString().replace(/\W/g,"").slice(0,14)+"-tauri";
const dir="results/raw/"+id;
mkdirSync(dir,{recursive:true});
const sleep=ms=>new Promise(resolve=>setTimeout(resolve,ms));
const run="tauri-smoke";
const reader=spawn("target/release/native-voice",[JSON.stringify({url:"https://127.0.0.1:4443",trust:"certs/localhost.pem",run,peer:"B"})],{stdio:["pipe","pipe","pipe"]});
const app=spawn("target/release/moq-voice-tauri",[],{env:{...process.env,MOQ_VOICE_SMOKE:"1"},stdio:["ignore","pipe","pipe"]});
const lines=[],peer=[];
let appExit,peerExit;
const appDone=new Promise(resolve=>app.once("exit",(code,signal)=>{appExit={code,signal};resolve();}));
const peerDone=new Promise(resolve=>reader.once("exit",(code,signal)=>{peerExit={code,signal};resolve();}));
const write=(file,line)=>appendFileSync(dir+"/"+file,line+"\n");
app.stderr.on("data",data=>write("app-stderr.log",String(data)));
reader.stderr.on("data",data=>write("peer-stderr.log",String(data)));
createInterface({input:app.stdout}).on("line",line=>{lines.push(line);write("app.log",line);});
createInterface({input:reader.stdout}).on("line",line=>{peer.push(JSON.parse(line));write("peer.jsonl",line);});
try {
  const started=performance.now();
  await Promise.race([sleep(12000),appDone]);
  const aliveSeconds=(performance.now()-started)/1000;
  const statuses=lines.filter(l=>l.startsWith("ipc status ")).map(line=>{
    const m=line.match(/time=([\d.]+) calls=(\d+) statuses=(\d+) running=(true|false) value=(.*) error=(.*)$/);
    if(!m)throw Error("unexpected status payload");
    return {time:Number(m[1]),calls:Number(m[2]),statuses:Number(m[3]),running:m[4]==="true",value:m[5],error:m[6]};
  });
  const receivedBytes=Math.max(0,...peer.map(p=>p.received_bytes));
  const detected=peer.flatMap(p=>p.events).filter(e=>e.kind==="decoded"&&e.confidence?.every(c=>c>2)).length;
  const counts={start:lines.filter(l=>l.startsWith("ipc start ")).length,select:lines.filter(l=>l==="ipc select 1").length,stop:lines.filter(l=>l==="ipc stop").length,status:statuses.length};
  const statusHz=statuses.length>1?(statuses.length-1)*1000/(statuses.at(-1).time-statuses[0].time):null;
  const minStatusIntervalMs=statuses.length>1?Math.min(...statuses.slice(1).map((s,i)=>s.time-statuses[i].time)):null;
  const metadataOnly=statuses.length>0&&statuses.every(s=>/^None$|^Some\(\("[A-Za-z]+", "moq-lite-\d+", [01], (true|false), \d+\)\)$/.test(s.value))&&lines.filter(l=>l.startsWith("ipc ")).length===Object.values(counts).reduce((a,b)=>a+b,0);
  const result={id,aliveSeconds,aliveAtEnd:!appExit,appExit,peerExit,counts,statusHz,minStatusIntervalMs,metadataOnly,receivedBytes,detected,sourceOneObserved:statuses.some(s=>/moq-lite-\d+", 1,/.test(s.value)),lastStatus:statuses.at(-1),status:"BLOCKED"};
  if(result.aliveAtEnd&&aliveSeconds>=10)result.status=counts.start===1&&counts.select===1&&counts.stop===1&&statusHz<=2&&minStatusIntervalMs>=500&&metadataOnly&&receivedBytes>0&&detected>0&&result.sourceOneObserved&&statuses.at(-1)?.running===false?"PASS":"FAIL";
  writeFileSync("results/s3-tauri-smoke.json",JSON.stringify(result,null,2)+"\n");
  console.log(JSON.stringify(result));
  process.exitCode=result.status==="PASS"?0:1;
}finally{
  if(!appExit)app.kill();
  if(!peerExit){reader.stdin.end('{"command":"stop"}\n');await Promise.race([peerDone,sleep(1500)]);if(!peerExit)reader.kill();}
  await Promise.all([appDone,peerDone]);
}
