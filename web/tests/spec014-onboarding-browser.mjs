// Exercise browser cookie bootstrap, transient WASM fetch failure and logout recovery.
import assert from "node:assert/strict";
import { chromium } from "playwright";
const origin = process.env.SQUELCH_TEST_ORIGIN ?? "http://127.0.0.1:4173";
const browser = await chromium.launch({ channel: "chromium" });
try {
  const page = await browser.newPage();
  let wasmRequests = 0;
  let signedIn = true;
  let logoutAttempts = 0;
  let ticketRequests = 0;
  await page.addInitScript(() => { globalThis.WebTransport = undefined; });
  await page.route("**/*.wasm", route => ++wasmRequests === 1 ? route.abort() : route.continue());
  await page.route("**/api/v1/**", route => {
    const path = new URL(route.request().url()).pathname;
    if (path.endsWith("/auth/connect-ticket")) {
      ticketRequests++;
      return signedIn ? route.fulfill({ json: { ticket: "test-ticket" } }) : route.fulfill({ status: 401, json: { code: "invalid_credentials" } });
    }
    if (path.endsWith("/auth/logout")) {
      logoutAttempts++;
      if (logoutAttempts === 1) return route.abort();
      signedIn = false;
      return route.fulfill({ status: 204 });
    }
    return route.fulfill({ json: [] });
  });
  const account = "00000000-0000-7000-8000-000000000001";
  const snapshot = "00000000-0000-7000-8000-000000000002";
  await page.routeWebSocket("**/chat", ws => {
    const send = frame => ws.send(JSON.stringify(frame));
    ws.onMessage(raw => {
      if (JSON.parse(raw).type !== "hello") return;
      send({ type: "welcome", version: 2, session_id: "00000000-0000-7000-8000-000000000003",
        account_id: account, server: { name: "Test", version: "test" },
        limits: { max_frame_bytes: 262144, target_chunk_bytes: 196608, max_body_bytes: 4096, history_page_max: 100 } });
      send({ type: "snapshot_begin", snapshot_id: snapshot,
        account: { account_id: account, username: "tester", display_name: "Tester", is_instance_owner: false } });
      send({ type: "snapshot_end", snapshot_id: snapshot, chunk_count: 0 });
    });
  });
  await page.goto(origin);
  await page.getByRole("heading", { name: "Community lobby" }).waitFor();
  assert.ok(wasmRequests >= 2);
  assert.equal(ticketRequests, 1);
  await page.getByRole("button", { name: "Account settings", exact: true }).click();
  await page.getByRole("dialog",{name:"Account settings"}).getByRole("button",{name:"Sign out",exact:true}).click();
  await page.getByRole("dialog",{name:"Sign out of this device?"}).getByRole("button",{name:"Sign out",exact:true}).click();
  await page.getByText("Sign out could not be confirmed. Your browser session may still be active. Retry when connected.", { exact: true }).waitFor();
  assert.equal(await page.getByRole("heading", { name: "Community lobby" }).count(), 0);
  await page.getByRole("button", { name: "Retry sign out" }).click();
  await page.getByRole("button", { name: "Connect", exact: true }).waitFor();
  assert.equal(logoutAttempts, 2);
  await page.reload();
  await page.getByRole("button", { name: "Connect", exact: true }).waitFor();
  assert.equal(await page.getByRole("heading", { name: "Community lobby" }).count(), 0);
  console.log("PASS: browser cookie bootstrap, WASM fetch retry and failed logout recovery");
} finally {
  await browser.close();
}
