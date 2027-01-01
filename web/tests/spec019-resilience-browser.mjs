// Disposable HTTPS/PostgreSQL fixture. The test owns the server process.
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { chromium } from "playwright";
const origin=process.env.SQUELCH_TEST_ORIGIN;
const username=process.env.SQUELCH_TEST_OWNER;
const password=process.env.SQUELCH_TEST_PASSWORD;
assert.ok(origin&&username&&password&&process.env.SQUELCH_TEST_DISPOSABLE==="1"&&process.env.DATABASE_URL);
const serverBinary=process.env.SQUELCH_TEST_SERVER_BINARY??"target/debug/server";
const psql=process.env.SQUELCH_TEST_PSQL??"psql";
const browser=await chromium.launch({channel:"chromium",args:["--disable-quic","--disable-http2"]});
let server;
let stage="start";
const wait=locator=>locator.waitFor({timeout:30000});
async function startServer(){
  server=spawn(serverBinary,[],{env:process.env,stdio:"ignore"});
  for(let i=0;i<100;i++){
    if(server.exitCode!==null)throw Error("Server exited");
    try{if((await fetch(origin+"/health")).ok)return;}catch{}
    await new Promise(resolve=>setTimeout(resolve,100));
  }
  throw Error("Server health timeout");
}
async function stopServer(){
  if(!server||server.exitCode!==null)return;
  await new Promise(resolve=>{server.once("exit",resolve);server.kill("SIGTERM");});
}
async function login(tab){
  await tab.goto(origin);
  await tab.getByLabel("Username").fill(username);
  await tab.getByLabel("Password").fill(password);
  await tab.getByRole("button",{name:"Connect",exact:true}).click();
  await wait(tab.getByRole("heading",{name:"# general",exact:true}));
}
const text=(tab,body)=>tab.getByText(body,{exact:true});
const message="Spec 019 interrupted committed delivery";
try{
  await startServer();
  const sender=await (await browser.newContext()).newPage();
  const companion=await (await browser.newContext()).newPage();
  const stale=await (await browser.newContext()).newPage();
  for(const tab of [sender,companion,stale])await tab.addInitScript(()=>{globalThis.WebTransport=undefined;});
  let accepted, request, interrupted=false;
  const committed=new Promise(resolve=>accepted=resolve);
  let wss=0;
  await sender.routeWebSocket("**/chat",client=>{
    const upstream=client.connectToServer();wss++;
    client.onMessage(data=>{
      const frame=JSON.parse(data);
      if(frame.type==="send_message"&&frame.body===message&&!request){request=frame.request_id;interrupted=true;}
      upstream.send(data);
    });
    upstream.onMessage(data=>{
      const frame=JSON.parse(data);
      if(interrupted){
        if(frame.type==="ack"&&frame.request_id===request){accepted();}
        return; // Deliberately withhold the outcome and event on the interrupted connection.
      }
      client.send(data);
    });
    upstream.onClose(()=>{interrupted=false;client.close();});
    client.onClose(()=>{interrupted=false;upstream.close();});
  });
  stage="login";
  await login(sender);await login(companion);await login(stale);
  const staleId=await stale.evaluate(async()=>{
    const result=await fetch("/api/v1/auth/sessions",{headers:{"X-Squelch-Client":"web"},credentials:"same-origin"});
    return (await result.json()).current_session_id;
  });
  assert.match(staleId,/^[0-9a-f-]{36}$/);
  await companion.getByLabel("Message",{exact:true}).fill("Safe unsent draft across restart");
  stage="interrupt acknowledgement";
  await sender.getByLabel("Message",{exact:true}).fill(message);
  await sender.getByLabel("Message",{exact:true}).press("Enter");
  let timer;
  try{
    await Promise.race([committed,new Promise((_,reject)=>timer=setTimeout(()=>reject(Error("Commit acknowledgement timeout")),15000))]);
  }finally{clearTimeout(timer);}
  await stopServer();
  await sender.getByLabel("Message",{exact:true}).waitFor({state:"detached",timeout:30000});
  await stale.getByRole("heading",{name:"# general",exact:true}).waitFor({state:"detached",timeout:30000});
  const update=spawnSync(psql,[process.env.DATABASE_URL,"-v","ON_ERROR_STOP=1","-v","target="+staleId],{
    input:"UPDATE sessions SET revoked_at=now() WHERE id=:'target';\n",encoding:"utf8"
  });
  assert.equal(update.status,0);
  stage="server restart and recovery";
  await startServer();
  await wait(sender.getByRole("heading",{name:"# general",exact:true}));
  await wait(text(sender,message));
  await wait(companion.getByRole("heading",{name:"# general",exact:true}));
  await companion.waitForFunction(()=>document.querySelector("#message")?.value==="Safe unsent draft across restart");
  await wait(stale.getByRole("button",{name:"Connect",exact:true}));
  assert.equal(await stale.getByRole("heading",{name:"# general",exact:true}).count(),0);
  assert.equal(await text(sender,message).count(),1);
  assert.equal(await sender.locator(".deliveries li").count(),0);
  const count=spawnSync(psql,[process.env.DATABASE_URL,"-At","-v","ON_ERROR_STOP=1","-v","target="+message],{
    input:"SELECT count(*) FROM messages WHERE body=:'target';\n",encoding:"utf8"
  });
  assert.equal(count.status,0);
  assert.equal(count.stdout.trim(),"1");
  assert.ok(wss>=2);
  console.log("PASS: actual WSS send committed before interrupted acknowledgement, server restart, exactly one persisted message, draft restored and revoked offline session denied");
}catch(error){
  console.log("FAIL:",stage,String(error.stack).match(/spec019-resilience-browser\.mjs:\d+:\d+/)?.[0]??"");
  process.exitCode=1;
}finally{await browser.close();await stopServer();}
