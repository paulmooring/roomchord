import { createEffect, createSignal, onCleanup, Show } from "solid-js";
import type { Message } from "../bridge/types";
import { ConfirmAction } from "../components/primitives";
import type { ChatActions } from "./types";
import { UnreadCount } from "./Unread";

export function MessageRow(props: { message: () => Message; conversationId: string; actions: ChatActions; busy: () => boolean; sessionKey: () => string; unreadBoundary?: boolean }) {
  const message = props.message;
  const [editing, setEditing] = createSignal(false);
  const [body, setBody] = createSignal("");
  const [saving, setSaving] = createSignal(false);
  let alive = true;
  onCleanup(() => { alive = false; });
  createEffect(() => message().can_edit, allowed => { if (!allowed) { setEditing(false); setBody(""); } });
  const time = () => { const value = message().created_at; return value && Number.isFinite(Date.parse(value)) ? new Date(value) : undefined; };
  const command = props.actions.command;
  const target = () => ({ conversation_id: props.conversationId, message_id: message().message_id });
  return <li class="message-row" data-message-id={message().message_id} data-seq={message().seq} data-author-id={message().author_account_id}>
    <Show when={props.unreadBoundary}><div class="unread-boundary">New messages</div></Show>
    <div class="message-meta">
    <span class="message-avatar" aria-hidden="true">{(message().author_display_name || "?").trim().slice(0, 2).toUpperCase()}</span><strong>{message().author_display_name}</strong><Show when={time()}>{stamp => <time datetime={message().created_at} title={stamp().toLocaleString()}>{stamp().toLocaleString([], { month:"short", day:"numeric", hour:"numeric", minute:"2-digit" })}</time>}</Show><Show when={message().edited}><small class="muted">(edited)</small></Show></div>
    <Show when={editing() && message().can_edit} fallback={<p class={message().deleted_at ? "tombstone" : ""}>{message().deleted_at ? "Message deleted" : message().body}</p>}>
      <form onSubmit={async event => {
        event.preventDefault();
        if (saving() || !message().can_edit || props.busy() || !body().trim()) return;
        const submitted = body();
        const session = props.sessionKey();
        setSaving(true);
        try {
          if (await command({ type: "edit_message", ...target(), body: submitted }) && alive && session === props.sessionKey() && message().can_edit && body() === submitted) setEditing(false);
        } finally { if (alive) setSaving(false); }
      }}>
        <textarea aria-label="Edit message" value={body()} onInput={event => setBody(event.currentTarget.value)} />
        <div class="toolbar"><button disabled={props.busy() || saving() || !body().trim()}>Save edit</button><button type="button" onClick={() => setEditing(false)}>Cancel</button></div>
      </form>
    </Show>
    <div class="toolbar message-actions">
      <Show when={message().can_edit && !editing()}><button disabled={props.busy() || saving()} onClick={() => { setBody(message().body ?? ""); setEditing(true); }}>Edit</button></Show>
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
