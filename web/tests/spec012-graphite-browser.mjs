// Mock the server protocol while exercising the production SolidJS/WASM client.
// Run after npm run build against Vite preview.
import assert from "node:assert/strict";
import { chromium } from "playwright";

const origin = process.env.SQUELCH_TEST_ORIGIN ?? "http://127.0.0.1:4173";
const id = n => `00000000-0000-7000-8000-${String(n).padStart(12, "0")}`;
const [actor, community, role, category, channel, otherChannel, thread, message, snapshot, grant] =
  Array.from({ length: 10 }, (_, i) => id(i + 1));
const browser = await chromium.launch();
let deletes = 0;
try {
  const page = await browser.newPage();
  await page.addInitScript(() => { globalThis.WebTransport = undefined; });
  await page.route("**/api/v1/**", route => route.fulfill({
    json: route.request().url().endsWith("connect-ticket") ? { ticket: "mock" } : []
  }));
  await page.routeWebSocket("**/chat", ws => {
    const send = frame => ws.send(JSON.stringify(frame));
    ws.onMessage(raw => {
      const request = JSON.parse(raw);
      if (request.type === "hello") {
        send({ type: "welcome", version: 2, session_id: id(11), account_id: actor,
          server: { name: "Mock", version: "test" },
          limits: { max_frame_bytes: 262144, target_chunk_bytes: 196608, max_body_bytes: 4096, history_page_max: 100 } });
        send({ type: "snapshot_begin", snapshot_id: snapshot,
          account: { account_id: actor, username: "ada", display_name: "Ada", is_instance_owner: false } });
        send({ type: "snapshot_chunk", snapshot_id: snapshot, index: 0,
          communities: [{ id: community, name: "Home", settings: {}, version: 1 }],
          memberships: [{ community_id: community, account_id: actor, role_ids: [role], version: 1 }],
          roles: [{ id: role, community_id: community, name: "User", system_kind: "user", permissions: ["view_channel", "send_messages"], version: 1 }],
          categories: [{ id: category, community_id: community, name: "Scoped", position: 0, access_mode: "scoped", version: 1 }],
          conversations: [
            { id: channel, kind: "channel", community_id: community, category_id: category, name: "managed", last_seq: 1, version: 1 },
            { id: otherChannel, kind: "channel", community_id: community, name: "ordinary", last_seq: 0, version: 1 },
            { id: thread, kind: "thread", community_id: community, parent_id: channel, parent_message_id: message, created_by_account_id: actor, name: "Topic", last_seq: 0, version: 1 },
          ],
          role_scopes: [{ id: grant, community_id: community, role_id: role, scope_type: "category", scope_id: category, permissions: ["view_channel", "manage_channels"], version: 1 }],
        });
        send({ type: "snapshot_end", snapshot_id: snapshot, chunk_count: 1 });
      } else if (request.type === "history") {
        send({ type: "history_page", request_id: request.request_id, has_more: false, next_seq: null,
          messages: request.conversation_id === channel ? [{
            message_id: message, conversation_id: channel, author_account_id: actor, seq: 1,
            body: "Graphite test message", created_at: "2026-12-30T00:00:00Z", version: 2
          }] : [] });
      } else if (request.type === "delete_message") {
        assert.equal(request.conversation_id, channel);
        assert.equal(request.message_id, message);
        deletes++;
      } else if (request.type === "archive_thread") {
        assert.equal(request.conversation_id, thread);
        const conversation = { id: thread, kind: "thread", community_id: community, parent_id: channel, parent_message_id: message,
          created_by_account_id: actor, name: "Topic", last_seq: 0, version: 2, archived_at: "2026-12-31T00:00:00Z" };
        send({ type: "event", kind: "conversation_upserted", entity: { type: "conversation", key: thread }, version: 2, data: conversation });
        send({ type: "thread_updated", request_id: request.request_id, conversation });
      }
    });
  });
  await page.goto(origin);
  const button = (root, name) => root.getByRole("button", { name, exact: true });
  await button(page, "# managed").waitFor();
  assert.equal(await button(page, "New channel").count(), 0);
  const categoryRow = page.locator(".category-heading").filter({ hasText: "Scoped" });
  const managedRow = page.locator(".nav-row").filter({ hasText: "# managed" });
  const ordinaryRow = page.locator(".nav-row").filter({ hasText: "# ordinary" });
  for (const row of [categoryRow, managedRow]) {
    await row.click({button:"right"});
    await page.getByRole("menuitem",{name:"Edit",exact:true}).click();
    await page.getByRole("dialog").waitFor();
    await button(page.getByRole("dialog"), "Close").click();
    await row.click({button:"right"});
    await page.getByRole("menuitem",{name:"Roles",exact:true}).click();
    await page.getByRole("dialog", { name: "Role permissions" }).waitFor();
    await button(page.getByRole("dialog"), "Close").click();
  }
  assert.equal(await button(ordinaryRow, "Edit").count(), 0);
  assert.equal(await button(ordinaryRow, "Roles").count(), 0);
  await button(page, "# managed").click();
  await page.getByText("Graphite test message", { exact: true }).waitFor();
  const trigger = button(page, "Delete");
  await trigger.click();
  const dialog = page.getByRole("dialog", { name: "Delete this message?" });
  await dialog.waitFor();
  await button(dialog, "Cancel").click();
  await dialog.waitFor({ state: "detached" });
  assert.equal(await trigger.evaluate(el => el === document.activeElement), true);
  await trigger.click();
  await page.keyboard.press("Escape");
  await dialog.waitFor({ state: "detached" });
  assert.equal(await trigger.evaluate(el => el === document.activeElement), true);
  assert.equal(deletes, 0);
  await trigger.click();
  await dialog.waitFor();
  await button(dialog, "Delete").click();
  await page.waitForTimeout(300);
  assert.equal(deletes, 1);
  console.log("PASS: native modal cancel, Escape, focus restoration and exact delete dispatch");

} finally {
  await browser.close();
}
