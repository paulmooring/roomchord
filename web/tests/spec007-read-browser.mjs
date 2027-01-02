// Exercise the production SolidJS/WASM viewport and navigation against a mock server.
// Run after npm run build against Vite preview.
import assert from "node:assert/strict";
import { chromium } from "playwright";

const origin = process.env.SQUELCH_TEST_ORIGIN ?? "http://127.0.0.1:4173";
const id = n => `00000000-0000-7000-8000-${String(n).padStart(12, "0")}`;
const [actor, community, role, a, b, thread, snapshot] = Array.from({ length: 7 }, (_, i) => id(i + 1));
const messages = (conversation, count, start) => Array.from({ length: count }, (_, i) => ({
  message_id: id(start + i), conversation_id: conversation, author_account_id: actor,
  seq: i + 1, body: `Message ${i + 1}`, created_at: "2026-12-31T00:00:00Z",
}));
const mobileThread = id(9);
const tallThread = id(10);
const history = { [a]: messages(a, 20, 100), [thread]: messages(thread, 1, 200),
  [mobileThread]: messages(mobileThread, 1, 300),
  [tallThread]: messages(tallThread, 1, 400).map(message => ({ ...message, body: "Tall message ".repeat(300) })) };
const reads = [];
const alphaRead = Promise.withResolvers();
const modalRead = Promise.withResolvers();
let sendLive;
const threadRead = Promise.withResolvers();
const mobileRead = Promise.withResolvers();
const tallRead = Promise.withResolvers();
function waitForRead(read) {
  return Promise.race([
    read.promise,
    new Promise((_, reject) => setTimeout(() => reject(new Error("Expected mark_read")), 5000).unref()),
  ]);
}
const browser = await chromium.launch({ channel: "chromium" });
try {
  const page = await browser.newPage({ viewport: { width: 1280, height: 720 } });
  await page.addInitScript(() => {
    globalThis.WebTransport = undefined;
    // Disable read timers until the mobile probe to prove navigation itself dispatches.
    globalThis.delayReadTimers = true;
    const setTimeout = window.setTimeout.bind(window);
    window.setTimeout = (callback, delay, ...args) =>
      setTimeout(callback, delay === 500 && globalThis.delayReadTimers ? 60000 : delay, ...args);
    const setInterval = window.setInterval.bind(window);
    window.setInterval = (callback, delay, ...args) =>
      setInterval(callback, delay === 250 || delay === 1000 ? 60000 : delay, ...args);
  });
  await page.route("**/api/v1/**", route => route.fulfill({
    json: route.request().url().endsWith("connect-ticket") ? { ticket: "mock" } : []
  }));
  await page.routeWebSocket("**/chat", ws => {
    const send = frame => ws.send(JSON.stringify(frame));
    sendLive = send;
    ws.onMessage(raw => {
      const request = JSON.parse(raw);
      if (request.type === "hello") {
        send({ type: "welcome", version: 2, session_id: id(8), account_id: actor,
          server: { name: "Mock", version: "test" },
          limits: { max_frame_bytes: 262144, target_chunk_bytes: 196608, max_body_bytes: 4096, history_page_max: 100 } });
        send({ type: "snapshot_begin", snapshot_id: snapshot,
          account: { account_id: actor, username: "ada", display_name: "Ada", is_instance_owner: false } });
        send({ type: "snapshot_chunk", snapshot_id: snapshot, index: 0,
          communities: [{ id: community, name: "Home", settings: {}, version: 1 }],
          memberships: [{ community_id: community, account_id: actor, role_ids: [role], version: 1 }],
          roles: [{ id: role, community_id: community, name: "User", system_kind: "user", permissions: ["view_channel", "send_messages"], version: 1 }],
          conversations: [
            { id: a, kind: "channel", community_id: community, name: "alpha", last_seq: 20, version: 1 },
            { id: b, kind: "channel", community_id: community, name: "beta", last_seq: 0, version: 1 },
            { id: thread, kind: "thread", community_id: community, parent_id: a, parent_message_id: id(119), created_by_account_id: actor, name: "Topic", last_seq: 1, version: 1 },
            { id: mobileThread, kind: "thread", community_id: community, parent_id: a, parent_message_id: id(118), created_by_account_id: actor, name: "Mobile topic", last_seq: 1, version: 1 },
            { id: tallThread, kind: "thread", community_id: community, parent_id: a, parent_message_id: id(117), created_by_account_id: actor, name: "Tall topic", last_seq: 1, version: 1 },
          ],
        });
        send({ type: "snapshot_end", snapshot_id: snapshot, chunk_count: 1 });
      } else if (request.type === "history") {
        send({ type: "history_page", request_id: request.request_id, has_more: false, next_seq: null,
          messages: history[request.conversation_id] ?? [] });
      } else if (request.type === "mark_read") {
        reads.push([request.conversation_id, request.read_seq]);
        if (request.conversation_id === a && request.read_seq === 20) alphaRead.resolve();
        if (request.conversation_id === a && request.read_seq === 21) modalRead.resolve();
        if (request.conversation_id === thread) threadRead.resolve();
        if (request.conversation_id === mobileThread) mobileRead.resolve();
        if (request.conversation_id === tallThread) tallRead.resolve();
        send({ type: "read_state_updated", request_id: request.request_id,
          conversation_id: request.conversation_id, read_seq: request.read_seq, version: request.read_seq === 21 ? 3 : 2 });
      }
    });
  });
  await page.goto(origin);
  const button = name => page.getByRole("button", { name, exact: true });
  const alpha = page.getByRole("button", { name: /^# alpha\b/ });
  const beta = page.getByRole("button", { name: /^# beta\b/ });
  const topic = page.locator(`[data-message-id="${id(119)}"] .thread-chip`);
  await alpha.waitFor();
  assert.ok(await alpha.evaluate(el => el.classList.contains("unread")));
  assert.ok(await alpha.locator(".unread-count.unread-badge").isVisible());
  assert.match(await alpha.locator(".unread-count").textContent(), /^20\b/);
  assert.ok(await alpha.locator(".unread-thread-dot").isVisible());
  assert.equal(await beta.locator(".unread-count, .unread-thread-dot").count(), 0);

  await alpha.click();
  const timeline = page.locator(".message-pane:not(.thread-pane) .timeline");
  await timeline.locator(".message-row").last().waitFor();
  assert.ok(await timeline.evaluate(el => el.scrollHeight > el.clientHeight));
  assert.ok(await topic.evaluate(el => el.classList.contains("unread")));
  assert.ok(await topic.locator(".unread-count.unread-badge").isVisible());
  assert.match(await topic.locator(".unread-count").textContent(), /^1\b/);
  assert.deepEqual(reads, [], "unread indicators must be checked before acknowledging reads");
  await beta.click();
  assert.deepEqual(reads, [], "switching before reaching the bottom must not mark alpha read");

  await alpha.click();
  await timeline.locator(".message-row").last().waitFor();
  await timeline.evaluate(el => {
    el.scrollTop = el.scrollHeight;
    el.dispatchEvent(new Event("scroll"));
  });
  await beta.click();
  await waitForRead(alphaRead);
  assert.deepEqual(reads, [[a, 20]]);

  await alpha.locator(".unread-badge").waitFor({ state: "detached" });
  assert.ok(await alpha.locator(".unread-thread-dot").isVisible());
  assert.ok(!await alpha.evaluate(el => el.classList.contains("unread")));

  await alpha.click();
  const threadTimeline = page.locator(".thread-pane .timeline");
  const reply = threadTimeline.locator(".message-row");
  await topic.click();
  await reply.waitFor();
  await threadTimeline.evaluate(el => {
    el.scrollTop = el.scrollHeight;
    el.dispatchEvent(new Event("scroll"));
  });
  await button("Close thread").click();
  await waitForRead(threadRead);
  assert.deepEqual(reads, [[a, 20], [thread, 1]]);

  await page.setViewportSize({ width: 390, height: 450 });
  const mobileTopic = page.locator(`[data-message-id="${id(118)}"] .thread-chip`);
  await page.evaluate(() => { globalThis.delayReadTimers = false; });
  await mobileTopic.click();
  await reply.waitFor();
  assert.equal(await page.locator(".conversation-slot").evaluate(el => el.hidden && el.inert), true,
    "the compact thread must hide and disable the parent pane");
  await threadTimeline.evaluate(el => {
    el.scrollTop = el.scrollHeight;
    el.dispatchEvent(new Event("scroll"));
  });
  await reply.evaluate(el => el.scrollIntoView({ block: "center" }));
  // Compact navigation restores focus on the thread header and layout may
  // settle on the next frame. Wait for the same visible-bottom condition.
  await page.waitForFunction(() => {
    const el = document.querySelector(".thread-pane .timeline .message-row");
    if (!el) return false;
    const rect = el.getBoundingClientRect();
    const clip = el.closest(".timeline").getBoundingClientRect();
    return rect.bottom <= Math.min(clip.bottom, window.innerHeight) && rect.bottom > Math.max(clip.top, 0);
  }, undefined, {timeout:5000});
  await waitForRead(mobileRead);
  await button("Close thread").click();
  assert.deepEqual(reads, [[a, 20], [thread, 1], [mobileThread, 1]]);
  assert.equal(await page.locator(".conversation-slot").evaluate(el => el.hidden || el.inert), false);

  await page.locator(`[data-message-id="${id(117)}"] .thread-chip`).click();
  await reply.waitFor();
  await page.waitForTimeout(700);
  assert.deepEqual(reads, [[a, 20], [thread, 1], [mobileThread, 1]], "opening the tall reply must not mark it read");
  await threadTimeline.evaluate(el => el.scrollIntoView({ block: "center" }));
  assert.ok(await reply.evaluate(el => {
    const rect = el.getBoundingClientRect();
    const clip = el.closest(".timeline").getBoundingClientRect();
    const viewport = window.visualViewport;
    const top = Math.max(clip.top, viewport?.offsetTop ?? 0);
    const bottom = Math.min(clip.bottom, (viewport?.offsetTop ?? 0) + (viewport?.height ?? window.innerHeight));
    return bottom > top && rect.height > bottom - top && rect.top < bottom && rect.bottom > bottom;
  }), "the tall reply must intersect the clip without its final edge being visible");
  await page.waitForTimeout(700);
  assert.deepEqual(reads, [[a, 20], [thread, 1], [mobileThread, 1]], "seeing only the start of a tall reply must not mark it read");

  await threadTimeline.evaluate(el => { el.scrollTop = el.scrollHeight; });
  assert.ok(await reply.evaluate(el => {
    const rect = el.getBoundingClientRect();
    const clip = el.closest(".timeline").getBoundingClientRect();
    const viewport = window.visualViewport;
    const top = Math.max(clip.top, viewport?.offsetTop ?? 0);
    const bottom = Math.min(clip.bottom, (viewport?.offsetTop ?? 0) + (viewport?.height ?? window.innerHeight));
    return rect.top < top && rect.bottom > top && rect.bottom <= bottom;
  }), "the tall reply's bottom must be visible while its top remains clipped");
  await waitForRead(tallRead);
  await button("Close thread").click();
  assert.deepEqual(reads, [[a, 20], [thread, 1], [mobileThread, 1], [tallThread, 1]]);
  await page.setViewportSize({ width: 1280, height: 720 });
  await timeline.evaluate(el => {
    el.scrollIntoView({ block: "center" });
    el.scrollTop = el.scrollHeight;
  });
  await button("New DM / Group DM").click();
  const dialog = page.getByRole("dialog", { name: "New DM / Group DM" });
  await dialog.waitFor();
  assert.ok(await dialog.evaluate(el => el.matches(":modal")));
  sendLive({ type: "event", kind: "message_created", data: {
    message_id: id(120), conversation_id: a, author_account_id: id(11), seq: 21,
    body: "Message 21", created_at: "2026-12-31T00:00:01Z",
  } });
  const latest = timeline.locator(".message-row").last();
  await latest.getByText("Message 21", { exact: true }).waitFor();
  await timeline.evaluate(el => {
    el.scrollTop = el.scrollHeight;
    el.dispatchEvent(new Event("scroll"));
  });
  assert.ok(await latest.evaluate(el => {
    const rect = el.getBoundingClientRect();
    const clip = el.closest(".timeline").getBoundingClientRect();
    return rect.bottom <= Math.min(clip.bottom, window.innerHeight) &&
      rect.bottom > Math.max(clip.top, 0) &&
      document.elementFromPoint((rect.left + rect.right) / 2, (rect.top + rect.bottom) / 2)?.closest(".message-row") !== el;
  }), "the live row must reach the visible timeline bottom but be occluded by the modal");
  await page.waitForTimeout(700);
  assert.ok(await dialog.isVisible());
  assert.deepEqual(reads, [[a, 20], [thread, 1], [mobileThread, 1], [tallThread, 1]],
    "a live message covered by a modal must remain unread");
  await dialog.getByRole("button", { name: "Close", exact: true }).click();
  await dialog.waitFor({ state: "detached" });
  await waitForRead(modalRead);
  assert.deepEqual(reads, [[a, 20], [thread, 1], [mobileThread, 1], [tallThread, 1], [a, 21]]);
  sendLive({ type: "event", kind: "message_created", data: {
    message_id: id(500), conversation_id: b, author_account_id: id(11), seq: 1,
    body: "Remote message", created_at: "2026-12-31T00:00:02Z",
  } });
  await beta.locator(".unread-badge").waitFor();
  sendLive({ type: "event", kind: "read_state_upserted",
    entity: { type: "read_state", key: { account_id: actor, conversation_id: b } },
    version: 4, data: { conversation_id: b, read_seq: 1, version: 4 } });
  await beta.locator(".unread-badge").waitFor({ state: "detached" });
  assert.ok(!await beta.evaluate(el => el.classList.contains("unread")));
  console.log("PASS: unread indicators, viewport-gated reads, mobile short and tall replies, modal occlusion, debounce, immediate navigation flush and live remote read state");
} finally {
  await browser.close();
}
