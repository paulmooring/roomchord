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
  if (process.env.SQUELCH_TEST_WSS === "1") await tab.addInitScript(() => { globalThis.WebTransport = undefined; });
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
const member = (tab, name) => tab.getByRole("listitem").filter({ hasText: new RegExp("^" + name) });
const request = (tab, name) => tab.getByRole("listitem").filter({ hasText: name + "@" + name });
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

const admin = tab => tab.getByRole("dialog", { name: "Community settings" });
async function openAdmin(tab, section = "Community") {
  for (let attempt = 0; attempt < 30; attempt++) {
    if (!await admin(tab).isVisible()) await button(tab, "Community settings").click();
    const rail = admin(tab).getByRole("navigation", {name:"Settings"});
    const target = button(rail, section);
    if (await target.isVisible()) {
      if (await target.getAttribute("aria-current") !== "page") await target.click();
      return;
    }
    if (section === "Community" && await button(rail,"Incoming invitations").isVisible()) return;
    await tab.waitForTimeout(150);
  }
  throw new Error("Community settings did not converge: " + section);
}
async function closeAdmin(tab) {
  if (await admin(tab).isVisible()) await button(admin(tab), "Back to conversations").click();
}
async function openInvites(tab) { await openAdmin(tab, "Invitations"); }
async function confirmAction(tab, target, label, title) {
  const section = title === "Revoke invitation?" ? "Invitations" : title === "Leave community?" ? "Community" : "Members";
  await openAdmin(tab, section);
  await target.click();
  await button(tab.getByRole("dialog", { name: title }), label).click();
}

async function link(tab, copy = false, options = {}) {
  await openInvites(tab);
  await button(admin(tab), "Create link").click();
  const editor = tab.getByRole("dialog", {name:"Create invitation link"});
  if (options.expiry) await editor.getByLabel("Expiry in seconds (optional)").fill(options.expiry);
  if (options.never) await editor.getByLabel("Never expires").check();
  if (options.limit) await editor.getByLabel("Use limit (optional)").fill(options.limit);
  await button(editor, "Create link").click();
  const input = tab.getByLabel("New invitation link");
  await visible(input);
  const url = await input.inputValue();
  await hidden(editor);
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
  await button(tab, "Create account").click();
  await button(tab, "Register with invitation").click();
  await credentials(tab, name, password);
  await button(tab, "Register").click();
}

async function codeSignup(tab, name, password) {
  const code = signupCodes.shift();
  assert.ok(code);
  await tab.goto(origin);
  await button(tab, "Create account").click();
  await button(tab, "Register with signup code").click();
  await credentials(tab, name, password);
  await tab.getByLabel("Signup code", { exact: true }).fill(code);
  await button(tab, "Register").click();
  await visible(heading(tab, "Community lobby"));
  await hidden(chat(tab));
}

async function setApproval(tab, required) {
  await openAdmin(tab);
  const checkbox = tab.getByRole("checkbox", { name: "Approval required" });
  if (await checkbox.isChecked() !== required) {
    await checkbox.click();
    await visible(status(tab, "Action completed"));
    await tab.waitForFunction(value => document.querySelector('input[type="checkbox"]')?.checked === value, required);
  }
}

async function direct(tab, name) {
  await openInvites(tab);
  await button(admin(tab), "Direct invite").click();
  const editor=tab.getByRole("dialog",{name:"Direct invitation"});
  await editor.getByLabel("Exact local username").fill(name);
  await button(editor, "Send direct invitation").click();
  await hidden(editor);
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
  await openAdmin(owner, "Join requests");
  await button(request(owner, applicantName), "Approve").click();
  await visible(chat(applicant));
  await applicant.getByLabel("Message", { exact: true }).fill("Slice five test message");
  await button(applicant, "Send").click();
  await visible(status(owner, "Slice five test message"));
  await applicant.reload();
  await visible(status(applicant, "Slice five test message"));
  console.log("PASS: approval, cookie reload, chat and history");

  stage = "promotion and rejection";
  await confirmAction(owner, button(member(owner, applicantName), "Promote to Mod"), "Promote to Mod", "Promote member?");
  await openAdmin(applicant, "Join requests");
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
  await confirmAction(owner, button(member(owner, applicantName), "Demote Mod"), "Demote Mod", "Demote moderator?");
  await hidden(request(applicant, rejectedName));
  await hidden(heading(applicant, "Pending join requests"));
  await openInvites(applicant);
  releaseDelayedList();
  await delivered;
  await applicant.waitForFunction(() => !Array.from(document.querySelectorAll("button")).find(b => b.textContent === "Refresh invitations")?.disabled);
  await hidden(button(applicant, "Revoke"));
  await visible(chat(applicant));
  await visible(status(applicant, "Slice five test message"));
  await openAdmin(owner, "Join requests");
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
  await direct(owner, directName);
  await openAdmin(directRecipient, "Incoming invitations");
  await button(directRecipient, "Refresh incoming invitations").click();
  await button(directRecipient, "Decline").first().click();
  await visible(status(directRecipient, "Invitation declined"));
  await openAdmin(directRecipient, "Incoming invitations");
  await button(directRecipient, "Refresh incoming invitations").click();
  await button(directRecipient, "Accept").click();
  await visible(heading(directRecipient, "Waiting for approval"));
  await hidden(request(applicant, directName));
  await openAdmin(owner, "Join requests");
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
  await confirmAction(applicant, button(applicant, "Revoke"), "Revoke", "Revoke invitation?");
  const memberRevoked = await page();
  await memberRevoked.goto(memberLink);
  await visible(status(memberRevoked, "Invalid invitation"));
  const revoked = await link(owner);
  const visitor = await page();
  await visitor.goto(revoked);
  await button(visitor, "Create account").click();
  await button(visitor, "Register with invitation").click();
  // The most recently created link is the last active list row (UUIDv7 order).
  await confirmAction(owner, button(owner, "Revoke").last(), "Revoke", "Revoke invitation?");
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
  const expiring = await link(owner, false, {expiry:"1"});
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
  await openAdmin(owner, "Join requests");
  await visible(request(owner, waitingName));
  await openAdmin(owner, "Join requests");
  await button(request(owner, waitingName), "Reject").click();
  await visible(heading(waiting, "Join request rejected"));
  const immediateName = "immediate" + suffix;
  const immediate = await page();
  const capped = await link(owner, false, {never:true,limit:"1"});
  await visible(owner.getByText("0/1 uses · No expiry", { exact: true }));
  await register(immediate, capped, immediateName);
  await visible(chat(immediate));
  await visitor.goto(capped);
  await visible(status(visitor, "Invalid invitation"));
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
  await button(existing, "Account settings").click();
  await button(existing.getByRole("dialog", {name:"Account settings"}), "Sign out").click();
  await button(existing.getByRole("dialog", {name:"Sign out of this device?"}), "Sign out").click();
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
  await confirmAction(owner, button(member(owner, applicantName), "Promote to Mod"), "Promote to Mod", "Promote member?");
  await openAdmin(applicant, "Join requests");
  await visible(heading(applicant, "Pending join requests"));
  await confirmAction(owner, button(member(owner, directName), "Promote to Mod"), "Promote to Mod", "Promote member?");
  await openAdmin(directRecipient, "Join requests");
  await visible(heading(directRecipient, "Pending join requests"));
  await openAdmin(applicant, "Members");
  await openAdmin(owner, "Members");
  await hidden(button(member(applicant, directName), "Remove"));
  await hidden(button(member(applicant, ownerName), "Remove"));
  await hidden(button(member(applicant, ownerName), "Promote to Mod"));
  await hidden(button(member(applicant, ownerName), "Transfer ownership"));
  await hidden(button(owner, "Leave community"));
  await hidden(button(member(owner, ownerName), "Promote to Mod"));
  await hidden(button(member(owner, ownerName), "Remove"));
  await closeAdmin(applicant);
  await applicant.getByLabel("Message", { exact: true }).fill("Unsent private draft");
  await openInvites(applicant);
  await confirmAction(owner, button(member(owner, applicantName), "Remove"), "Remove", "Remove member?");
  await visible(heading(applicant, "Community lobby"));
  await hidden(chat(applicant));
  await hidden(status(applicant, "Slice five test message"));
  await hidden(applicant.getByLabel("Message", { exact: true }));
  await openAdmin(applicant);
  await hidden(heading(applicant, "Members"));
  await hidden(heading(applicant, "Invitations"));
  await direct(owner, applicantName);
  await openAdmin(applicant, "Incoming invitations");
  await button(applicant, "Refresh incoming invitations").click();
  await button(applicant, "Accept").click();
  await visible(chat(applicant));
  await closeAdmin(applicant);
  assert.equal(await applicant.getByLabel("Message", { exact: true }).inputValue(), "");

  stage = "scope administration";
  await closeAdmin(applicant);
  stage = "scope administration — create category";
  await openAdmin(owner, "Channels & access");
  await button(admin(owner), "New category").click();
  let editor = owner.getByRole("dialog", { name: "New category" });
  await editor.getByLabel("Name").fill("Private Studio");
  await editor.getByLabel("Access mode").selectOption("scoped");
  await button(editor, "Save category").click();
  await hidden(editor);
  stage = "scope administration — create channel";
  await openAdmin(owner, "Channels & access");
  await button(admin(owner), "New channel").click();
  editor = owner.getByRole("dialog", { name: "New channel" });
  await editor.getByLabel("Name").fill("studio-test");
  await button(editor, "Save channel").click();
  await hidden(editor);
  await visible(button(applicant, "# studio-test"));
  await button(applicant, "# studio-test").click();
  await applicant.getByLabel("Message", { exact: true }).fill("Scope-private parent");
  await button(applicant, "Send").click();
  await visible(status(applicant, "Scope-private parent"));
  stage = "scope administration — create first reply";
  await applicant.locator(".message-row").filter({ hasText: "Scope-private parent" }).getByRole("button", { name: "Reply" }).click();
  await applicant.getByLabel("Thread message", { exact: true }).fill("Private thread reply");
  await applicant.getByLabel("Thread message", { exact: true }).press("Enter");
  await visible(status(applicant, "Private thread reply"));
  await openAdmin(owner, "Channels & access");
  stage = "scope administration — move channel";
  const channelRow = () => admin(owner).getByRole("listitem").filter({ hasText: "# studio-test" });
  const categoryRow = () => admin(owner).getByRole("listitem").filter({ hasText: "Private Studio · scoped" });
  await button(channelRow(), "Edit channel").click();
  editor = owner.getByRole("dialog", { name: "Edit channel" });
  await editor.getByLabel("Category").selectOption({ label: "Private Studio" });
  await button(editor, "Save channel").click();
  await button(owner.getByRole("dialog",{name:"Move channel?"}),"Move channel").click();
  await hidden(editor);
  await hidden(button(applicant, "# studio-test"));
  await hidden(status(applicant, "Scope-private parent"));
  await hidden(status(applicant, "Private thread reply"));
  await openAdmin(owner, "Channels & access");
  stage = "scope administration — grant access";
  await button(categoryRow(), "Roles").click();
  editor = owner.getByRole("dialog", { name: "Role permissions" });
  await editor.getByLabel("Role").selectOption({ label: "User" });
  await editor.getByLabel("view channel").check();
  await button(editor, "Save role permissions").click();
  await hidden(editor);
  await visible(button(applicant, "# studio-test"));
  await button(applicant, "# studio-test").click();
  await visible(status(applicant, "Scope-private parent"));
  assert.equal(await applicant.getByLabel("Message", { exact: true }).isEnabled(), false);
  await openAdmin(owner, "Channels & access");
  await button(channelRow(), "Edit channel").click();
  editor = owner.getByRole("dialog", { name: "Edit channel" });
  await editor.getByLabel("Archived").check();
  await button(editor, "Save channel").click();
  await hidden(editor);
  await openAdmin(owner, "Channels & access");
  stage = "scope administration — delete category";
  await button(categoryRow(), "Edit category").click();
  editor = owner.getByRole("dialog", { name: "Edit category" });
  await button(editor, "Delete category").click();
  const deleteCategory = owner.getByRole("dialog", { name: "Delete category?" });
  await visible(deleteCategory.getByText("Delete Private Studio. Its channels will become uncategorized."));
  await button(deleteCategory, "Delete category").click();
  await hidden(editor);
  await openAdmin(owner, "Channels & access");
  await hidden(categoryRow());
  await button(channelRow(), "Edit channel").click();
  editor = owner.getByRole("dialog", { name: "Edit channel" });
  assert.equal(await editor.getByLabel("Category").inputValue(), "");
  assert.equal(await editor.getByLabel("Archived").isChecked(), true);
  await button(editor, "Delete channel").click();
  const deleteChannel = owner.getByRole("dialog", { name: "Delete channel?" });
  await visible(deleteChannel.getByText("Delete studio-test and its message history and threads permanently."));
  await button(deleteChannel, "Delete channel").click();
  await hidden(editor);
  await hidden(status(applicant, "Scope-private parent"));
  console.log("PASS: scope move, history and thread revocation, read-only grant, archive and both delete confirmations");

  stage = "ownership transfer and leave";
  await confirmAction(owner, button(member(owner, immediateName), "Transfer ownership"), "Transfer ownership", "Transfer ownership?");
  await openAdmin(immediate, "Community");
  await visible(immediate.getByRole("checkbox", { name: "Approval required" }));
  await openAdmin(owner);
  await hidden(owner.getByRole("checkbox", { name: "Approval required" }));
  await confirmAction(owner, button(owner, "Leave community"), "Leave community", "Leave community?");
  await visible(heading(owner, "Community lobby"));
  await button(owner, "Account settings").click();
  await button(owner.getByRole("dialog", {name:"Account settings"}), "Sign out").click();
  await button(owner.getByRole("dialog", {name:"Sign out of this device?"}), "Sign out").click();
  await visible(button(owner, "Connect"));
  await closeAdmin(immediate);
  await button(immediate, "Account settings").click();
  await button(immediate.getByRole("dialog", {name:"Account settings"}), "Sign out").click();
  await button(immediate.getByRole("dialog", {name:"Sign out of this device?"}), "Sign out").click();
  await visible(button(immediate, "Connect"));
  await hidden(chat(immediate));
  await hidden(heading(immediate, "Members"));
  console.log("PASS: hierarchy, removal/rejoin, transfer, leave and sign-out");
  stage = "transport observation";
  assert.ok(transports.size > 0);
  if (process.env.SQUELCH_TEST_WSS === "1") assert.ok(transports.has("WSS"));
  else if (process.env.SQUELCH_TEST_REQUIRE_WT === "1") assert.ok(transports.has("WebTransport") && !transports.has("WSS"));
} catch (error) {
  console.log("Failure location:", String(error.stack).match(/slice5-browser\.mjs:\d+:\d+/)?.[0] ?? "unknown");
  // Playwright errors may contain current URLs or form values. Keep them private.
  console.log("FAIL:", stage);
  process.exitCode = 1;
} finally {
  releaseDelayedList?.();
  console.log("Observed transports:", [...transports]);
  await browser.close();
}
