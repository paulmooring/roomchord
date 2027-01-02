import { createEffect, createSignal, onCleanup, Show } from "solid-js";
import type { Message } from "../bridge/types";
import { Avatar, avatarColor, Icon } from "../components/Icon";
import { ConfirmAction } from "../components/primitives";
import type { ChatActions } from "./types";
import { UnreadCount } from "./Unread";

export function MessageRow(props: { message: () => Message; conversationId: string; actions: ChatActions; busy: () => boolean; sessionKey: () => string; unreadBoundary?: boolean }) {
  const message = props.message;
  const [editing, setEditing] = createSignal(false);
  const [body, setBody] = createSignal("");
  const [saving, setSaving] = createSignal(false);
  const [creating, setCreating] = createSignal(false);
  const [threadName, setThreadName] = createSignal("");
  const [threadError, setThreadError] = createSignal("");
  let starting = false;
  let row!: HTMLLIElement;
  let editTrigger: HTMLButtonElement | undefined;
  function closeEdit() {
    setEditing(false);
    queueMicrotask(() => { if (alive && row?.isConnected) (editTrigger?.isConnected && !editTrigger.disabled ? editTrigger : row).focus({preventScroll:true}); });
  }
  let threadTrigger!: HTMLButtonElement;
  let alive = true;
  onCleanup(() => { alive = false; });
  createEffect(() => message().can_edit, allowed => { if (!allowed) { setEditing(false); setBody(""); } });
  createEffect(() => !message().can_start_thread && !message().thread, unavailable => { if (unavailable) { setCreating(false); setThreadName(""); } });
  const time = () => { const value = message().created_at; return value && Number.isFinite(Date.parse(value)) ? new Date(value) : undefined; };
  const command = props.actions.command;
  const target = () => ({ conversation_id: props.conversationId, message_id: message().message_id });
  return <li ref={row} tabindex={-1} class="message-row" data-message-id={message().message_id} data-seq={message().seq} data-author-id={message().author_account_id}>
    <Show when={props.unreadBoundary}><div class="unread-boundary">New messages</div></Show>
    <div class="message-meta">
    <Avatar name={message().author_account_id || message().author_display_name} /><strong style={{color: avatarColor(message().author_account_id || message().author_display_name)}}>{message().author_display_name}</strong><Show when={time()}>{stamp => <time datetime={message().created_at} title={stamp().toLocaleString()}>{stamp().toLocaleString([], { month:"short", day:"numeric", hour:"numeric", minute:"2-digit" })}</time>}</Show><Show when={message().edited}><small class="muted">(edited)</small></Show></div>
    <Show when={editing() && message().can_edit} fallback={<p class={message().deleted_at ? "tombstone" : ""}>{message().deleted_at ? "Message deleted" : message().body}</p>}>
      <form onSubmit={async event => {
        event.preventDefault();
        if (saving() || !message().can_edit || props.busy() || !body().trim()) return;
        const submitted = body();
        const session = props.sessionKey();
        setSaving(true);
        try {
          if (await command({ type: "edit_message", ...target(), body: submitted }) && alive && session === props.sessionKey() && message().can_edit && body() === submitted) closeEdit();
        } finally { if (alive) setSaving(false); }
      }}>
        <textarea ref={element => queueMicrotask(() => { if (element.isConnected) element.focus(); })} aria-label="Edit message" value={body()} onInput={event => setBody(event.currentTarget.value)} />
        <div class="toolbar"><button disabled={props.busy() || saving() || !body().trim()}>Save edit</button><button type="button" onClick={closeEdit}>Cancel</button></div>
      </form>
    </Show>
      <Show when={message().thread}>
        <button class={message().thread?.has_unread ? "thread-chip unread" : "thread-chip"} title={message().thread?.name} onClick={() => props.actions.openThread(message().thread!.id)}><Icon name="thread" /> <span>{message().thread?.name} · {message().thread?.reply_count} replies</span> <UnreadCount count={message().thread?.unread_count ?? 0} hasUnread={message().thread?.has_unread ?? false} /> <Show when={message().thread?.archived}><span class="badge">Archived</span></Show></button>
      </Show>
    <div class="toolbar message-actions">
      <Show when={message().can_edit && !editing()}><button class="icon-button" aria-label="Edit" title="Edit message" ref={editTrigger} disabled={props.busy() || saving()} onClick={() => { setBody(message().body ?? ""); setEditing(true); }}><Icon name="edit" /><span class="visually-hidden">Edit</span></button></Show>
      <Show when={message().can_delete && props.sessionKey()} keyed>{session =>
        <ConfirmAction title="Delete this message?" description="Everyone in this conversation will see a deleted message in its place." label="Delete" triggerClass="icon-button" triggerContent={<><Icon name="trash" /><span class="visually-hidden">Delete</span></>} fallbackFocus={() => row}
          disabled={props.busy() || !message().can_delete || session !== props.sessionKey()}
          confirm={() => session === props.sessionKey() && message().can_delete && !props.busy() && command({ type: "delete_message", ...target() })} />
      }</Show>
      <Show when={message().can_start_thread}><button class="icon-button" aria-label="Start thread" title="Start thread" ref={threadTrigger} disabled={props.busy()} onClick={() => {
        setThreadName(""); setThreadError(""); setCreating(true);
      }}><Icon name="thread" /><span class="visually-hidden">Start thread</span></button></Show>
      <Show when={creating() && (message().can_start_thread || message().thread)}>
        <dialog class="modal thread-create" aria-label="Start thread" ref={element => queueMicrotask(() => {
          if (element.isConnected) { element.showModal(); element.querySelector("input")?.focus(); }
        })} onCancel={event=>{event.preventDefault(); setCreating(false); threadTrigger?.focus({preventScroll:true});}}>
          <header><h2>Start thread</h2><button type="button" onClick={()=>{setCreating(false); threadTrigger?.focus({preventScroll:true});}}>Close</button></header>
          <Show when={message().thread} fallback={<form onSubmit={async event=>{
            event.preventDefault();
            if (starting || props.busy() || !message().can_start_thread || !threadName().trim()) return;
            starting = true;
            try {
              if (await command({type:"create_thread", parent_conversation_id:props.conversationId, parent_message_id:message().message_id, name:threadName().trim()})) {
                if (alive) setCreating(false);
              } else if (alive) setThreadError("Could not submit the thread. Check the conversation and try again.");
            } finally { starting = false; }
          }}>
            <p class="muted thread-source">{message().body}</p>
            <label>Thread name<input value={threadName()} maxlength="64" required onInput={event=>setThreadName(event.currentTarget.value)}/></label>
            <Show when={threadError()}><p role="alert">{threadError()}</p></Show>
            <button disabled={props.busy() || !threadName().trim()}>Create thread</button>
          </form>}>
            <p>A thread already exists for this message.</p><button onClick={()=>{setCreating(false); props.actions.openThread(message().thread!.id);}}>Open existing thread</button>
          </Show>
        </dialog>
      </Show>
    </div>
  </li>;
}
