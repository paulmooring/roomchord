import { spawn } from "node:child_process";
import { once } from "node:events";
import { createInterface } from "node:readline";
import { readFileSync,writeFileSync } from "node:fs";
import { X509Certificate } from "node:crypto";
import { chromium } from "playwright";
import { createServer } from "vite";
import { join } from "node:path";
const sleep = ms => new Promise(r => setTimeout(r,ms));
const server=await createServer({root:join(process.cwd(),"browser"),server:{host:"127.0.0.1",port:5179,strictPort:true,fs:{deny:["**/certs/**","**/*.key","**/*.pem"]}}});
await server.listen();
let child,browser;
const events=[], paints=[], errors=[];
try {
 const hash=new X509Certificate(readFileSync("certs/localhost.pem")).fingerprint256.replaceAll(":","").toLowerCase();
 child=spawn("target/release/native-video",[JSON.stringify({run:"f2b-pipe-smoke",publish:true,width:1920,height:1080,fps:60,bitrate:8000000,frames_stdin:true})],{stdio:["pipe","pipe","inherit"]});
 createInterface({input:child.stdout}).on("line",l=>{try{events.push(JSON.parse(l));}catch{}});
 child.stdin.on("error",e=>errors.push(String(e)));
 browser=await chromium.launch({channel:"chrome",headless:true});
 const page=await browser.newPage({viewport:{width:1920,height:1080}});
 await page.goto("http://127.0.0.1:5179/video.html");
 await page.waitForFunction(()=>window.startVideo);
 await page.evaluate(hash=>{void window.startVideo({run:"f2b-pipe-smoke",url:"https://127.0.0.1:4443",hash,publisher:false,width:1920,height:1080,fps:60,bitrate:8000000,cellWidth:12,cellHeight:12});},hash);
 const base=Date.now();
 const frame=Buffer.alloc(1920*1080*3/2,128);
 for(let i=0;i<600;i++){
  const stamp=Date.now()>>>0;
  for(let bit=0;bit<56;bit++){
   const value=(bit<24?i>>>bit:stamp>>>(bit-24))&1?235:16;
   for(let y=0;y<12;y++)frame.fill(value,y*1920+bit*12,y*1920+(bit+1)*12);
  }
  if(!child.stdin.write(frame))await once(child.stdin,"drain");
  if(i%30===0){const data=await page.evaluate(()=>window.sampleVideo());paints.push(...data.events.filter(e=>e.kind==="rendered"));if(data.failure)errors.push(data.failure);errors.push(...data.errors);}
  await sleep(Math.max(0,base+(i+1)*1000/60-Date.now()));
 }
 child.stdin.end();await once(child,"exit");
 await sleep(1000);const data=await page.evaluate(()=>window.sampleVideo());paints.push(...data.events.filter(e=>e.kind==="rendered"));
 writeFileSync("results/fedora-f2b-pipe-smoke.json",JSON.stringify({source:"generated I420 binary-cell fixture; no portal",backend:events.find(e=>e.kind==="backend"),catalog:events.find(e=>e.kind==="catalog"),connection:events.find(e=>e.kind==="connection"),end:events.find(e=>e.kind==="end"),rendered:paints.length,firstPaint:paints[0],lastPaint:paints.at(-1),errors},null,2)+"\n");
} finally {child?.kill();await browser?.close();await server.close();}
