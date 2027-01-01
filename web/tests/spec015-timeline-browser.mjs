// Real HTTPS fixture: owner with #general seeded with 125 sequential messages
// and an empty #projects channel. Use an isolated server/database.
import assert from "node:assert/strict";
import { chromium } from "playwright";
const origin = process.env.SQUELCH_TEST_ORIGIN;
const username = process.env.SQUELCH_TEST_OWNER;
const password = process.env.SQUELCH_TEST_PASSWORD;
assert.ok(origin && username && password, "Disposable HTTPS fixture variables required");
const browser = await chromium.launch({channel:"chromium"});
let stage = "sign in";
try {
  async function login() {
    const context = await browser.newContext({permissions:["clipboard-read","clipboard-write"]});
    const page = await context.newPage({viewport:{width:1100,height:800}});
    await page.goto(origin);
    await page.locator("#username").fill(username);
    await page.locator("#password").fill(password);
    await page.getByRole("button",{name:"Connect",exact:true}).click();
    await page.getByRole("heading",{name:"# general",exact:true}).waitFor();
    return page;
  }
  const first=await login(), second=await login();
  const row=(page,seq)=>page.locator('[data-seq="'+seq+'"]');
  const button=(page,name)=>page.getByRole("button",{name,exact:true});
  const offset=(page,seq)=>row(page,seq).evaluate(el=>el.getBoundingClientRect().top-el.closest(".timeline").getBoundingClientRect().top);
  async function scrollTo(page,seq) {
    await row(page,seq).evaluate(el=>{const timeline=el.closest(".timeline");timeline.scrollTop+=el.getBoundingClientRect().top-timeline.getBoundingClientRect().top;timeline.dispatchEvent(new Event("scroll"));});
  }
  await row(first,125).waitFor();
  assert.equal(await first.locator(".message-row").count(),100);
  stage="prepend";
  await scrollTo(first,75);
  const before=await offset(first,75);
  await button(first,"Load older messages").evaluate(el=>el.click());
  await row(first,1).waitFor();
  await first.waitForFunction(()=>document.querySelectorAll(".message-row").length===125);
  await first.waitForFunction(()=>Math.abs(document.querySelector('[data-seq="75"]').getBoundingClientRect().top-document.querySelector(".timeline").getBoundingClientRect().top)<4);
  assert.ok(Math.abs(await offset(first,75)-before)<4);
  assert.equal(await first.locator(".unread-boundary").evaluate(el=>el.closest("li").dataset.seq),"1");
  stage="live send and cross-device read";
  await second.evaluate(()=>navigator.clipboard.writeText("Live timeline verification"));
  const editor=second.getByLabel("Message",{exact:true});
  await editor.focus();
  await editor.press("ControlOrMeta+V");
  await second.waitForFunction(()=>document.querySelector("#message")?.value==="Live timeline verification");
  await second.getByLabel("Message",{exact:true}).press("Enter");
  await row(first,126).waitFor();
  assert.equal(await first.getByText("Live timeline verification",{exact:true}).count(),1);
  assert.ok(Math.abs(await offset(first,75)-before)<4);
  for (const [width,height] of [[800,600],[1440,900],[1100,800]]) {
    await first.setViewportSize({width,height});
    await first.waitForFunction(w=>innerWidth===w,width);
    await first.waitForFunction(()=>{const row=document.querySelector('[data-seq="75"]');return row && Math.abs(row.getBoundingClientRect().top-document.querySelector(".timeline").getBoundingClientRect().top)<5});
  }
  await button(first,"Jump to latest").click();
  await first.waitForFunction(()=>{const t=document.querySelector(".timeline");return t.scrollHeight-t.clientHeight-t.scrollTop<4});
  await second.locator('.nav-item[title="# general"] .unread-count').waitFor({state:"detached"});
  await second.locator(".deliveries").getByText("Live timeline verification",{exact:true}).waitFor({state:"detached"});
  stage="switch and reconnect";
  await scrollTo(first,5);
  await first.getByLabel("Message",{exact:true}).fill("private draft retained");
  await button(first,"# projects").click();
  await first.getByRole("heading",{name:"# projects",exact:true}).waitFor();
  await button(first,"# general").click();
  await first.waitForFunction(()=>document.querySelector("#message")?.value==="private draft retained");
  await first.waitForFunction(()=>{const row=document.querySelector('[data-seq="5"]');return row && Math.abs(row.getBoundingClientRect().top-document.querySelector(".timeline").getBoundingClientRect().top)<4});
  await button(first,"Account settings").click();
  await button(first,"Reconnect").click();
  await first.waitForFunction(()=>{const row=document.querySelector('[data-seq="5"]');return row && document.querySelector("#message")?.value==="private draft retained" && Math.abs(row.getBoundingClientRect().top-document.querySelector(".timeline").getBoundingClientRect().top)<4});
  assert.equal(await first.locator(".message-row").count(),126);
  console.log("PASS: real 125-message history, prepend anchor, live second-device send, acknowledgement, cross-device read, switch and reconnect restoration");
} catch (error) {
  // Preserve fixture credential and invitation secrecy in diagnostics.
  console.error("FAIL:",stage,error.name,error.stack?.split("\n").filter(line=>line.includes("spec015-timeline-browser.mjs")).map(line=>line.match(/:[0-9]+:[0-9]+/g)));
  process.exitCode=1;
} finally { await browser.close(); }
