import { createEffect, createMemo, createSignal, For, onCleanup, Show } from "solid-js";
import type { Pane } from "../bridge/types";
import type { ChatActions } from "./types";
import { MessageRow } from "./MessageRow";
import { ConfirmAction } from "../components/primitives";
import type { ConversationMemory, ScrollPosition } from "./ConversationMemory";

export function Timeline(props: {
  pane: () => Pane; id: string; actions: ChatActions; busy: () => boolean;
  sessionKey: () => string; memory: ReturnType<ConversationMemory["get"]>; blocked: boolean; thread: boolean;
}) {
  const pane = props.pane;
  const [following, setFollowing] = createSignal(props.memory.position?.following ?? false);
  const [announcement, setAnnouncement] = createSignal("");
  const [deliveryAnnouncement, setDeliveryAnnouncement] = createSignal("");
  const [boundary, setBoundary] = createSignal(props.memory.position?.unreadBoundary);
  const visibleBoundary = createMemo(() => { const seq = boundary(); return seq === undefined ? undefined : pane().messages.find(message => message.seq >= seq)?.seq; });
  let timeline!: HTMLDivElement;
  let alive = true;
  let initialized = false;
  let unreadBoundary = props.memory.position?.unreadBoundary;
  let layoutQueued = false;
  let restoring = false;
  let lastTop = 0;
  let lastHeight = 0;
  let lastRows = "";
  const rowSignature = () => { const messages = pane().messages; return [messages.length, messages[0]?.message_id, messages.at(-1)?.message_id].join(":"); };
  let position: ScrollPosition | undefined = props.memory.position;
  const rows = () => Array.from(timeline.querySelectorAll<HTMLElement>(".message-row"));
  const visible = () => timeline?.isConnected && timeline.clientHeight > 0 && !timeline.closest("[hidden], [inert]");
  let lastKnownSeq = pane().messages.at(-1)?.seq;
  if (lastKnownSeq === undefined && pane().history_exhausted) lastKnownSeq = 0;
  let received = 0;
  const mayAnnounce = () => visible() && !document.querySelector("dialog[open]");
  createEffect(() => pane().messages.at(-1)?.seq, latest => {
    if (latest === undefined || latest <= (lastKnownSeq ?? 0)) return;
    if (lastKnownSeq !== undefined && mayAnnounce()) {
      received += pane().messages.filter(message => message.seq > lastKnownSeq!).length;
      setAnnouncement(`${received} new message${received === 1 ? "" : "s"} received`);
    }
    lastKnownSeq = latest;
  });
  let oldDeliveries = new Map(pane().pending.map(item => [item.id, item.status]));
  createEffect(() => JSON.stringify(pane().pending.map(item => [item.id, item.status])), () => {
    const pending = pane().pending;
    const changed = pending.filter(item => oldDeliveries.get(item.id) !== item.status);
    oldDeliveries = new Map(pending.map(item => [item.id, item.status]));
    if (!mayAnnounce() || !changed.length) return;
    const unknown = changed.filter(item => item.status === "Delivery unknown").length;
    const rejected = changed.filter(item => item.status === "Rejected").length;
    if (unknown || rejected) setDeliveryAnnouncement([unknown && `${unknown} message delivery unknown`, rejected && `${rejected} message rejected`].filter(Boolean).join(". "));
  });
  const nearBottom = () => timeline.scrollHeight - timeline.clientHeight - timeline.scrollTop <= 48;
  function capture() {
    if (!visible() || !initialized || restoring || !props.memory.active() || !rows().length) return;
    const top = timeline.getBoundingClientRect().top;
    const first = rows().find(row => row.getBoundingClientRect().bottom > top);
    position = {
      following: nearBottom(), unreadBoundary,
      anchor: first ? { id: first.dataset.messageId!, seq: Number(first.dataset.seq), offset: first.getBoundingClientRect().top - top } : undefined
    };
    lastTop = timeline.scrollTop;
    lastHeight = timeline.scrollHeight;
    lastRows = rowSignature();
    props.memory.position = position;
    setFollowing(position.following);
  }
  function reportSeen() {
    if (!visible() || !initialized || restoring) return;
    const row = timeline.querySelector<HTMLElement>("ol > .message-row:last-child");
    if (!row) return;
    const rect = row.getBoundingClientRect();
    const clip = timeline.getBoundingClientRect();
    const viewport = window.visualViewport;
    const top = viewport?.offsetTop ?? 0, left = viewport?.offsetLeft ?? 0;
    const visibleTop = Math.max(top, clip.top);
    const visibleBottom = Math.min(top + (viewport?.height ?? document.documentElement.clientHeight), clip.bottom);
    const visibleLeft = Math.max(left, clip.left);
    const visibleRight = Math.min(left + (viewport?.width ?? document.documentElement.clientWidth), clip.right);
    if (visibleTop >= visibleBottom || visibleLeft >= visibleRight ||
        rect.right <= visibleLeft || rect.left >= visibleRight ||
        rect.top >= visibleBottom || rect.bottom <= visibleTop || rect.bottom > visibleBottom + 1) return;
    if (document.querySelector("dialog[open]")) {
      const x = (Math.max(rect.left, visibleLeft) + Math.min(rect.right, visibleRight)) / 2;
      const y = (Math.max(rect.top, visibleTop) + Math.min(rect.bottom, visibleBottom)) / 2;
      if (document.elementFromPoint(x, y)?.closest(".message-row") !== row) return;
    }
    const latest = pane().messages.at(-1)?.seq;
    if (latest !== undefined && Number(row.dataset.seq) === latest && latest > pane().read_seq) props.actions.setSeenSeq(props.id, latest);
  }
  function scrollRow(row: HTMLElement, offset: number) {
    timeline.scrollTop += row.getBoundingClientRect().top - timeline.getBoundingClientRect().top - offset;
  }
  function layout() {
    layoutQueued = false;
    if (!alive || !visible()) return;
    const messages = pane().messages;
    if (!messages.length) return;
    const rendered = rows();
    if (rendered.length !== messages.length || rendered.at(-1)?.dataset.messageId !== messages.at(-1)?.message_id) {
      requestAnimationFrame(scheduleLayout);
      return;
    }
    if (!initialized) {
      const firstUnread = messages.find(message => message.seq > pane().read_seq);
      if (!position && firstUnread) { unreadBoundary = pane().read_seq + 1; setBoundary(unreadBoundary); }
      if (!messages.length) return;
      initialized = true;
    }
    if (position && !restoring && lastRows === rowSignature() && lastHeight === timeline.scrollHeight && Math.abs(lastTop - timeline.scrollTop) > 1) capture();
    const saved = position;
    if (saved?.anchor && !saved.following && messages.length && saved.anchor.seq < messages[0].seq &&
        !pane().history_exhausted && !pane().history_error) {
      restoring = true;
      if (!pane().history_loading) props.actions.loadOlder(props.id);
      return;
    }
    restoring = false;
    if (saved?.following || (!saved && unreadBoundary === undefined)) timeline.scrollTop = timeline.scrollHeight;
    else if (saved?.anchor) {
      const row = rows().find(row => row.dataset.messageId === saved.anchor!.id)
        ?? rows().find(row => Number(row.dataset.seq) >= saved.anchor!.seq);
      if (row) scrollRow(row, saved.anchor.offset);
    } else if (unreadBoundary !== undefined) {
      const row = rows().find(row => Number(row.dataset.seq) >= unreadBoundary!);
      if (row) scrollRow(row, 0);
    }
    capture();
    reportSeen();
  }
  function scheduleLayout() {
    if (layoutQueued || !alive) return;
    layoutQueued = true;
    queueMicrotask(layout);
  }
  function scroll() {
    if (restoring) return;
    capture(); reportSeen();
  }
  function jump() {
    restoring = false;
    timeline.scrollTop = timeline.scrollHeight;
    capture(); reportSeen();
  }
  createEffect(() => JSON.stringify([rowSignature(), pane().history_loading, pane().history_exhausted, pane().history_error, pane().pending.map(item => [item.id, item.status])]), scheduleLayout);
  const observer = new ResizeObserver(scheduleLayout);
  let wasCovered = !visible() || !!document.querySelector("dialog[open]");
  const dialogObserver = new MutationObserver(() => {
    const covered = !visible() || !!document.querySelector("dialog[open]");
    if (wasCovered && !covered) { scheduleLayout(); reportSeen(); }
    wasCovered = covered;
  });
  dialogObserver.observe(document.body, { subtree: true, attributes: true, attributeFilter: ["open", "hidden", "inert"], childList: true });
  window.addEventListener("scroll", reportSeen, true);
  window.addEventListener("resize", scheduleLayout);
  const viewport = window.visualViewport;
  viewport?.addEventListener("scroll", reportSeen);
  viewport?.addEventListener("resize", scheduleLayout);
  onCleanup(() => {
    alive = false;
    observer.disconnect(); dialogObserver.disconnect();
    window.removeEventListener("scroll", reportSeen, true);
    window.removeEventListener("resize", scheduleLayout);
    viewport?.removeEventListener("scroll", reportSeen);
    viewport?.removeEventListener("resize", scheduleLayout);
  });
  return <div class="timeline-container">
    <p class="visually-hidden" role="status" aria-atomic="true">{announcement()}</p>
    <p class="visually-hidden" role="status" aria-atomic="true">{deliveryAnnouncement()}</p>
    <div class="timeline" tabindex={0} role="region" aria-label={props.thread ? "Thread timeline" : "Message timeline"} ref={element => { timeline = element; observer.observe(element); scheduleLayout(); }} onScroll={scroll}>
      <div class="history-controls">
        <Show when={pane().history_loading}><span role="status">Loading messages…</span></Show>
        <Show when={pane().history_error}><span role="status">Could not load messages.</span></Show>
        <Show when={pane().history_error || !pane().history_exhausted}>
          <button class="compact" disabled={pane().history_loading} onClick={() => props.actions.loadOlder(props.id)}>{pane().history_error ? "Retry history" : "Load older messages"}</button>
        </Show>
        <Show when={pane().history_exhausted && pane().messages.length}><span class="muted">Beginning of conversation</span></Show>
      </div>
      <ol ref={element => observer.observe(element)} aria-label={props.thread ? "Thread message history" : "Message history"}>
        <For each={pane().messages} keyed={message => message.message_id}>{message =>
          <MessageRow message={message} conversationId={props.id} actions={props.actions} busy={props.busy} sessionKey={props.sessionKey}
            unreadBoundary={message().seq === visibleBoundary()} />
        }</For>
      </ol>
      <Show when={!pane().messages.length && !pane().history_loading && !pane().history_error}><p class="muted">No messages yet.</p></Show>
      <ul class="deliveries" aria-label="Delivery status">
        <For each={pane().pending} keyed={delivery => delivery.id}>{delivery => <li><p>{delivery().body}</p><small>{delivery().status}</small>
          <Show when={delivery().status === "Delivery unknown"}><ConfirmAction title="Send again?" description="The previous delivery is uncertain. Sending again may create a duplicate message." label="Send again" disabled={props.blocked} confirm={() => { if (props.blocked || delivery().status !== "Delivery unknown") return false; props.actions.sendAgain(delivery().id); return true; }} /></Show>
        </li>}</For>
      </ul>
    </div>
    <Show when={!following() && pane().messages.length}><button type="button" class="jump-latest" onClick={jump}>Jump to latest</button></Show>
  </div>;
}
