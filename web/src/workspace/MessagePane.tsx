import { createSignal, For, onCleanup, Show } from "solid-js";
import type { Message, Pane, ThreadPane } from "../bridge/types";
import { Button, ConfirmAction, Notice, TextField } from "../components/primitives";
import type { ChatActions, Editor } from "./types";
import { UnreadCount } from "./Unread";
import { ConversationHeader } from "./ConversationHeader";

export function MessagePane(props: { pane: () => Pane; id: string; actions: ChatActions; busy: () => boolean; sessionKey: () => string; edit: (kind: Editor["kind"], id?: string) => void; thread?: () => ThreadPane; covered?: () => boolean }) {
  const pane = props.pane;
  const [draft, setDraft] = createSignal("");
  const [submitting, setSubmitting] = createSignal(false);
  let timeline: HTMLDivElement;
  function reportSeen() {
    if (!timeline?.isConnected || timeline.clientHeight === 0 || timeline.closest("[hidden], [inert]")) return;
    const row = timeline.querySelector("ol > .message-row:last-child");
    if (!row) return;
    const rect = row.getBoundingClientRect();
    const clip = timeline.getBoundingClientRect();
    const viewport = window.visualViewport;
    const top = viewport?.offsetTop ?? 0;
    const left = viewport?.offsetLeft ?? 0;
    const visibleTop = Math.max(top, clip.top);
    const visibleBottom = Math.min(top + (viewport?.height ?? document.documentElement.clientHeight), clip.bottom);
    const visibleLeft = Math.max(left, clip.left);
    const visibleRight = Math.min(left + (viewport?.width ?? document.documentElement.clientWidth), clip.right);
    if (visibleTop >= visibleBottom || visibleLeft >= visibleRight ||
        rect.right <= visibleLeft || rect.left >= visibleRight ||
        rect.top >= visibleBottom || rect.bottom <= visibleTop ||
        rect.bottom > visibleBottom + 1) return;
    if (document.querySelector("dialog[open]")) {
      const x = (Math.max(rect.left, visibleLeft) + Math.min(rect.right, visibleRight)) / 2;
      const y = (Math.max(rect.top, visibleTop) + Math.min(rect.bottom, visibleBottom)) / 2;
      if (document.elementFromPoint(x, y)?.closest(".message-row") !== row) return;
    }
    const latest = pane().messages.at(-1)?.seq;
    if (latest !== undefined && latest > pane().read_seq) props.actions.setSeenSeq(props.id, latest);
  }
  const observer = new ResizeObserver(reportSeen);
  // The editor removes its dialog from the DOM when dismissed, which need not
  // dispatch a close or focusin event on the document.
  let dialogOpen = !!document.querySelector("dialog[open]");
  const dialogObserver = new MutationObserver(() => {
    const open = !!document.querySelector("dialog[open]");
    if (dialogOpen && !open) reportSeen();
    dialogOpen = open;
  });
  dialogObserver.observe(document.body, { subtree: true, childList: true, attributes: true, attributeFilter: ["open", "hidden", "inert"] });
  window.addEventListener("scroll", reportSeen, true);
  window.addEventListener("resize", reportSeen);
  const viewport = window.visualViewport;
  viewport?.addEventListener("scroll", reportSeen);
  viewport?.addEventListener("resize", reportSeen);
  onCleanup(() => {
    observer.disconnect();
    dialogObserver.disconnect();
    window.removeEventListener("scroll", reportSeen, true);
    window.removeEventListener("resize", reportSeen);
    viewport?.removeEventListener("scroll", reportSeen);
    viewport?.removeEventListener("resize", reportSeen);
  });
  const blocked = () => pane().archived || props.thread?.().parent_archived || !pane().can_send;
  const reason = () => props.thread?.().parent_archived ? "Parent conversation is archived." : pane().archived ? "This conversation is archived." : "You do not have permission to send messages.";
  const command = props.actions.command;
  return <div class={props.thread ? "message-pane thread-pane" : "message-pane"} inert={props.covered?.() ?? false}>
    <ConversationHeader pane={pane} id={props.id} actions={props.actions} busy={props.busy} edit={props.edit} thread={props.thread} />
    <Show when={props.thread}>
      <div class="parent-preview"><strong>Parent message</strong>
        <p class={!props.thread?.().parent_message_preview || props.thread?.().parent_message_preview?.deleted_at ? "muted" : ""}>
          {props.thread?.().parent_message_preview?.deleted_at ? "Message deleted" : props.thread?.().parent_message_preview?.body ?? "Parent message unavailable"}
        </p>
      </div>
    </Show>
    <div class="timeline" ref={element => { timeline = element; observer.observe(element); }} onScroll={reportSeen}>
      <button class="compact" onClick={() => props.actions.loadOlder(props.id)}>Load older messages</button>
      <ol ref={element => observer.observe(element)} aria-label={props.thread ? "Thread message history" : "Message history"} role="log">
        <For each={pane().messages} keyed={message => message.message_id}>{message => <MessageRow message={message} conversationId={props.id} actions={props.actions} busy={props.busy} sessionKey={props.sessionKey} />}</For>
      </ol>
      <Show when={!pane().messages.length}><p class="muted">No messages yet.</p></Show>
      <ul class="deliveries" aria-label="Delivery status">
        <For each={pane().pending}>{delivery => <li>{delivery.body} — {delivery.status}
          <Show when={delivery.status === "Delivery unknown"}><button disabled={blocked()} onClick={() => props.actions.sendAgain(delivery.id)}>Send again</button></Show>
        </li>}</For>
      </ul>
    </div>
    <form class="composer" onSubmit={async event => {
      event.preventDefault();
      if (submitting()) return;
      const submittedDraft = draft();
      setSubmitting(true);
      try {
        if (await props.actions.send(props.id, submittedDraft) && draft() === submittedDraft) setDraft("");
      } finally { setSubmitting(false); }
    }}>
      <Show when={blocked()}><Notice>{reason()}</Notice></Show>
      <TextField id={props.thread ? "thread-message" : "message"} label={props.thread ? "Thread message" : "Message"}>
      <textarea id={props.thread ? "thread-message" : "message"} value={draft()} disabled={blocked()} onInput={event => setDraft(event.currentTarget.value)} /></TextField>
      <Button variant="primary" type="submit" disabled={blocked() || submitting() || !draft().trim()}>Send</Button>
    </form>
  </div>;
}

function MessageRow(props: { message: () => Message; conversationId: string; actions: ChatActions; busy: () => boolean; sessionKey: () => string }) {
  const message = props.message;
  const [editing, setEditing] = createSignal(false);
  const [body, setBody] = createSignal("");
  const command = props.actions.command;
  const target = () => ({ conversation_id: props.conversationId, message_id: message().message_id });
  return <li class="message-row">
    <strong>{message().author_display_name}</strong> <Show when={message().edited}><small class="muted">(edited)</small></Show>
    <Show when={editing() && message().can_edit} fallback={<p class={message().deleted_at ? "tombstone" : ""}>{message().deleted_at ? "Message deleted" : message().body}</p>}>
      <form onSubmit={async event => {
        event.preventDefault();
        if (await command({ type: "edit_message", ...target(), body: body() })) setEditing(false);
      }}>
        <textarea aria-label="Edit message" value={body()} onInput={event => setBody(event.currentTarget.value)} />
        <div class="toolbar"><button disabled={props.busy() || !body().trim()}>Save edit</button><button type="button" onClick={() => setEditing(false)}>Cancel</button></div>
      </form>
    </Show>
    <div class="toolbar message-actions">
      <Show when={message().can_edit && !editing()}><button disabled={props.busy()} onClick={() => { setBody(message().body ?? ""); setEditing(true); }}>Edit</button></Show>
      <Show when={message().can_delete && props.sessionKey()} keyed>{session =>
        <ConfirmAction title="Delete this message?" description="Everyone in this conversation will see a deleted message in its place." label="Delete"
          disabled={props.busy() || !message().can_delete || session !== props.sessionKey()}
          confirm={() => session === props.sessionKey() && message().can_delete && !props.busy() && command({ type: "delete_message", ...target() })} />
      }</Show>
      <Show when={message().thread}>
        <button class={message().thread?.has_unread ? "thread-chip unread" : "thread-chip"} title={message().thread?.name} onClick={() => props.actions.openThread(message().thread!.id)}>{message().thread?.reply_count} replies <UnreadCount count={message().thread?.unread_count ?? 0} hasUnread={message().thread?.has_unread ?? false} /> <Show when={message().thread?.archived}><span class="badge">Archived</span></Show></button>
      </Show>
      <Show when={message().can_start_thread}><button disabled={props.busy()} onClick={() => {
        const name = prompt("Thread name");
        if (name?.trim()) command({ type: "create_thread", parent_conversation_id: props.conversationId, parent_message_id: message().message_id, name: name.trim() });
      }}>Start thread</button></Show>
    </div>
  </li>;
}
