// Exercise the production UI through the native Tauri command/event boundary.
import assert from "node:assert/strict";
import { webkit } from "playwright";
const origin = process.env.SQUELCH_TEST_ORIGIN ?? "http://127.0.0.1:4173";
const browser = await webkit.launch();
try {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  const errors = [];
  page.on("pageerror", error => errors.push(error.message));
  await page.addInitScript(() => {
    const callbacks = new Map(), listeners = new Map();
    let next = 0;
    const bootstrap = { instance_url: "https://workspace.example.invalid", has_token: true, ephemeral: false };
    const conversation = (id, name, extra = {}) => ({
      id, kind: "channel", name, label: name, participants: [], archived: false,
      can_send: true, can_manage: false, read_seq: 1, unread_count: 0,
      has_unread: false, has_unread_threads: false, ...extra
    });
    const message = (id, seq = 1) => ({
      message_id: id + seq, seq, author_display_name: "Ada", body: id + " message " + seq,
      edited: false, deleted: false, deleted_at: null, can_edit: false, can_delete: false,
      can_start_thread: false, thread: null
    });
    const pane = (row, seq = 1) => ({ ...row, messages: [message(row.id, seq)], pending: [] });
    const first = conversation("first", "duplicate", { unread_count: 2, has_unread: true, has_unread_threads: true });
    const second = conversation("second", "duplicate", { archived: true, can_send: false });
    const dm = conversation("dm", null, { kind: "dm", label: "Kai", has_unread_threads: true });
    const long = conversation("long", "Long" + "x".repeat(240));
    const thread = conversation("thread", "Cold start tests", { kind: "thread" });
    const many = Array.from({ length: 240 }, (_, i) => conversation("row" + i, "Channel " + i));
    const view = {
      synchronized: true, generation: 1, state: "member", account_id: "ada",
      community: { id: "community", name: "Signal Workshop", settings: {} }, feedback: "", error: "", action_busy: false,
      categories: [
        { id: "projects", name: "Projects", position: 0, access_mode: "community", can_manage: false, channels: [first, second, long, ...many] }
      ],
      uncategorized_channels: [], dms: [dm], group_dms: [],
      active_conversation: pane(first), active_thread: null,
      users: [{ account_id: "ada", display_name: "Ada Chen" }], can_manage_channels: false, roles: [], role_scopes: []
    };
    window.testCommands = [];
    window.emitView = changes => {
      Object.assign(view, changes);
      callbacks.get(listeners.get("core:view_updated"))?.({ payload: JSON.stringify(view) });
    };
    window.pickPane = (id, seq) => window.emitView({ active_conversation: pane({first, second, dm, long}[id], seq), active_thread: null });
    window.openFixtureThread = () => window.emitView({
      active_thread: { ...pane(thread), parent_archived: false, can_archive: false, parent_message_preview: { body: "Parent", deleted_at: null, deleted: false } }
    });
    window.updateHiddenParent = () => window.emitView({ active_conversation: pane(first, 7) });
    window.onlyDMs = () => window.emitView({ community: undefined, categories: [], active_conversation: null, active_thread: null, users: [], state: "lobby" });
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
        window.testCommands.push(structuredClone(cmd));
        return true;
      }
    };
  });
  const button = (name, root = page) => root.getByRole("button", { name, exact: true });
  const nav = page.locator(".sidebar");
  const rows = nav.locator(".nav-item");
  const duplicate = nav.locator(".nav-item").filter({ hasText: "# duplicate" });
  const pane = page.locator(".conversation-slot");
  await page.goto(origin);
  await button("Account settings").click();
  await page.getByRole("dialog", { name: "Account settings" }).getByText("Ada Chen", { exact: true }).waitFor();
  assert.equal(await page.locator(".instance-origin").textContent(), "https://workspace.example.invalid");
  await button("Back to conversations").click();
  const layout = await page.evaluate(() => {
    const rect = selector => document.querySelector(selector).getBoundingClientRect().toJSON();
    return { sidebar: rect(".sidebar"), brand: rect(".sidebar-brand"), header: rect(".conversation-slot .pane-header"),
      account: rect(".app-header"), composer: rect(".composer-input"), viewport: { width: innerWidth, height: innerHeight } };
  });
  assert.equal(layout.sidebar.x, 0);
  assert.equal(layout.sidebar.y, 0);
  assert.equal(layout.sidebar.height, layout.viewport.height);
  assert.equal(layout.header.x, layout.sidebar.right);
  assert.equal(layout.brand.height, layout.header.height);
  assert.equal(layout.account.bottom, layout.viewport.height);
  assert(layout.composer.bottom < layout.viewport.height && layout.composer.width > 300);
  assert.equal(await duplicate.count(), 2);
  assert.equal(await rows.count(), 244);
  assert.equal(await duplicate.first().getAttribute("aria-current"), "page");
  assert.equal(await duplicate.first().locator(".unread-count").textContent(), "2");
  assert.equal(await duplicate.first().locator(".unread-thread-dot").count(), 1);
  assert.equal(await nav.locator(".nav-item").filter({ hasText: "Kai" }).locator(".unread-thread-dot").count(), 1);
  assert.equal(await nav.locator(".nav-item").filter({ hasText: "Kai" }).locator(".unread-count").count(), 0);
  assert.equal(await duplicate.nth(1).getByText("Archived").count(), 1);

  const group = button("Projects", nav);
  await group.focus();
  await group.press("Enter");
  assert.equal(await group.getAttribute("aria-expanded"), "false");
  assert.equal(await group.evaluate(el => el === document.activeElement), true);
  assert.equal(await duplicate.count(), 0);
  await group.press("Enter");
  await duplicate.first().waitFor();
  await group.press("Enter");
  assert.equal(await group.getAttribute("aria-expanded"), "false");
  await page.evaluate(() => window.pickPane("second"));
  await duplicate.nth(1).waitFor();
  assert.equal(await group.getAttribute("aria-expanded"), "true");
  await page.evaluate(() => window.pickPane("first"));
  await button("Hide navigation").click();
  assert.equal(await nav.count(), 0);
  await button("Show navigation").click();
  await duplicate.first().waitFor();

  await page.evaluate(() => window.emitView({ can_manage_channels: true }));
  await button("New category", nav).click();
  const editor = page.getByRole("dialog", { name: "New category" });
  await editor.waitFor();
  await page.evaluate(() => window.emitView({ can_manage_channels: false }));
  await editor.waitFor({ state: "detached" });
  await page.evaluate(() => window.emitView({ can_manage_channels: true }));
  await button("New category", nav).waitFor();
  assert.equal(await editor.count(), 0);
  await page.evaluate(() => window.emitView({ can_manage_channels: false }));

  // The bridge owns selection. Clicking a duplicate label must use the immutable ID.
  await duplicate.nth(1).click();
  await nav.locator(".nav-item").filter({ hasText: "Kai" }).click();
  await page.waitForFunction(() => window.testCommands.filter(c => c.type === "select_conversation").length >= 2);
  assert.deepEqual(await page.evaluate(() => window.testCommands.filter(c => c.type === "select_conversation").map(c => c.id)), ["second","dm"]);
  assert.equal(await duplicate.first().getAttribute("aria-current"), "page");
  await pane.getByText("first message 1", { exact: true }).waitFor();
  await page.evaluate(() => window.pickPane("second"));
  await pane.getByText("second message 1", { exact: true }).waitFor();
  assert.equal(await pane.getByRole("button", { name: "Send", exact: true }).isDisabled(), true);
  await page.evaluate(() => window.pickPane("dm"));
  await pane.getByRole("heading", { name: "Kai" }).waitFor();
  await pane.getByText("dm message 1", { exact: true }).waitFor();
  await pane.locator("textarea").fill("Safe DM destination");
  await button("Send", pane).click();
  await page.waitForFunction(() => window.testCommands.some(c => c.type === "send_to"));
  assert.deepEqual(await page.evaluate(() => window.testCommands.find(c => c.type === "send_to")), {
    type: "send_to", id: "dm", body: "Safe DM destination"
  });

  // A long scrollable navigator must keep the account controls outside its scroll area.
  assert(await nav.locator(".sidebar-navigation").evaluate(el => el.scrollHeight > el.clientHeight));
  await nav.locator(".nav-item").filter({ hasText: "Kai" }).scrollIntoViewIfNeeded();
  assert(await button("Account settings").isVisible());
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1));
  await page.setViewportSize({ width: 1100, height: 800 });
  await page.evaluate(() => window.pickPane("first"));
  await page.evaluate(() => window.openFixtureThread());
  await page.locator(".thread-pane").waitFor();
  assert(await pane.isVisible());
  await page.setViewportSize({ width: 800, height: 600 });
  await button("Open navigation").waitFor();
  assert.equal(await pane.evaluate(el => el.hidden && el.inert), true);
  assert(await page.locator(".thread-pane").isVisible());
  await page.evaluate(() => window.updateHiddenParent());
  await page.waitForTimeout(150);
  assert.equal(await page.evaluate(() => window.testCommands.some(c => c.type === "set_seen_seq" && c.id === "first" && c.seq === 7)), false);
  await button("Open navigation").click();
  const drawer = page.getByRole("dialog", { name: "Conversation navigation" });
  await drawer.waitFor();
  assert(await drawer.evaluate(el => el.matches(":modal")));
  await button("Close navigation", drawer).waitFor();
  await page.keyboard.press("Tab");
  assert(await drawer.evaluate(el => el.contains(document.activeElement)));
  await page.keyboard.press("Escape");
  await drawer.waitFor({ state: "detached" });
  assert(await button("Open navigation").evaluate(el => el === document.activeElement));
  await button("Open navigation").click();
  await drawer.waitFor();
  await page.setViewportSize({ width: 1100, height: 800 });
  await drawer.waitFor({ state: "detached" });
  await pane.waitFor();
  await page.setViewportSize({ width: 800, height: 600 });
  await button("Open navigation").click();
  await drawer.waitFor();
  // A live message in an inert pane must not advance the native read marker.
  await drawer.getByRole("button", { name: "Close navigation" }).click();
  await page.evaluate(() => window.pickPane("first"));
  await button("Open navigation").click();
  await drawer.waitFor();
  await page.evaluate(() => window.pickPane("first", 8));
  await page.waitForTimeout(150);
  assert.equal(await page.evaluate(() => window.testCommands.some(c => c.type === "set_seen_seq" && c.id === "first" && c.seq === 8)), false);
  await drawer.getByRole("button", { name: "Close navigation" }).click();
  await page.locator(".conversation-slot .timeline").evaluate(el => { el.scrollTop = el.scrollHeight; el.dispatchEvent(new Event("scroll")); });
  await page.waitForFunction(() => window.testCommands.some(c => c.type === "set_seen_seq" && c.id === "first" && c.seq === 8));
  await page.evaluate(() => window.emitView({ active_conversation: null }));
  await page.getByRole("heading", { name: "Conversation unavailable" }).waitFor();
  assert.equal(await page.getByText("first message 8", { exact: true }).count(), 0);
  await button("Open navigation").click();
  await drawer.waitFor();
  // A new session generation clears open drawers/editors and hides stale panes.
  await page.evaluate(() => window.emitView({ synchronized: false, generation: 2 }));
  await drawer.waitFor({ state: "detached" });
  assert.equal(await page.locator(".message-pane").count(), 0);
  assert.equal(await page.getByText("Connecting…", { exact: true }).count(), 1);
  await page.evaluate(() => window.emitView({ synchronized: true, active_conversation: null, active_thread: null, categories: [], uncategorized_channels: [] }));
  await button("Open navigation").click();
  await drawer.getByText("No visible channels.", { exact: true }).waitFor();
  await drawer.getByRole("button", { name: "Close navigation" }).click();
  await page.evaluate(() => window.onlyDMs());
  await page.getByRole("heading", { name: "Community lobby" }).waitFor();
  assert.match(await button("Account settings").textContent(), /^Account/);
  await button("Open navigation").click();
  await drawer.waitFor();
  await drawer.locator(".nav-item").filter({ hasText: "Kai" }).click();
  await drawer.waitFor({ state: "detached" });
  await page.evaluate(() => window.pickPane("dm"));
  await pane.getByText("dm message 1", { exact: true }).waitFor();
  await page.evaluate(() => { document.documentElement.style.fontSize = "30px"; });
  await button("Open navigation").click();
  await drawer.waitFor();
  assert(await drawer.evaluate(el => el.scrollWidth <= el.clientWidth + 1 && el.getBoundingClientRect().height <= innerHeight));
  await button("Close navigation", drawer).click();
  assert.equal(errors.length, 0, errors.join("\n"));
  console.log("PASS: workspace identity, duplicate IDs, responsive drawer/thread, focus, permissions, long lists and DMs");
} finally {
  await browser.close();
}
