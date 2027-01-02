// Real HTTPS regression for a disposable owner with exactly 1,000 general messages.
import assert from "node:assert/strict";
import { chromium } from "playwright";

const origin = process.env.SQUELCH_TEST_ORIGIN;
const username = process.env.SQUELCH_TEST_OWNER;
const password = process.env.SQUELCH_TEST_PASSWORD;
assert.ok(origin && username && password);
const requireWt = process.env.SQUELCH_TEST_REQUIRE_WT === "1";
const browser = await chromium.launch({ channel: "chromium", args: requireWt ? [] : ["--disable-quic", "--disable-http2"] });
const transports = new Set();
const row = (page, seq) => page.locator(`[data-seq="${seq}"]`);
const button = (page, name) => page.getByRole("button", { name, exact: true });
async function login() {
  const context = await browser.newContext();
  const page = await context.newPage();
  if (!requireWt) await page.addInitScript(() => { globalThis.WebTransport = undefined; });
  const cdp = await context.newCDPSession(page);
  await cdp.send("Network.enable");
  cdp.on("Network.webTransportConnectionEstablished", () => transports.add("WebTransport"));
  cdp.on("Network.webSocketHandshakeResponseReceived", ({ response }) => {
    if (response.status === 101) transports.add("WSS");
  });
  await page.goto(origin);
  await page.getByLabel("Username").fill(username);
  await page.getByLabel("Password").fill(password);
  await button(page, "Connect").click();
  await page.getByRole("heading", { name: "# general", exact: true }).waitFor();
  return page;
}

let stage = "first device login";
try {
  const page = await login();
  await row(page, 901).waitFor();
  const reached = new Set();
  async function collect() {
    const seqs = await page.locator(".message-row").evaluateAll(rows => rows.map(item => Number(item.dataset.seq)));
    assert.ok(seqs.length <= 200);
    assert.equal(new Set(seqs).size, seqs.length);
    for (const seq of seqs) reached.add(seq);
  }
  await collect();
  stage = "nine real older pages";
  for (let first = 801; first >= 1; first -= 100) {
    const previous = first + 100;
    const offset = await row(page, previous).evaluate(element => {
      const timeline = element.closest(".timeline");
      timeline.scrollTop += element.getBoundingClientRect().top - timeline.getBoundingClientRect().top;
      timeline.dispatchEvent(new Event("scroll"));
      return element.getBoundingClientRect().top - timeline.getBoundingClientRect().top;
    });
    await button(page, "Load older messages").evaluate(element => element.click());
    await row(page, first).waitFor();
    await page.waitForFunction(({ previous, offset }) => {
      const element = document.querySelector(`[data-seq="${previous}"]`);
      return element && Math.abs(element.getBoundingClientRect().top - element.closest(".timeline").getBoundingClientRect().top - offset) < 5;
    }, { previous, offset });
    await collect();
  }
  assert.equal(reached.size, 1000);
  await page.getByText("Showing 1–200 of 1000 loaded messages", { exact: true }).waitFor();
  assert.equal(await button(page, "Load older messages").count(), 0);
  stage = "cached window and jump";
  await button(page, "Show newer loaded messages").click();
  await row(page, 201).waitFor();
  await button(page, "Jump to latest").click();
  await row(page, 1000).waitFor();
  stage = "live append from second authenticated device";
  const companion = await login();
  const editor = companion.getByLabel("Message", { exact: true });
  await editor.fill("Long history live append verification");
  await editor.press("Enter");
  await page.getByText("Long history live append verification", { exact: true }).waitFor();
  await row(page, 1001).waitFor();
  assert.equal(await page.locator(".message-row").count(), 200);
  assert.equal(await row(page, 801).count(), 0);
  assert.ok(transports.has(requireWt ? "WebTransport" : "WSS"));
  if (requireWt) assert.ok(!transports.has("WSS"));
  console.log("PASS: 1,000 real messages reached through nine anchored older pages, bounded rows, cached navigation, jump to latest and second-device live append", [...transports]);
} catch (error) {
  console.log("FAIL:", stage, error.name, String(error.stack).match(/spec020-long-history-browser\.mjs:\d+:\d+/)?.[0] ?? "unknown");
  process.exitCode = 1;
} finally {
  await browser.close();
}
