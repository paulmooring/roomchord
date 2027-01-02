// Production Solid/WASM client over an actual server session.
import assert from "node:assert/strict";
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE || "playwright");
const origin = process.env.SQUELCH_TEST_ORIGIN;
assert.ok(origin && process.env.SQUELCH_TEST_OWNER && process.env.SQUELCH_TEST_PASSWORD);
const browser = await chromium.launch({channel:"chromium",args:["--disable-quic","--disable-http2"]});
try {
  const page=await browser.newPage({viewport:{width:1440,height:900},reducedMotion:"reduce",ignoreHTTPSErrors:true});
  await page.addInitScript(()=>{globalThis.WebTransport=undefined;});
  const previewFrames=[];page.on("websocket",socket=>{socket.on("framesent",frame=>{try{const data=JSON.parse(frame.payload.toString());if(data.type==="link_preview")previewFrames.push({type:"request",message_id:data.message_id});}catch{}});socket.on("framereceived",frame=>{try{const data=JSON.parse(frame.payload.toString());if(data.type==="link_preview")previewFrames.push({type:"response",message_id:data.message_id,hasPreview:!!data.preview});}catch{}});});
  const errors=[];page.on("pageerror",error=>errors.push(error.message));
  const button=(name,root=page)=>root.getByRole("button",{name,exact:true});
  await page.goto(origin);
  await page.getByLabel("Username").fill(process.env.SQUELCH_TEST_OWNER);
  await page.getByLabel("Password").fill(process.env.SQUELCH_TEST_PASSWORD);
  await button("Connect").click();
  await page.getByRole("heading",{name:"# general"}).waitFor();
  const token=`trial${Date.now()}`;const sample=`spec022 browser search example ${token}`;
  const composer=page.getByLabel("Message",{exact:true});
  await composer.fill(sample);await composer.press("Enter");
  const row=page.locator(".message-row").filter({hasText:sample});await row.waitFor();
  await row.hover();await button("Add reaction",row).click();
  await row.getByLabel("Search reactions").fill("thumbs up");
  await row.locator(".emoji-grid button").first().click();
  await row.locator(".message-reactions button[aria-pressed=true]").waitFor();
  assert.match(await row.locator(".message-reactions").innerText(),/1/);
  await row.click({button:"right"});await page.getByRole("menuitem",{name:"Pin message"}).click();
  await row.getByText("Pinned message",{exact:true}).waitFor();
  await button("Pins").click();
  const pins=page.getByRole("region",{name:"Pinned messages"});
  await pins.getByText(sample,{exact:true}).click();
  await button("Return to latest messages").waitFor();await button("Return to latest messages").click();
  await button("Search").click();
  const search=page.getByRole("region",{name:"Search messages"});
  assert.equal(await search.getByLabel("Include private messages").isChecked(),false);
  await search.getByRole("textbox",{name:"Search messages"}).fill(`from:@${process.env.SQUELCH_TEST_OWNER} channel:#general ${token}`);
  await button("Search",search).click();await search.locator(".search-result").first().waitFor();
  await search.locator(".search-result").first().click();await button("Return to latest messages").waitFor();await button("Return to latest messages").click();
  await composer.fill("@"+process.env.SQUELCH_TEST_OWNER.slice(0,4));
  await page.locator(".mention-suggestions").getByText("@"+process.env.SQUELCH_TEST_OWNER,{exact:true}).click();
  assert.equal(await composer.inputValue(),"@"+process.env.SQUELCH_TEST_OWNER+" ");
  await composer.fill("");
  await page.getByTitle("# general",{exact:true}).click({button:"right"});await page.getByRole("menuitem",{name:"Edit",exact:true}).click();
  const editor=page.getByRole("dialog",{name:"Edit channel"});
  await editor.getByLabel("Description").fill("Rich messaging browser validation");await button("Save channel",editor).click();
  await page.getByText("Rich messaging browser validation",{exact:true}).waitFor();
  await row.click({button:"right"});await page.getByRole("menuitem",{name:"Unpin message"}).click();
  await row.getByText("Pinned message",{exact:true}).waitFor({state:"detached"});
  if(process.env.SQUELCH_TEST_PUBLIC_PREVIEW==="1") {
    const link=`https://example.com/?squelch-preview=${token}`;await composer.fill(link);await composer.press("Enter");
    const preview=page.locator(".message-row").filter({hasText:link});
    try {await preview.locator(".link-preview").waitFor({timeout:20000});} catch(error) {console.log("Preview frames",previewFrames);throw error;}
    await preview.getByRole("button",{name:"Dismiss link preview"}).click();
    await preview.locator(".link-preview").waitFor({state:"detached"});
    console.log("PASS: public link metadata and per-message dismissal");
  }
  await page.reload();await row.waitFor();
  await row.locator(".message-reactions button[aria-pressed=true]").waitFor();
  assert.deepEqual(errors,[]);
  console.log("PASS: rich messaging browser search/context navigation, reaction persistence, pin/unpin, mention suggestions and descriptions");
} finally {await browser.close();}
