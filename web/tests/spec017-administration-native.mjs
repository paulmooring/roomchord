// Exercise the production administration UI through mocked Tauri IPC.
import assert from "node:assert/strict";
import { webkit } from "playwright";
const browser = await webkit.launch();
try {
  const page = await browser.newPage({ viewport: { width: 800, height: 600 } });
  const errors = [];
  page.on("pageerror", error => errors.push(error.message));
  await page.addInitScript(() => {
    const callbacks = new Map(), listeners = new Map();
    let next = 0;
    const permissions = ["view_channel", "send_messages", "manage_channels", "moderate_messages"];
    const channel = { id: "general", kind: "channel", name: "general", label: "general", category_id: "category", position: 0, access_mode: "community", participants: [], archived: false, can_send: true, can_manage: true, scope_permissions: permissions, read_seq: 0, unread_count: 0, has_unread: false, has_unread_threads: false };
    const state = {
      synchronized: true, generation: 1, state: "member", account_id: "ada", username: "ada",
      community: { id: "home", name: "Signal Workshop", settings: { approval_required: true } },
      owner: true, settings: true, invite: true, review: true, leave: false,
      roster: [{ account_id: "ada", name: "Ada", owner: true }, { account_id: "bob", name: "Bob", toggle_mod: true, remove: true, transfer: true }],
      queue: [{ id: "request", username: "carol", display_name: "Carol" }],
      feedback: "", error: "", action_busy: false, can_manage_channels: true,
      categories: [{ id: "category", name: "Studio", position: 0, access_mode: "community", can_manage: true, scope_permissions: permissions, channels: [channel] }],
      uncategorized_channels: [], dms: [], group_dms: [], active_conversation: { ...channel, messages: [], pending: [] }, active_thread: null,
      users: [{ account_id: "ada", display_name: "Ada" }],
      roles: [{ id: "user", name: "User", system_kind: "user", community_id: "home", permissions: ["view_channel", "send_messages"] }, { id: "owner", name: "Owner", system_kind: "owner", community_id: "home", permissions }],
      role_scopes: [{ role_id: "user", scope_type: "category", scope_id: "category", permissions: ["manage_channels"] }]
    };
    const emit = () => callbacks.get(listeners.get("core:view_updated"))?.({ payload: JSON.stringify(state) });
    window.commands = [];
    window.demote = () => {
      Object.assign(state, { generation: state.generation + 1, owner: false, settings: false, invite: false, review: false, can_manage_channels: false, leave: true, queue: [], categories: [], active_conversation: null, roster: [{ account_id: "ada", name: "Ada" }] });
      emit();
    };
    Object.defineProperty(navigator, "clipboard", { value: { writeText: async () => { throw Error("denied"); } } });
    let invitations = [];
    window.denyInviteList = false;
    window.restrictScope = () => {
      channel.scope_permissions = ["view_channel", "manage_channels"];
      emit();
    };
    window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
    window.__TAURI_INTERNALS__ = {
      transformCallback(fn) { const id = ++next; callbacks.set(id, fn); return id; },
      async invoke(name, args) {
        if (name === "plugin:event|listen") { listeners.set(args.event, args.handler); return ++next; }
        if (name === "plugin:event|unlisten") return;
        const cmd = args.cmd; window.commands.push(cmd);
        if (["bootstrap", "connect", "reconnect"].includes(cmd.type)) {
          if (cmd.type !== "bootstrap") emit();
          return { instance_url: "https://signal.example.invalid", has_token: true, ephemeral: false };
        }
        if (cmd.type === "api") {
          if (cmd.path.includes("/incoming")) return { status: 200, body: [] };
          if (cmd.path.includes("/join-requests/")) return { status: 409, body: { code: "conflict" } };
          if (cmd.method === "GET" && window.denyInviteList) return { status: 403, body: { code: "forbidden" } };
          if (cmd.method === "POST") {
            invitations = [{ id: "link", kind: "link", created_by_account_id: "ada", max_uses: cmd.body.max_uses, uses_count: 0, expires_at: null }];
            return { status: 200, body: { share_url: "https://signal.example.invalid/invite/test-only-token" } };
          }
          if (cmd.method === "DELETE") invitations = [];
          return { status: 200, body: invitations };
        }
        return true;
      }
    };
  });
  await page.goto(process.env.SQUELCH_TEST_ORIGIN ?? "http://127.0.0.1:4173");
  const button = (root, name) => root.getByRole("button", { name, exact: true });
  const admin = page.getByRole("dialog", { name: "Community settings" });
  await button(page, "Community settings").click();
  await admin.waitFor();
  for (const [width, height] of [[1440, 900], [1100, 800], [800, 600]]) {
    await page.setViewportSize({ width, height });
    await page.waitForFunction(() => document.querySelector(".community-admin")?.getBoundingClientRect().width > 0);
    const bounds = await admin.boundingBox();
    assert.equal(await admin.locator(".settings-detail > section").count(), 1);
    assert.ok(bounds.x >= 0 && bounds.y >= 0 && bounds.x + bounds.width <= width && bounds.y + bounds.height <= height);
    if (process.env.SQUELCH_TEST_SCREENSHOT_DIR) {
      await page.screenshot({ path: process.env.SQUELCH_TEST_SCREENSHOT_DIR + "/admin-" + width + ".png" });
    }
  }
  await page.evaluate(() => { document.documentElement.style.fontSize = "24px"; });
  const bounds = await admin.boundingBox();
  assert.ok(bounds.x >= 0 && bounds.y >= 0 && bounds.x + bounds.width <= 800 && bounds.y + bounds.height <= 600);
  assert.equal(await button(admin, "Back to conversations").evaluate(el => el === document.activeElement), true);
  await button(admin, "My account").click();
  const personal=page.getByRole("dialog",{name:"Account settings"});
  await personal.getByRole("heading",{name:"My account"}).waitFor();
  await button(personal,"Community").click();
  await admin.getByRole("heading",{name:"Community",exact:true}).waitFor();
  assert.equal(await page.locator("dialog[open]").count(),1);
  await button(admin, "Invitations").focus();
  await page.keyboard.press("Enter");
  await button(admin, "Create link").click();
  const inviteEditor=page.getByRole("dialog",{name:"Create invitation link"});
  await inviteEditor.getByLabel("Never expires").check();
  await page.getByLabel("Use limit (optional)").fill("1");
  await button(inviteEditor, "Create link").click();
  const secret = page.getByLabel("New invitation link");
  await secret.waitFor();
  await button(admin, "Copy link").click();
  await page.getByText("Clipboard unavailable. Select the link and copy it manually.").waitFor();
  assert.equal(await secret.evaluate(input => input.selectionEnd - input.selectionStart === input.value.length), true);
  const body = await page.evaluate(() => commands.find(command => command.type === "api" && command.method === "POST").body);
  assert.deepEqual(body, { kind: "link", expires_in: 0, max_uses: 1 });
  await button(admin, "Back to conversations").click();
  await button(page, "Community settings").click();
  await button(admin, "Invitations").click();
  await button(admin, "Revoke").waitFor();
  assert.equal(await secret.count(), 0);
  await button(admin, "Revoke").click();
  const revoke = page.getByRole("dialog", { name: "Revoke invitation?" });
  await button(revoke, "Cancel").click();
  assert.equal(await page.evaluate(() => commands.filter(command => command.method === "DELETE").length), 0);
  await button(admin, "Revoke").click();
  await button(revoke, "Revoke").click();
  await button(admin, "Revoke").waitFor({ state: "hidden" });
  await button(admin, "Create link").click();
  await button(inviteEditor, "Create link").click();
  await secret.waitFor();
  await page.evaluate(() => { window.denyInviteList = true; });
  await button(admin, "Refresh invitations").click();
  await secret.waitFor({ state: "hidden" });
  await button(admin, "Revoke").waitFor({ state: "hidden" });
  await button(admin, "Join requests").click();
  await button(admin, "Approve").click();
  await page.getByText("Carol: already reviewed. Waiting for membership update.").waitFor();
  assert.equal(await button(admin, "Reject").isDisabled(), true);
  await page.evaluate(() => window.restrictScope());
  await button(admin, "Channels & access").click();
  await button(admin.getByRole("listitem").filter({ hasText: "# general" }), "Roles").click();
  const editor = page.getByRole("dialog", { name: "Role permissions" });
  await editor.getByLabel("Role").selectOption("user");
  await editor.getByText("Inherited: Category grant").waitFor();
  assert.equal(await editor.getByRole("option", { name: "Owner" }).count(), 0);
  assert.equal(await editor.getByRole("checkbox", { name: /send messages/ }).isDisabled(), true);
  assert.equal(await editor.getByRole("checkbox", { name: /moderate messages/ }).isDisabled(), true);
  await page.evaluate(() => window.demote());
  await editor.waitFor({ state: "hidden" });
  await button(page, "Community settings").click();
  assert.equal(await admin.getByRole("heading", { name: "Pending join requests" }).count(), 0);
  assert.equal(await admin.getByRole("heading", { name: "Invitations", exact: true }).count(), 0);
  assert.deepEqual(errors, []);
  console.log("PASS: compact large text, one-time link, clipboard fallback, cap and never expiry payload, revoke confirmation, conflict and inherited role grants, authority loss");
} finally {
  await browser.close();
}
