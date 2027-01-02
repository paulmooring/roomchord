import { createEffect, createSignal, For, onCleanup, Show } from "solid-js";
import type { Message } from "../bridge/types";
import { Avatar, avatarColor, Icon } from "../components/Icon";
import { MessageContent } from "./MessageContent";
import { ContextMenu, keyboardMenuLocation, menuLocation, type MenuLocation } from "../components/ContextMenu";
import { ConfirmAction } from "../components/primitives";
import type { ChatActions } from "./types";
import { loadEmoji, type Emoji } from "./ComposerTools";
import { UnreadCount } from "./Unread";

export function MessageRow(props: { message: () => Message; conversationId: string; actions: ChatActions; busy: () => boolean; sessionKey: () => string; unreadBoundary?: boolean }) {
  const message = props.message;
  const [editing, setEditing] = createSignal(false);
  const [body, setBody] = createSignal("");
  const [saving, setSaving] = createSignal(false);
  const [menu,setMenu]=createSignal<MenuLocation>();
  const [copyNotice,setCopyNotice]=createSignal("");
  let copyTimer: ReturnType<typeof setTimeout> | undefined;
  const canProfile=()=>!!message().author_account_id && !!props.actions.canProfile?.(message().author_account_id!);
  let row!: HTMLLIElement;
  let editTrigger: HTMLButtonElement | undefined;
  function closeEdit() {
    setEditing(false);
    queueMicrotask(() => { if (alive && row?.isConnected) (editTrigger?.isConnected && !editTrigger.disabled ? editTrigger : row).focus({preventScroll:true}); });
  }
  let alive = true;
  onCleanup(() => { alive = false; clearTimeout(copyTimer); });
  createEffect(() => message().can_edit, allowed => { if (!allowed) { setEditing(false); setBody(""); } });
  const time = () => { const value = message().created_at; return value && Number.isFinite(Date.parse(value)) ? new Date(value) : undefined; };
  const command = props.actions.command;
  function closeMenu(restore=true) { const trigger=menu()?.trigger;setMenu(undefined);if(restore&&trigger?.isConnected)trigger.focus({preventScroll:true}); }
  function beginEdit() { if(message().can_edit&&!props.busy()){setBody(message().body??"");setEditing(true);} }
  async function copyBody() { try { await navigator.clipboard.writeText(message().body); if(alive)setCopyNotice("Message copied."); } catch {if(alive)setCopyNotice("Clipboard unavailable. Select the message text to copy it.");} if(alive){clearTimeout(copyTimer);copyTimer=setTimeout(()=>setCopyNotice(""),4500);} }
  const [previewDismissed,setPreviewDismissed]=createSignal(false);
  const [inViewport,setInViewport]=createSignal(false);
  let requestedVersion:number|undefined;
  createEffect(()=>[inViewport(),props.actions.richView?.().link_previews,props.actions.richView?.().preview_busy,message().version,message().preview_checked,message().body] as const,([visible,enabled,busy,version,checked,body])=>{
    if(!visible||!enabled||busy||checked||requestedVersion===version||!/(https?:\/\/)/i.test(body)||message().deleted)return;
    requestedVersion=version;
    void Promise.resolve(command({type:"link_preview",...target()})).then(accepted=>{if(!accepted)requestedVersion=undefined;});
  });
  let observer:IntersectionObserver|undefined;
  function updateObserver(enabled:boolean,body:string) {
    if(!enabled || !/https?:\/\//i.test(body)){observer?.disconnect();observer=undefined;setInViewport(false);return;}
    if(row && !observer && typeof IntersectionObserver!=="undefined"){observer=new IntersectionObserver(entries=>setInViewport(entries.some(entry=>entry.isIntersecting)));observer.observe(row);}
  }
  function trackRow(element:HTMLLIElement) {row=element;updateObserver(!!props.actions.richView?.().link_previews,message().body);}
  createEffect(()=>[!!props.actions.richView?.().link_previews,message().body] as const,([enabled,body])=>updateObserver(enabled,body));
  onCleanup(()=>observer?.disconnect());
  const [picker,setPicker]=createSignal(false);
  const [emojiList,setEmojiList]=createSignal<Emoji[]>([]);
  const [emojiQuery,setEmojiQuery]=createSignal("");
  const [emojiError,setEmojiError]=createSignal(false);
  function react(emoji:string,enabled:boolean) { setPicker(false);void command({type:"set_reaction",...target(),emoji,enabled}); }
  function openPicker() { const opening=!picker();setPicker(opening);setEmojiError(false);if(opening)void loadEmoji().then(setEmojiList,()=>setEmojiError(true)); }
  function setPin() { void command({type:"set_pin",...target(),enabled:!message().pinned}); }
  const target = () => ({ conversation_id: props.conversationId, message_id: message().message_id });
  return <li ref={trackRow} tabindex={-1} class="message-row" data-message-id={message().message_id} data-seq={message().seq} data-author-id={message().author_account_id} onContextMenu={event=>{if((event.target as HTMLElement).closest("a,textarea,input,dialog,.context-menu"))return;event.preventDefault();setMenu(menuLocation(event,row));}} onKeyDown={event=>{if(event.key==="ContextMenu"||event.shiftKey&&event.key==="F10"){event.preventDefault();setMenu(keyboardMenuLocation(row));}}}>
    <Show when={props.unreadBoundary}><div class="unread-boundary">New messages</div></Show>
    <div class="message-meta">
    <Avatar name={message().author_account_id || message().author_display_name} /><strong style={{color: avatarColor(message().author_account_id || message().author_display_name)}}><Show when={canProfile()} fallback={message().author_display_name}><button class="author-profile" type="button" title="View profile" onClick={()=>props.actions.profile?.(message().author_account_id!)}>{message().author_display_name}</button></Show></strong><Show when={time()}>{stamp => <time datetime={message().created_at} title={stamp().toLocaleString()}>{stamp().toLocaleString([], { month:"short", day:"numeric", hour:"numeric", minute:"2-digit" })}</time>}</Show><Show when={message().edited}><small class="muted">(edited)</small></Show></div>
    <Show when={editing() && message().can_edit} fallback={<Show when={message().deleted_at} fallback={<MessageContent text={message().body} />}><p class="tombstone">Message deleted</p></Show>}>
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
      <Show when={!previewDismissed() && !message().deleted && message().preview}>{preview=><div class="link-preview"><button class="preview-dismiss" type="button" aria-label="Dismiss link preview" onClick={()=>setPreviewDismissed(true)}>×</button><a href={preview().url} target="_blank" rel="noopener noreferrer">{preview().title}</a><Show when={preview().gif_base64}><img src={`data:image/gif;base64,${preview().gif_base64}`} alt={preview().title} loading="lazy"/></Show><small>{new URL(preview().url).hostname}</small></div>}</Show>
      <Show when={message().pinned}><small class="muted">Pinned message</small></Show>
      <Show when={message().reactions?.length}><div class="message-reactions"><For each={message().reactions}>{reaction=><button type="button" aria-pressed={reaction.mine ? "true" : "false"} disabled={!message().can_react || props.busy()} onClick={()=>react(reaction.emoji,!reaction.mine)}>{reaction.emoji} {reaction.count}</button>}</For></div></Show>
      <Show when={picker() && message().can_react}><div class="reaction-picker"><input placeholder="Search emoji" aria-label="Search reactions" value={emojiQuery()} onInput={event=>setEmojiQuery(event.currentTarget.value)}/><Show when={emojiError()}><p role="alert">Could not load emoji.</p></Show><div class="emoji-grid"><For each={emojiList().flatMap(item=>[item,...(item.skins??[])]).filter(item=>item.label.toLowerCase().includes(emojiQuery().toLowerCase()) || item.unicode.includes(emojiQuery())).slice(0,96)}>{item=><button type="button" title={item.label} aria-label={item.label} onClick={()=>react(item.unicode,!message().reactions?.some(r=>r.emoji===item.unicode && r.mine))}>{item.unicode}</button>}</For></div><button onClick={()=>setPicker(false)}>Close</button></div></Show>
      <Show when={message().thread}>
        <button class={message().thread?.has_unread ? "thread-chip unread" : "thread-chip"} title="Open replies" onClick={() => props.actions.replyTo ? props.actions.replyTo(props.conversationId,message().message_id) : props.actions.openThread(message().thread!.id)}><Icon name="thread" /> <span>{message().thread?.reply_count} {message().thread?.reply_count === 1 ? "reply" : "replies"}</span> <UnreadCount count={message().thread?.unread_count ?? 0} hasUnread={message().thread?.has_unread ?? false} /> <Show when={message().thread?.archived}><span class="badge">Archived</span></Show></button>
      </Show>
    <div class="toolbar message-actions"><Show when={message().can_react}><button class="icon-button" type="button" aria-label="Add reaction" title="Add reaction" disabled={props.busy()} onClick={openPicker}>☺</button></Show>
      <Show when={message().can_edit && !editing()}><button class="icon-button" aria-label="Edit" title="Edit message" ref={editTrigger} disabled={props.busy() || saving()} onClick={beginEdit}><Icon name="edit" /><span class="visually-hidden">Edit</span></button></Show>
      <Show when={message().can_delete && props.sessionKey()} keyed>{session =>
        <ConfirmAction title="Delete this message?" description="Everyone in this conversation will see a deleted message in its place." label="Delete" triggerClass="icon-button" triggerContent={<><Icon name="trash" /><span class="visually-hidden">Delete</span></>} fallbackFocus={() => row}
          disabled={props.busy() || !message().can_delete || session !== props.sessionKey()}
          confirm={() => session === props.sessionKey() && message().can_delete && !props.busy() && command({ type: "delete_message", ...target() })} />
      }</Show>
      <Show when={message().can_start_thread || message().thread}>
        <button class="icon-button" aria-label="Reply" title="Reply in thread" disabled={props.busy() && !message().thread} onClick={() => props.actions.replyTo?.(props.conversationId,message().message_id)}><Icon name="thread" /><span class="visually-hidden">Reply</span></button>
      </Show>
    </div>
    <Show when={copyNotice()}><small class="muted" role="status">{copyNotice()}</small></Show>
    <Show when={menu()} keyed>{location=><ContextMenu label="Message options" location={location} close={closeMenu} items={[
      ...(message().can_start_thread || message().thread ? [{label:"Reply",disabled:props.busy()&&!message().thread,run:()=>props.actions.replyTo?.(props.conversationId,message().message_id)}] : []),
      ...(message().can_pin ? [{label:message().pinned?"Unpin message":"Pin message",disabled:props.busy(),run:setPin}] : []),
      ...(message().can_react ? [{label:"Add reaction",disabled:props.busy(),run:openPicker}] : []),
      ...(canProfile() ? [{label:"View profile",run:()=>props.actions.profile?.(message().author_account_id!)}] : []),
      ...(!message().deleted_at ? [{label:"Copy message",run:()=>void copyBody()}] : []),
      ...(message().can_edit&&!editing() ? [{label:"Edit",disabled:props.busy(),run:beginEdit}] : []),
      ...(message().can_delete ? [{label:"Delete",disabled:props.busy(),run:()=>row.querySelector<HTMLButtonElement>('button[aria-label="Delete"]')?.click()}] : []),
    ]}/>}</Show>
  </li>;
}
