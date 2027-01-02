// Real HTTPS, disposable owner and three signup codes. Configure the server cap to 3.
import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import { chromium } from "playwright";
const origin=process.env.SQUELCH_TEST_ORIGIN, ownerName=process.env.SQUELCH_TEST_OWNER, password=process.env.SQUELCH_TEST_PASSWORD;
const codes=(process.env.SQUELCH_TEST_SIGNUP_CODES??"").split(",");
assert.ok(origin&&ownerName&&password&&codes.length>=3);
const browser=await chromium.launch({channel:"chromium",args:process.env.SQUELCH_TEST_WSS==="1"?["--disable-quic","--disable-http2"]:[]});
let stage="sign in";
const button=(page,name)=>page.getByRole("button",{name,exact:true});
const heading=(page,name)=>page.getByRole("heading",{name,exact:true});
const visible=locator=>locator.waitFor({timeout:20000});
const hidden=locator=>locator.waitFor({state:"detached",timeout:20000});
async function page() {
  const tab=await (await browser.newContext()).newPage({viewport:{width:1440,height:900}});
  tab.on("dialog",dialog=>dialog.accept());
  if(process.env.SQUELCH_TEST_WSS==="1")await tab.addInitScript(()=>{globalThis.WebTransport=undefined;});
  await tab.goto(origin);
  return tab;
}
async function signup(name,code) {
  const tab=await page();
  await button(tab, "Create account").click();
  await button(tab, "Register with signup code").click();
  await tab.locator("#username").fill(name);
  await tab.locator("#password").fill(randomBytes(24).toString("hex"));
  await tab.getByLabel("Signup code", { exact: true }).fill(code);
  await button(tab,"Register").click();
  await visible(heading(tab,"Community lobby"));
  return tab;
}
async function picker(tab, targets, group=false, name="") {
  await button(tab,"New DM / Group DM").click();
  const dialog=tab.getByRole("dialog",{name:"New DM / Group DM"});
  await dialog.getByLabel("Exact usernames (one per line)").fill(targets.join("\n"));
  if(group) await dialog.getByLabel("Create group DM").check();
  if(name) await dialog.getByLabel("Group name (optional)").fill(name);
  return dialog;
}
async function send(tab,body,thread=false) {
  const editor=tab.getByLabel(thread?"Thread message":"Message",{exact:true});
  await editor.fill(body);
  await editor.press("Enter");
  await visible(tab.locator(thread?".thread-pane":".conversation-slot").getByText(body,{exact:true}));
}
function row(tab,body) {return tab.locator(".conversation-slot .message-row").filter({has:tab.getByText(body,{exact:true})});}
async function startThread(tab,body,title) {
  await row(tab,body).getByRole("button",{name:"Reply",exact:true}).click();
  await tab.getByLabel("Thread message",{exact:true}).fill(title+" first reply");
  await tab.getByLabel("Thread message",{exact:true}).press("Enter");
  await visible(tab.locator(".thread-pane").getByText(title+" first reply",{exact:true}));
}

try {
  const a=await page(); await a.locator("#username").fill(ownerName); await a.locator("#password").fill(password);
  await button(a,"Connect").click(); await visible(heading(a,"# general"));
  const suffix=randomBytes(3).toString("hex");
  const bName="bob"+suffix,cName="carol"+suffix,dName="dana"+suffix;
  const b=await signup(bName,codes[0]), c=await signup(cName,codes[1]), d=await signup(dName,codes[2]);
  stage="recipient errors";
  let dialog=await picker(a,[ownerName]);
  await dialog.getByRole("button",{name:"Open direct message"}).click();
  await visible(dialog.getByText("Choose another account. You are already included.",{exact:true}));
  await dialog.getByLabel("Exact usernames (one per line)").fill("missing"+suffix);
  await dialog.getByRole("button",{name:"Open direct message"}).click();
  await visible(dialog.getByText("No matching local account. Check the exact username.",{exact:true}));
  await dialog.getByLabel("Exact usernames (one per line)").fill(bName+"\n"+bName.toUpperCase());
  await dialog.getByRole("button",{name:"Create group DM"}).click();
  await visible(dialog.getByText("Remove duplicate usernames.",{exact:true}));
  await dialog.getByLabel("Exact usernames (one per line)").fill([bName,cName,dName].join("\n"));
  await visible(dialog.getByText("4 / 3 participants (including you)",{exact:true}));
  await dialog.getByRole("button",{name:"Create group DM"}).click();
  await visible(dialog.getByText("This group would exceed the participant limit.",{exact:true}));
  await dialog.getByRole("button",{name:"Close",exact:true}).click();
  stage="1:1 DM convergence";
  dialog=await picker(a,[bName]); await dialog.getByRole("button",{name:"Open direct message"}).click();
  await visible(heading(a,bName));
  dialog=await picker(b,[ownerName]); await dialog.getByRole("button",{name:"Open direct message"}).click();
  await visible(heading(b,ownerName));
  await send(a,"private parent one"); await visible(row(b,"private parent one"));
  await send(a,"private parent two"); await visible(row(b,"private parent two"));
  stage="DM threads and drafts";
  await startThread(a,"private parent one","First discussion");
  await a.getByLabel("Thread message",{exact:true}).fill("first draft");
  await button(a,"Close thread").click();
  await visible(row(a,"private parent one").getByTitle("Open replies"));
  for(const [tab,author] of [[a,"a"],[b,"b"]]) {
    await row(tab,"private parent two").getByRole("button",{name:"Reply",exact:true}).click();
    await tab.getByLabel("Thread message",{exact:true}).fill("Second discussion reply "+author);
  }
  await Promise.all([a,b].map(tab=>tab.getByLabel("Thread message",{exact:true}).press("Enter")));
  for(const tab of [a,b])for(const author of ["a","b"])await visible(tab.locator(".thread-pane").getByText("Second discussion reply "+author,{exact:true}));
  await button(b,"Close thread").click();
  await a.getByLabel("Thread message",{exact:true}).fill("second draft");
  await button(a,"Close thread").click();
  await row(a,"private parent one").getByTitle("Open replies").click();
  await a.waitForFunction(()=>document.querySelector("#thread-message")?.value==="first draft");
  await button(a,"Account settings").click();
  await button(a,"Reconnect").click();
  await visible(a.locator(".thread-pane").getByRole("heading",{name:"Replies",exact:true}));
  await a.waitForFunction(()=>document.querySelector("#thread-message")?.value==="first draft");
  await row(b,"private parent one").getByTitle("Open replies").click();
  await visible(b.locator(".thread-pane").getByRole("heading",{name:"Replies",exact:true}));
  await send(b,"private reply",true);
  await visible(a.locator(".thread-pane").getByText("private reply",{exact:true}));
  await row(a,"private parent one").getByRole("button",{name:"Delete",exact:true}).click();
  await a.getByRole("dialog",{name:"Delete this message?"}).getByRole("button",{name:"Delete",exact:true}).click();
  await visible(a.locator(".parent-preview").getByText("Message deleted",{exact:true}));
  await visible(b.locator(".parent-preview").getByText("Message deleted",{exact:true}));
  await button(a,"Archive").click(); await visible(button(b,"Unarchive"));
  assert.equal(await b.getByLabel("Thread message",{exact:true}).isEnabled(),false);
  await button(a,"Unarchive").click(); await visible(button(b,"Archive"));
  await button(a,"Close thread").click();
  await row(a,"private parent two").getByTitle("Open replies").click();
  await a.waitForFunction(()=>document.querySelector("#thread-message")?.value==="second draft");
  await a.setViewportSize({width:800,height:600});
  await a.waitForFunction(()=>document.querySelector(".conversation-slot")?.hidden===true);
  await button(a,"Close thread").click();
  await a.waitForFunction(()=>document.activeElement?.title==="Open replies");
  await a.setViewportSize({width:1440,height:900});
  stage="group creation and concurrent membership";
  dialog=await picker(a,[bName],true,"Squad");
  await dialog.getByRole("button",{name:"Create group DM"}).click();
  await visible(heading(a,"Squad"));
  await button(b,"Squad").click(); await visible(heading(b,"Squad"));
  await button(a,"Add member").click(); await button(b,"Add member").click();
  const addA=a.getByRole("dialog",{name:"Add member"}),addB=b.getByRole("dialog",{name:"Add member"});
  await addA.getByLabel("Exact username").fill(cName);
  await addB.getByLabel("Exact username").fill(dName);
  const addButtons=[addA,addB].map(panel=>panel.getByRole("button",{name:"Add member",exact:true}));
  await Promise.all(addButtons.map(control=>control.waitFor()));
  // Dispatch in the same interval. A remote membership update may disable
  // the second action before its pointer animation settles.
  await Promise.all(addButtons.map(control=>control.evaluate(element=>element.click())));
  await a.waitForFunction(()=>document.querySelector(".members")?.textContent.includes("3 / 3 participants"));
  await b.waitForFunction(()=>document.querySelector(".members")?.textContent.includes("3 / 3 participants"));
  assert.equal(await a.locator(".members").textContent(),await b.locator(".members").textContent());
  for(const tab of [a,b]) {
    const open=tab.getByRole("dialog",{name:"Add member"});
    if(await open.isVisible()) await open.getByRole("button",{name:"Close",exact:true}).click();
    assert.equal(await button(tab,"Add member").isEnabled(),false);
  }
  await button(a,"Rename").click(); const rename=a.getByRole("dialog",{name:"Rename group DM"});
  await rename.getByLabel("Group name (optional)").fill("Renamed squad");
  await rename.getByRole("button",{name:"Save name"}).click();
  await visible(heading(a,"Renamed squad")); await visible(heading(b,"Renamed squad"));
  stage="group thread and leave";
  await send(a,"group parent"); await visible(row(b,"group parent"));
  await startThread(a,"group parent","Group discussion");
  await row(b,"group parent").getByTitle("Open replies").click();
  await send(b,"group reply",true);
  await visible(a.locator(".thread-pane").getByText("group reply",{exact:true}));
  await a.getByLabel("Thread message",{exact:true}).fill("discard group draft");
  await button(a,"Close thread").click();
  await button(a,"Leave").click();
  await button(a.getByRole("dialog",{name:"Leave this group DM?"}),"Leave").click(); await hidden(heading(a,"Renamed squad"));
  await hidden(row(a,"group parent")); await visible(b.locator(".thread-pane").getByRole("heading",{name:"Replies",exact:true}));
  await b.waitForFunction(()=>document.querySelector(".members")?.textContent.includes("2 / 3 participants"));
  await button(b,"Add member").click();
  const readd=b.getByRole("dialog",{name:"Add member"});
  await readd.getByLabel("Exact username").fill(ownerName);
  await readd.getByRole("button",{name:"Add member"}).click();
  await button(a,"Renamed squad").click();
  await row(a,"group parent").getByTitle("Open replies").click();
  assert.equal(await a.getByLabel("Thread message",{exact:true}).inputValue(),"");
  await button(a,"Close thread").click();
  stage="channel thread and parent archive";
  await button(a,"# general").click();
  await send(a,"channel parent");
  await startThread(a,"channel parent","Channel discussion");
  const channelRow=a.locator(".nav-row").filter({has:a.getByTitle("# general",{exact:true})});
  await channelRow.click({button:"right"});
  await a.getByRole("menuitem",{name:"Edit",exact:true}).click();
  const channelEditor=a.getByRole("dialog",{name:"Edit channel"});
  await channelEditor.getByLabel("Archived").check();
  await channelEditor.getByRole("button",{name:"Save channel"}).click();
  await a.waitForFunction(()=>document.querySelector("#thread-message")?.disabled);
  await visible(a.locator(".thread-pane").getByText("Parent conversation is archived.",{exact:true}));
  await channelRow.click({button:"right"});
  await a.getByRole("menuitem",{name:"Edit",exact:true}).click();
  await channelEditor.getByLabel("Archived").uncheck();
  await channelEditor.getByRole("button",{name:"Save channel"}).click();
  await a.waitForFunction(()=>document.querySelector("#thread-message")?.disabled===false);
  await button(a,"Close thread").click();
  stage="unnamed group";
  dialog=await picker(a,[bName],true);
  await dialog.getByRole("button",{name:"Create group DM"}).click();
  await visible(heading(a,bName));
  await visible(a.locator(".members").filter({hasText:"2 / 3 participants"}));
  console.log("PASS: self, unknown, duplicate and cap validation; same DM, concurrent private thread creation, drafts, deleted parent, archive, compact focus, concurrent membership, rename, group reply, leave/rejoin with cleared draft, channel parent archive, reconnect and unnamed group");
} catch(error) {
  console.error("FAIL:",stage,error.name,error.stack?.split("\n").filter(x=>x.includes("spec016-private-browser.mjs")).map(x=>x.match(/:[0-9]+:[0-9]+/g)));
  process.exitCode=1;
} finally { await browser.close(); }
