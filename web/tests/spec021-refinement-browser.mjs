// Real HTTPS server, disposable owner. Exercise the existing authoritative
// create/update commands via the new inline and drag workflows in WASM.
import assert from "node:assert/strict";
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE || "playwright");
const origin=process.env.SQUELCH_TEST_ORIGIN;
assert.ok(origin && process.env.SQUELCH_TEST_OWNER && process.env.SQUELCH_TEST_PASSWORD);
const browser = await chromium.launch({channel:"chromium",args:process.env.SQUELCH_TEST_WSS==="1"?["--disable-quic","--disable-http2"]:[]});
try {
  const page=await browser.newPage({viewport:{width:1440,height:900},reducedMotion:"reduce"});
  if(process.env.SQUELCH_TEST_WSS==="1")await page.addInitScript(()=>{globalThis.WebTransport=undefined;});
  const button=(name,root=page)=>root.getByRole("button",{name,exact:true});
  const section=name=>page.locator(".category").filter({has:page.getByRole("button",{name,exact:true})});
  const channel=name=>page.getByTitle("# "+name,{exact:true});
  const orders=(category,names)=>page.waitForFunction(({category,names})=>Array.from(document.querySelectorAll(".category")).some(el=>el.querySelector(".section-toggle")?.textContent.trim()===category&&Array.from(el.querySelectorAll(".nav-item")).map(row=>row.title).join("|")===names.map(name=>"# "+name).join("|")),{category,names});
  const waitCategories=names=>page.waitForFunction(names=>Array.from(document.querySelectorAll(".category-heading .section-toggle")).map(el=>el.textContent.trim()).slice(0,names.length).join("|")===names.join("|"),names);
  await page.goto(origin);
  await page.getByLabel("Username").fill(process.env.SQUELCH_TEST_OWNER);
  await page.getByLabel("Password").fill(process.env.SQUELCH_TEST_PASSWORD);
  await button("Connect").click();
  await page.getByRole("heading",{name:"# general"}).waitFor();
  for(const name of ["Work","Restricted"]){
    await button("New category").click();
    await page.getByLabel("Category name").fill(name);
    const form=page.getByRole("form",{name:"New category"});
    await button("Create",form).click();
    await form.waitFor({state:"detached"});
    await button(name).waitFor();
  }
  await waitCategories(["Restricted","Work"]);
  await button("Work").dragTo(button("Restricted"),{targetPosition:{x:40,y:2}});
  await waitCategories(["Work","Restricted"]);
  for(const name of ["first","second"]){
    await button("New channel in Work").click();
    await page.getByLabel("Channel name").fill(name);
    const form=page.getByRole("form",{name:"New channel"});
    await button("Create",form).click();
    await form.waitFor({state:"detached"});
    await channel(name).waitFor();
  }
  await orders("Work",["second","first"]);
  await channel("first").dragTo(channel("second"),{targetPosition:{x:50,y:3}});
  await orders("Work",["first","second"]);
  await button("Restricted").click({button:"right"});
  await page.getByRole("menuitem",{name:"Edit",exact:true}).click();
  const editor=page.getByRole("dialog",{name:"Edit category"});
  await editor.getByLabel("Access mode").selectOption("scoped");
  await button("Save category",editor).click();await editor.waitFor({state:"detached"});
  await channel("first").click();
  await page.getByLabel("Message",{exact:true}).fill("**Saved history**");
  await page.getByLabel("Message",{exact:true}).press("Enter");
  await page.locator(".message-row").getByText("Saved history",{exact:true}).waitFor();
  const message=page.locator(".message-row").filter({hasText:"Saved history"});
  await message.getByRole("button",{name:"Reply",exact:true}).click();
  await page.getByLabel("Thread message",{exact:true}).fill("Reply before moving");
  await page.getByLabel("Thread message",{exact:true}).press("Enter");
  await page.locator(".thread-pane").getByText("Reply before moving",{exact:true}).waitFor();
  await button("Close thread").click();
  assert.equal(await message.getByTitle("Open replies").count(),1);
  await channel("first").dragTo(button("Restricted"));
  let confirm=page.getByRole("dialog",{name:"Move channel?"});
  await confirm.waitFor();
  await button("Cancel",confirm).click();
  await orders("Work",["first","second"]);
  await channel("first").dragTo(button("Restricted"));
  await confirm.waitFor();
  await button("Move channel",confirm).click();
  await orders("Restricted",["first"]);
  await orders("Work",["second"]);
  await page.reload();
  await waitCategories(["Work","Restricted"]);
  await channel("first").click();
  await page.locator(".message-row").getByText("Saved history",{exact:true}).waitFor();
  await message.getByTitle("Open replies").click();
  await page.locator(".thread-pane").getByText("Reply before moving",{exact:true}).waitFor();
  assert.equal(await section("Restricted").locator(".nav-item").count(),1);
  console.log("PASS: real inline category/channel creation, persistent drag ordering, cancel/confirm scoped category move, Markdown and first reply preserved across move and reload");
} finally {await browser.close();}
