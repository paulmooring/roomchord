// Production UI driven through the Tauri command/event boundary.
import assert from "node:assert/strict";
import { webkit } from "playwright";
const browser = await webkit.launch();
const origin = process.env.SQUELCH_TEST_ORIGIN ?? "http://127.0.0.1:4173";
const instance = "https://signal.example.invalid";
try {
  const page = await browser.newPage();
  const errors = [];
  page.on("pageerror", error => errors.push(error.message));
  await page.addInitScript(() => {
    const callbacks = new Map(), listeners = new Map();
    let next = 0;
    let state = { instance_url: null, has_token: false, ephemeral: true, allow_insecure_loopback: false };
    const commands = [];
    window.testCommands = commands;
    window.testHealthError = "";
    window.testAuthError = "";
    const view = {
      synchronized: true, generation: 1, state: "lobby", account_id: "tester", feedback: "", error: "",
      action_busy: false, categories: [], uncategorized_channels: [], dms: [], group_dms: [],
      active_conversation: null, active_thread: null, users: [], can_manage_channels: false, roles: [], role_scopes: [],
      ephemeral: true
    };
    window.emitView = changes => {
      Object.assign(view, changes);
      callbacks.get(listeners.get("core:view_updated"))?.({ payload: JSON.stringify(view) });
    };
    window.loseSession = () => {
      state.has_token = false;
      callbacks.get(listeners.get("core:session_lost"))?.({});
    };
    window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
    window.__TAURI_INTERNALS__ = {
      transformCallback(fn) { const id = ++next; callbacks.set(id, fn); return id; },
      async invoke(name, args) {
        if (name === "plugin:event|listen") { listeners.set(args.event, args.handler); return ++next; }
        if (name === "plugin:event|unlisten") return;
        const cmd = args.cmd;
        commands.push({ type: cmd.type, expected_origin: cmd.expected_origin, instance_url: cmd.instance_url, has_invite: !!cmd.invite_token, has_signup: !!cmd.signup_code });
        switch (cmd.type) {
          case "bootstrap": return { ...state };
          case "set_instance":
            if (window.testHealthError) throw window.testHealthError;
            state.instance_url = cmd.instance_url; return { ...state };
          case "clear_instance":
            state = { ...state, instance_url: null, has_token: false }; return { ...state };
          case "login":
          case "register":
            if (window.testAuthError) return { ok: false, code: window.testAuthError, status: 401 };
            await new Promise(resolve => setTimeout(resolve, 100));
            state.has_token = true; return { ok: true, has_token: true, ephemeral: true };
          case "connect": window.emitView({}); return { ...state };
          case "accept_invitation":
            await new Promise(resolve => setTimeout(resolve, window.testAcceptDelay || 0));
            window.emitView({ state: "pending" }); return { status: 200, body: { status: "pending" } };
          case "logout": state.has_token = false; return { local_cleared: true, server_revoked: false };
          case "api": return { status: 200, body: [] };
          default: return true;
        }
      }
    };
  });
  const button = (name) => page.getByRole("button", { name, exact: true });
  const text = (value) => page.getByText(value, { exact: true });
  await page.goto(origin);
  for (const [width, height] of [[1440,900],[1100,800],[800,600],[390,700]]) {
    await page.setViewportSize({ width, height });
    await page.getByLabel("Instance address or invitation link").waitFor();
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth));
  }
  await page.setViewportSize({ width: 1100, height: 800 });
  await page.getByLabel("Instance address or invitation link").fill("http://example.invalid");
  await button("Connect").click();
  await text("An HTTPS instance address is required.").waitFor();
  await page.getByLabel("Instance address or invitation link").fill(instance + "/bad/../invite/abc");
  await button("Connect").click();
  await text("Invalid invitation").waitFor();
  await page.getByLabel("Instance address or invitation link").fill("https://user@example.invalid/invite/test");
  await button("Connect").click();
  await text("Enter a valid instance address or invitation link.").waitFor();
  await page.getByLabel("Instance address or invitation link").fill(instance + "/invite/example-token");
  await button("Connect").click();
  await button("Confirm instance").waitFor();
  assert.equal(await page.evaluate(() => testCommands.filter(c => c.type === "set_instance").length), 0);
  assert.equal(await page.locator("body").innerText().then(t => t.includes("example-token")), false);
  await page.evaluate(() => window.testHealthError = "tls_failure");
  await button("Confirm instance").click();
  await text("Could not verify the instance certificate. Check the address and trusted certificates.").waitFor();
  await page.evaluate(() => window.testHealthError = "unreachable");
  await button("Confirm instance").click();
  await text("Could not reach the instance. Check your connection and try again.").waitFor();
  await page.evaluate(() => window.testHealthError = "");
  await button("Confirm instance").click();
  await text("Invitation added for this instance.").waitFor();
  await text(instance).waitFor();
  await button("Sign in").click();
  await page.getByLabel("Username").fill("tester");
  await page.getByLabel("Password").fill("test-only");
  await page.evaluate(() => window.testAuthError = "invalid_credentials");
  await button("Sign in (memory only)").click();
  await text("Invalid username or password.").waitFor();
  assert.equal(await page.getByLabel("Password").inputValue(), "");
  await page.evaluate(() => window.testAuthError = "");
  await page.getByLabel("Password").fill("test-only");
  await page.locator("form").evaluate(form => { form.requestSubmit(); form.requestSubmit(); });
  await button("Accept invitation").waitFor();
  assert.equal(await page.evaluate(() => testCommands.filter(c => c.type === "login").length), 2);
  assert.ok(await page.evaluate(() => testCommands.filter(c => c.type === "login").every(c => c.expected_origin === "https://signal.example.invalid")));
  await button("Accept invitation").click();
  await text("Invitation accepted; join request submitted.").waitFor();
  await page.getByRole("heading", { name: "Waiting for approval" }).waitFor();
  assert.equal(await page.evaluate(() => testCommands.filter(c => c.type === "accept_invitation").length), 1);
  await button("Account settings").click();
  await button("Reconnect").click();
  assert.equal(await page.evaluate(() => testCommands.filter(c => c.type === "accept_invitation").length), 1);
  await page.evaluate(() => window.loseSession());
  await text("Sign in to continue").waitFor();
  await button("Create account").click();
  await button("Register with invitation").click();
  await page.getByLabel("Username").fill("tester");
  await page.getByLabel("Password").fill("test-only");
  await page.getByLabel("Invitation URL or token").fill("https://another.example/invite/token");
  await button("Register (memory only)").click();
  await text("This invitation or request belongs to another instance. Check the address.").waitFor();
  assert.equal(await page.evaluate(() => testCommands.filter(c => c.type === "register").length), 0);
  await button("Register with signup code").click();
  await page.getByLabel("Username").fill("tester");
  await page.getByLabel("Password").fill("test-only");
  await page.getByLabel("Signup code", { exact: true }).fill("test-code");
  await button("Register (memory only)").click();
  await button("Account settings").waitFor();
  assert.ok(await page.evaluate(() => testCommands.find(c => c.type === "register").has_signup));
  await page.evaluate(() => window.testAcceptDelay = 400);
  await button("Community settings").click();
  await page.getByRole("dialog",{name:"Community settings"}).getByRole("button",{name:"Incoming invitations",exact:true}).click();
  await page.getByLabel("Invitation URL or token").fill("manual-test-token");
  await button("Accept invitation").click();
  await button("Back to conversations").click();
  await button("Account settings").click();
  await page.getByRole("dialog",{name:"Account settings"}).getByRole("button",{name:"Sign out",exact:true}).click();
  await page.getByRole("dialog",{name:"Sign out of this device?"}).getByRole("button",{name:"Sign out",exact:true}).click();
  await text("Signed out locally. Server session revocation could not be confirmed.").waitFor();
  assert.equal(await text("Invitation accepted; join request submitted.").count(), 0);
  await button("Change instance").click();
  await page.getByLabel("Instance address or invitation link").waitFor();
  assert.deepEqual(errors, []);
  console.log("PASS: native local parsing, explicit confirmation, TLS/reachability, memory-only login, duplicate submission, bound acceptance, recovery, signup and offline logout");
} finally {
  await browser.close();
}
