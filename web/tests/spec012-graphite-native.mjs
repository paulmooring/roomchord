// Mock IPC at the Tauri boundary while exercising the actual shared production UI.
import assert from "node:assert/strict";
import { webkit } from "playwright";
const origin = process.env.SQUELCH_TEST_ORIGIN ?? "http://127.0.0.1:4173";
const browser = await webkit.launch();
try {
  const page = await browser.newPage({ reducedMotion: "reduce", viewport: { width: 800, height: 600 } });
  await page.addInitScript(() => {
    const callbacks = new Map(), listeners = new Map();
    let next = 0;
    const bootstrap = { instance_url: "https://example.invalid", has_token: true, ephemeral: false };
    const message = { message_id: "message", seq: 1, author_display_name: "Ada", body: "Graphite message", edited: false, deleted: false, deleted_at: null, can_edit: true, can_delete: true, can_start_thread: false, thread: null };
    const pane = { id: "channel", kind: "channel", name: "general", label: "general", participants: [], archived: false, can_send: true, can_manage: false, read_seq: 1, unread_count: 0, has_unread: false, has_unread_threads: false, messages: [message], pending: [] };
    const view = { synchronized: true, generation: 1, state: "member", account_id: "ada", community: { id: "community", name: "Workshop", settings: {} }, feedback: "", error: "", action_busy: false, categories: [], uncategorized_channels: [pane], dms: [], group_dms: [], active_conversation: pane, active_thread: null, users: [], can_manage_channels: false, roles: [], role_scopes: [] };
    window.testCommands = [];
    window.emitView = changes => {
      Object.assign(message, changes.message ?? {});
      Object.assign(view, changes.view ?? {});
      callbacks.get(listeners.get("core:view_updated"))?.({ payload: JSON.stringify(view) });
    };
    window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
    window.__TAURI_INTERNALS__ = {
      transformCallback(fn) { const id = ++next; callbacks.set(id, fn); return id; },
      async invoke(name, args) {
        if (name === "plugin:event|listen") { listeners.set(args.event, args.handler); return ++next; }
        if (name === "plugin:event|unlisten") return;
        const cmd = args.cmd;
        if (cmd.type === "connect") { window.emitView({}); return bootstrap; }
        if (cmd.type === "bootstrap" || cmd.type === "reconnect") return bootstrap;
        if (cmd.type === "api") return { status: 200, body: [] };
        if (cmd.type === "command") { window.testCommands.push(cmd.payload); await new Promise(resolve => setTimeout(resolve, 200)); return true; }
        return true;
      }
    };
  });
  const csp = "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self' ipc: http://ipc.localhost https://* wss://*; object-src 'none'; base-uri 'none'; form-action 'self'";
  const requests = [];
  page.on("request", request => requests.push(request.url()));
  await page.route(origin + "/", async route => {
    const response = await route.fetch();
    await route.fulfill({ response, headers: { ...response.headers(), "content-security-policy": csp } });
  });
  await page.goto(origin);
  const trigger = page.getByRole("button", { name: "Delete", exact: true });
  await trigger.waitFor();
  await page.getByRole("button", { name: "Open navigation" }).click();
  await page.waitForFunction(() => document.querySelector(".sidebar-brand img")?.naturalWidth > 0);
  await page.getByRole("button", { name: "Close navigation" }).click();
  assert(requests.every(url => url.startsWith(origin + "/")));
  assert.equal(await page.locator(".app-header button svg").count(), 1);
  await page.evaluate(() => window.emitView({ view: { error: "Connection error: " + "unbroken-test-text".repeat(30) } }));
  await page.waitForFunction(() => document.querySelector(".app-header p").textContent.includes("Connection error"));
  assert.equal(await page.locator(".app-header button svg").count(), 1);
  assert(await page.locator(".app-header").evaluate(el => el.scrollWidth <= el.clientWidth + 1));
  await page.evaluate(() => window.emitView({ view: { error: "", action_busy: true } }));
  await trigger.isDisabled().then(assert);
  await page.evaluate(() => window.emitView({ view: { action_busy: false } }));
  await page.evaluate(() => document.documentElement.style.fontSize = "30px");
  await trigger.click();
  const dialog = page.getByRole("dialog", { name: "Delete this message?" });
  await dialog.waitFor();
  const dimensions = await dialog.evaluate(el => ({
    fitsWidth: el.scrollWidth <= el.clientWidth + 1,
    fitsHeight: el.getBoundingClientRect().height <= innerHeight,
    contrast: (() => {
      const luminance = rgb => rgb.match(/\d+(?:\.\d+)?/g).slice(0, 3).map(Number)
        .map(channel => channel / 255).map(v => v <= .04045 ? v / 12.92 : ((v + .055) / 1.055) ** 2.4)
        .reduce((sum, v, i) => sum + v * [.2126, .7152, .0722][i], 0);
      const style = getComputedStyle(el);
      const values = [luminance(style.color), luminance(style.backgroundColor)].sort((a,b) => a-b);
      return (values[1]+.05)/(values[0]+.05);
    })()
  }));
  assert(dimensions.fitsWidth && dimensions.fitsHeight);
  assert(dimensions.contrast >= 4.5);
  assert(await page.evaluate(() => matchMedia("(prefers-reduced-motion: reduce)").matches));
  await page.evaluate(() => document.documentElement.style.removeProperty("font-size"));
  await page.evaluate(() => window.emitView({ message: { can_delete: false } }));
  await dialog.waitFor({ state: "detached" });
  await page.evaluate(() => window.emitView({ message: { can_delete: true } }));
  await trigger.click();
  await dialog.waitFor();
  await page.evaluate(() => window.emitView({ view: { generation: 2, account_id: "other" } }));
  await dialog.waitFor({ state: "detached" });
  assert.deepEqual(await page.evaluate(() => window.testCommands), []);
  await trigger.click();
  await dialog.waitFor();
  await dialog.getByRole("button", { name: "Cancel" }).waitFor();
  await page.waitForFunction(() => document.activeElement?.textContent === "Cancel");
  const confirm = dialog.locator("button").last();
  await page.keyboard.press("Tab");
  assert.equal(await page.evaluate(() => !!document.activeElement.closest("dialog")), true);
  await confirm.click();
  await confirm.evaluate(button => button.click());
  assert.equal(await confirm.isDisabled(), true);
  await dialog.waitFor({ state: "detached" });
  assert.deepEqual(await page.evaluate(() => window.testCommands), [{ type: "delete_message", conversation_id: "channel", message_id: "message" }]);
  console.log("PASS: Tauri adapter mock permission loss, session change and exact command");
} finally { await browser.close(); }
