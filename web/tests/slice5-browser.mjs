// Real-browser UI journey. Run against a freshly bootstrapped disposable server.
// Playwright is supplied by the test environment; no production dependency.
import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";

const { chromium } = await import(process.env.PLAYWRIGHT_MODULE || "playwright");
const origin = process.env.SQUELCH_TEST_ORIGIN;
const ownerName = process.env.SQUELCH_TEST_OWNER;
const ownerPassword = process.env.SQUELCH_TEST_PASSWORD;
const signupCodes = (process.env.SQUELCH_TEST_SIGNUP_CODES || "").split(",");
const args = process.env.SQUELCH_TEST_WSS === "1" ? ["--disable-quic", "--disable-http2"] : [];
// Opt-in diagnostics for a browser whose HTTP/2 WebSocket CONNECT gets 405.
if (process.env.SQUELCH_TEST_HTTP1 === "1") args.push("--disable-http2");
const browser = await chromium.launch({ channel: "chromium", args });
console.log("Chromium", browser.version());
const transports = new Set();
let stage = "initialization";
let releaseDelayedList;

async function page() {
  const context = await browser.newContext({ permissions: ["clipboard-read", "clipboard-write"] });
  const tab = await context.newPage();
  const cdp = await context.newCDPSession(tab);
  await cdp.send("Network.enable");
  cdp.on("Network.webTransportConnectionEstablished", () => transports.add("WebTransport"));
  cdp.on("Network.webSocketHandshakeResponseReceived", ({ response }) => {
    if (response.status === 101) transports.add("WSS");
  });
  tab.on("dialog", dialog => dialog.accept());
  return tab;
}

const button = (tab, name) => tab.getByRole("button", { name, exact: true });
const heading = (tab, name) => tab.getByRole("heading", { name, exact: true });
const visible = locator => locator.waitFor({ timeout: 15000 });
const hidden = locator => locator.waitFor({ state: "hidden", timeout: 15000 });
const status = (tab, text) => tab.getByText(text, { exact: true });
const chat = tab => heading(tab, "# general");
const member = (tab, name) => tab.getByRole("listitem").filter({ hasText: new RegExp("^" + name + " —") });
const request = (tab, name) => tab.getByRole("listitem").filter({ hasText: name + " (" + name + ")" });
const freshPassword = () => randomBytes(24).toString("hex");
const suffix = randomBytes(3).toString("hex");

async function credentials(tab, name, password) {
  await tab.locator("#username").fill(name);
  await tab.locator("#password").fill(password);
}

async function login(tab, name, password) {
  await credentials(tab, name, password);
  await button(tab, "Connect").click();
  await visible(status(tab, "Connected"));
}

async function openInvites(tab) {
  if (!(await button(tab, "Create link").isVisible())) {
    await button(tab, "Manage invitations").click();
  }
}

async function link(tab, copy = false) {
  await openInvites(tab);
  await button(tab, "Create link").click();
  const input = tab.getByLabel("New invitation link");
  await visible(input);
  const url = await input.inputValue();
  await tab.waitForFunction(() => !Array.from(document.querySelectorAll("button")).find(b => b.textContent === "Create link")?.disabled);
  if (copy) {
    await button(tab, "Copy link").click();
    const copied = await tab.evaluate(() => navigator.clipboard.readText());
    assert.ok(copied === url);
  }
  await button(tab, "Dismiss link").click();
  await hidden(input);
  return url;
}

async function register(tab, url, name, password = freshPassword()) {
  await tab.goto(url);
  await button(tab, "Register with invitation").click();
  await credentials(tab, name, password);
  await button(tab, "Register").click();
}

async function codeSignup(tab, name, password) {
  const code = signupCodes.shift();
  assert.ok(code);
  await tab.goto(origin);
  await button(tab, "Register with signup code").click();
  await credentials(tab, name, password);
  await tab.getByLabel("Signup code").fill(code);
  await button(tab, "Register").click();
  await visible(heading(tab, "Community lobby"));
  await hidden(chat(tab));
}

async function setApproval(tab, required) {
  const checkbox = tab.getByRole("checkbox", { name: "Approval required" });
  if (await checkbox.isChecked() !== required) {
    await checkbox.click();
    await visible(status(tab, "Action completed"));
    await tab.waitForFunction(value => document.querySelector('input[type="checkbox"]')?.checked === value, required);
  }
}

async function direct(tab, name) {
  await openInvites(tab);
  await tab.getByLabel("Exact local username").fill(name);
  await button(tab, "Send direct invitation").click();
  await button(tab, "Send direct invitation").waitFor();
  await tab.waitForFunction(() => !Array.from(document.querySelectorAll("button")).find(b => b.textContent === "Send direct invitation")?.disabled);
}

try {
  stage = "owner login";
  const owner = await page();
  await owner.goto(origin);
  await login(owner, ownerName, ownerPassword);
  await visible(chat(owner));
  await setApproval(owner, true);

  stage = "approval and cookie reload";
  const applicantName = "app" + suffix;
  const applicant = await page();
  await register(applicant, await link(owner, true), applicantName);
  await visible(heading(applicant, "Waiting for approval"));
  assert.equal(new URL(applicant.url()).pathname, "/");
  await hidden(chat(applicant));
  await applicant.reload();
  await visible(heading(applicant, "Waiting for approval"));
  await button(request(owner, applicantName), "Approve").click();
  await visible(chat(applicant));
  await applicant.getByLabel("Message", { exact: true }).fill("Slice five test message");
  await button(applicant, "Send").click();
  await visible(status(owner, "Slice five test message"));
  await applicant.reload();
  await visible(status(applicant, "Slice five test message"));
  console.log("PASS: approval, cookie reload, chat and history");

  stage = "promotion and rejection";
  await button(member(owner, applicantName), "Promote to Mod").click();
  await visible(heading(applicant, "Pending join requests"));
  const rejectedName = "rejected" + suffix;
  const rejected = await page();
  await register(rejected, await link(owner), rejectedName);
  await visible(heading(rejected, "Waiting for approval"));
  await visible(request(applicant, rejectedName));
  // Demotion must remove reviewer data even though the chat stays visible.
  await openInvites(applicant);
  await applicant.waitForFunction(() => !Array.from(document.querySelectorAll("button")).find(b => b.textContent === "Refresh invitations")?.disabled);
  // Hold the genuine server-filtered reviewer response until the client has
  // accepted its demotion snapshot. A stale HTTP completion must not repopulate
  // the newly opened ordinary-member panel.
  let listFetched;
  let listDelivered;
  const delivered = new Promise(resolve => { listDelivered = resolve; });
  const fetched = new Promise(resolve => { listFetched = resolve; });
  const release = new Promise(resolve => { releaseDelayedList = resolve; });
  await applicant.route("**/api/v1/communities/*/invites", async route => {
    try {
      const response = await route.fetch();
      listFetched(response.ok());
      await release;
      await route.fulfill({ response });
    } catch {
      // Playwright network errors can contain credential-bearing headers.
      listFetched(false);
      await route.abort().catch(() => {});
    } finally { listDelivered(); }
  }, { times: 1 });
  await button(applicant, "Refresh invitations").click();
  let timeout;
  try {
    assert.ok(await Promise.race([fetched, new Promise(resolve => { timeout = setTimeout(() => resolve(false), 15000); })]));
  } finally { clearTimeout(timeout); }
  await button(member(owner, applicantName), "Demote Mod").click();
  await hidden(request(applicant, rejectedName));
  await hidden(heading(applicant, "Pending join requests"));
  await openInvites(applicant);
  releaseDelayedList();
  await delivered;
  await applicant.waitForFunction(() => !Array.from(document.querySelectorAll("button")).find(b => b.textContent === "Refresh invitations")?.disabled);
  await hidden(button(applicant, "Revoke"));
  await visible(chat(applicant));
  await visible(status(applicant, "Slice five test message"));
  await button(request(owner, rejectedName), "Reject").click();
  await visible(heading(rejected, "Join request rejected"));
  await rejected.reload();
  await visible(heading(rejected, "Join request rejected"));
  await hidden(chat(rejected));
  await hidden(heading(rejected, "Pending join requests"));
  await visible(status(rejected, "Connected"));
  console.log("PASS: live promotion, demotion, rejection and reload");

  stage = "signup code and direct invites";
  const directName = "direct" + suffix;
  const directRecipient = await page();
  await codeSignup(directRecipient, directName, freshPassword());
  await direct(owner, directName);
  await button(directRecipient, "Refresh incoming invitations").click();
  await button(directRecipient, "Decline").click();
  await visible(status(directRecipient, "Invitation declined"));
  await direct(owner, directName);
  await button(directRecipient, "Refresh incoming invitations").click();
  await button(directRecipient, "Accept").click();
  await visible(heading(directRecipient, "Waiting for approval"));
  await hidden(request(applicant, directName));
  await button(request(owner, directName), "Approve").click();
  await visible(chat(directRecipient));
  console.log("PASS: signup-code lobby, direct decline and accept");

  stage = "active invitation filtering and invalid redemption";
  await openInvites(applicant);
  await button(applicant, "Refresh invitations").click();
  // The ordinary member has made no invites, despite the owner's active links.
  await applicant.waitForFunction(() => !Array.from(document.querySelectorAll("button")).find(b => b.textContent === "Refresh invitations")?.disabled);
  await hidden(button(applicant, "Revoke"));
  const memberLink = await link(applicant);
  assert.equal(await button(applicant, "Revoke").count(), 1);
  await openInvites(owner);
  await button(owner, "Refresh invitations").click();
  await owner.waitForFunction(() => !Array.from(document.querySelectorAll("button")).find(b => b.textContent === "Refresh invitations")?.disabled);
  assert.ok(await button(owner, "Revoke").count() > 1);
  await button(applicant, "Revoke").click();
  const memberRevoked = await page();
  await memberRevoked.goto(memberLink);
  await visible(status(memberRevoked, "Invalid invitation"));
  const revoked = await link(owner);
  const visitor = await page();
  await visitor.goto(revoked);
  await button(visitor, "Register with invitation").click();
  // The most recently created link is the last active list row (UUIDv7 order).
  await owner.getByRole("button", { name: "Revoke", exact: true }).last().click();
  await credentials(visitor, "revoked" + suffix, freshPassword());
  await button(visitor, "Register").click();
  await visible(status(visitor, "Invalid invitation"));
  await hidden(chat(visitor));
  await visitor.reload();
  await visible(status(visitor, "Invalid invitation"));
  await button(visitor, "Dismiss invitation").click();
  assert.equal(new URL(visitor.url()).pathname, "/");
  await visitor.goto(origin + "/invite/" + randomBytes(16).toString("base64url"));
  await visible(status(visitor, "Invalid invitation"));
  await visitor.goto(origin + "/invite/invalid/extra");
  await visible(status(visitor, "Invalid invitation"));
  await openInvites(owner);
  await owner.getByLabel("Expiry in seconds (optional)").fill("1");
  const expiring = await link(owner);
  await owner.getByLabel("Expiry in seconds (optional)").fill("");
  // Let the server-side one-second expiration elapse before opening the link.
  await new Promise(resolve => setTimeout(resolve, 1250));
  await visitor.goto(expiring);
  await visible(status(visitor, "Invalid invitation"));
  console.log("PASS: invite filtering, expiry, revocation between preview and redemption");

  stage = "immediate membership";
  const waitingName = "waiting" + suffix;
  const waiting = await page();
  await register(waiting, await link(owner), waitingName);
  await visible(heading(waiting, "Waiting for approval"));
  await setApproval(owner, false);
  await visible(heading(waiting, "Waiting for approval"));
  await visible(request(owner, waitingName));
  await button(request(owner, waitingName), "Reject").click();
  await visible(heading(waiting, "Join request rejected"));
  const immediateName = "immediate" + suffix;
  const immediate = await page();
  await register(immediate, await link(owner), immediateName);
  await visible(chat(immediate));
  await rejected.goto(await link(owner));
  await visible(button(rejected, "Accept invitation"));
  await hidden(chat(rejected));
  await button(rejected, "Accept invitation").click();
  await visible(chat(rejected));
  console.log("PASS: rejected account accepted a fresh invitation");

  const existingName = "existing" + suffix;
  const existingPassword = freshPassword();
  const existing = await page();
  await codeSignup(existing, existingName, existingPassword);
  await button(existing, "Sign out").click();
  await visible(button(existing, "Connect"));
  await existing.goto(await link(owner));
  await login(existing, existingName, existingPassword);
  await hidden(chat(existing));
  await button(existing, "Accept invitation").click();
  await visible(chat(existing));
  assert.equal(new URL(existing.url()).pathname, "/");

  const cold = await page();
  await codeSignup(cold, "cold" + suffix, freshPassword());
  await cold.goto(await link(owner));
  await visible(button(cold, "Accept invitation"));
  await hidden(chat(cold));
  await button(cold, "Accept invitation").click();
  await visible(chat(cold));
  console.log("PASS: immediate registration, login-resumed link and cookie deep link");

  stage = "hierarchy and scope removal";
  await button(member(owner, applicantName), "Promote to Mod").click();
  await visible(heading(applicant, "Pending join requests"));
  await button(member(owner, directName), "Promote to Mod").click();
  await visible(heading(directRecipient, "Pending join requests"));
  await hidden(button(member(applicant, directName), "Remove"));
  await hidden(button(member(applicant, ownerName), "Remove"));
  await hidden(button(member(applicant, ownerName), "Promote to Mod"));
  await hidden(button(member(applicant, ownerName), "Transfer ownership"));
  await hidden(button(owner, "Leave community"));
  await hidden(button(member(owner, ownerName), "Promote to Mod"));
  await hidden(button(member(owner, ownerName), "Remove"));
  await applicant.getByLabel("Message", { exact: true }).fill("Unsent private draft");
  await openInvites(applicant);
  await button(member(owner, applicantName), "Remove").click();
  await visible(heading(applicant, "Community lobby"));
  await hidden(chat(applicant));
  await hidden(status(applicant, "Slice five test message"));
  await hidden(applicant.getByLabel("Message", { exact: true }));
  await hidden(heading(applicant, "Members"));
  await hidden(button(applicant, "Manage invitations"));
  await direct(owner, applicantName);
  await button(applicant, "Refresh incoming invitations").click();
  await button(applicant, "Accept").click();
  await visible(chat(applicant));
  assert.equal(await applicant.getByLabel("Message", { exact: true }).inputValue(), "");

  stage = "ownership transfer and leave";
  await button(member(owner, immediateName), "Transfer ownership").click();
  await visible(immediate.getByRole("checkbox", { name: "Approval required" }));
  await hidden(owner.getByRole("checkbox", { name: "Approval required" }));
  await button(owner, "Leave community").click();
  await visible(heading(owner, "Community lobby"));
  await button(owner, "Sign out").click();
  await visible(button(owner, "Connect"));
  await button(immediate, "Sign out").click();
  await visible(button(immediate, "Connect"));
  await hidden(chat(immediate));
  await hidden(heading(immediate, "Members"));
  console.log("PASS: hierarchy, removal/rejoin, transfer, leave and sign-out");
  stage = "transport observation";
  assert.ok(transports.size > 0);
  if (process.env.SQUELCH_TEST_WSS === "1") assert.ok(transports.has("WSS"));
  else if (process.env.SQUELCH_TEST_REQUIRE_WT === "1") assert.ok(transports.has("WebTransport") && !transports.has("WSS"));
} catch {
  // Playwright errors may contain current URLs or form values. Keep them private.
  console.log("FAIL:", stage);
  process.exitCode = 1;
} finally {
  releaseDelayedList?.();
  console.log("Observed transports:", [...transports]);
  await browser.close();
}
