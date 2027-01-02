import { createEffect, createSignal, For, onCleanup, Show } from "solid-js";
import { ComposerTools } from "./ComposerTools";
import { Icon } from "../components/Icon";
import { Notice } from "../components/primitives";
import type { ChatActions } from "./types";
import type { ConversationMemory } from "./ConversationMemory";

export function Composer(props: {
  id: string; memory: ReturnType<ConversationMemory["get"]>; actions: ChatActions;
  blocked: boolean; reason: string; thread: boolean; placeholder: string;
}) {
  const memory = props.memory;
  const fieldId = props.thread ? "thread-message" : "message";
  let composing = false;
  let field!: HTMLTextAreaElement;
  let selection = { start: 0, end: 0 };
  const [focused, setFocused] = createSignal(false);
  const [gifPicker,setGifPicker]=createSignal(false);
  const [gifQuery,setGifQuery]=createSignal("");
  const [gifSubmitted,setGifSubmitted]=createSignal("");
  const gifResults=()=>props.actions.richView?.().gif_results;
  async function findGifs(){const query=gifQuery().trim();if(!query)return;setGifSubmitted(query);await props.actions.command({type:"search_gifs",query});}
  const [mention,setMention]=createSignal<{query:string;start:number;end:number}>();
  let mentionTimer:ReturnType<typeof setTimeout>|undefined;
  let requested="";
  createEffect(()=>[mention(),props.actions.richView?.().action_busy] as const, ([target,busy])=>{
    clearTimeout(mentionTimer);
    if(!target||busy||target.query===requested)return;
    mentionTimer=setTimeout(async()=>{if(await props.actions.command({type:"mention_candidates",conversation_id:props.id,query:target.query}))requested=target.query;},250);
  });
  const candidates=()=>{const result=props.actions.richView?.().mention_candidates;return result?.conversation_id===props.id&&result.query===mention()?.query?result.users:[];};
  function updateMention(value:string,caret:number) {
    const match=/(?:^|[\s([{>,])@([a-zA-Z0-9_.-]{0,32})$/.exec(value.slice(0,caret));
    if(!match){setMention(undefined);requested="";return;}
    setMention({query:match[1],start:caret-match[1].length-1,end:caret});
  }
  function applyMention(username:string) {
    const target=mention();if(!target)return;
    const value=memory.draft();const insert=`@${username} `;
    memory.change(value.slice(0,target.start)+insert+value.slice(target.end));selection={start:target.start+insert.length,end:target.start+insert.length};setMention(undefined);requested="";restoreFocus();
  }
  let blurTimer: ReturnType<typeof setTimeout> | undefined;
  onCleanup(() => {clearTimeout(blurTimer);clearTimeout(mentionTimer);});
  function rememberSelection() {
    if (field) selection = { start: field.selectionStart, end: field.selectionEnd };
  }
  function restoreFocus() {
    queueMicrotask(() => { if (field?.isConnected && !field.disabled) { field.focus(); field.setSelectionRange(selection.start, selection.end); } });
  }
  function replace(before: string, after: string, insertion?: string) {
    if (props.blocked || composing || !field?.isConnected) return;
    if (document.activeElement === field) rememberSelection();
    const value = memory.draft();
    let {start, end} = selection;
    const selected = value.slice(start, end);
    if (insertion === undefined && before && after &&
        value.slice(Math.max(0, start - before.length), start) === before && value.slice(end, end + after.length) === after) {
      start -= before.length;
      memory.change(value.slice(0, start) + selected + value.slice(end + after.length));
      selection = {start,end:start+selected.length};
    } else {
      const middle = insertion ?? selected;
      if (before.startsWith("```") && start > 0 && value[start-1] !== "\n") before="\n"+before;
      if (after.endsWith("```") && end < value.length && value[end] !== "\n") after+="\n";
      memory.change(value.slice(0, start) + before + middle + after + value.slice(end));
      selection = insertion !== undefined ? { start: start + middle.length, end: start + middle.length }
        : { start: start + before.length, end: start + before.length + middle.length };
    }
    restoreFocus();
  }
  const valid = () => !!memory.draft().trim() && !memory.draft().includes("\0") && new TextEncoder().encode(memory.draft()).length <= 4096;
  async function submit() {
    if (props.blocked || memory.submitting() || !valid() || composing || !memory.active()) return;
    const body = memory.draft();
    const revision = memory.revision();
    memory.setSubmitting(true);
    try {
      const accepted = await props.actions.send(props.id, body);
      if (accepted && memory.active() && memory.revision() === revision) memory.change("");
    } finally {
      if (memory.active()) memory.setSubmitting(false);
    }
  }
  return <form class="composer" onFocusIn={() => { clearTimeout(blurTimer); setFocused(true); }} onFocusOut={event => {
      const form = event.currentTarget;
      clearTimeout(blurTimer);
      blurTimer = setTimeout(() => { if (form.isConnected && !form.contains(document.activeElement)) setFocused(false); }, 150);
    }} onSubmit={event => { event.preventDefault(); void submit(); }}>
    <Show when={props.blocked}><Notice>{props.reason}</Notice></Show>
    <Show when={focused() && !props.blocked}><ComposerTools disabled={props.blocked} wrap={(before, after) => replace(before, after)} insert={text => replace("", "", text)} rememberSelection={rememberSelection} restoreFocus={restoreFocus} /></Show>
    <Show when={mention()&&focused()&&!props.blocked}><div class="mention-suggestions" aria-label="Mention suggestions"><For each={["here","channel"].filter(name=>name.startsWith(mention()!.query.toLowerCase()))}>{name=><button type="button" onPointerDown={event=>event.preventDefault()} onClick={()=>applyMention(name)}> @{name}</button>}</For><For each={candidates()}>{user=><button type="button" onPointerDown={event=>event.preventDefault()} onClick={()=>applyMention(user.username)}>{user.display_name} <span class="muted">@{user.username}</span></button>}</For></div></Show>
    <Show when={gifPicker() && props.actions.richView?.().giphy_enabled}><div class="gif-picker"><div class="toolbar"><input aria-label="Search GIFs" placeholder="Search GIPHY" maxlength="128" value={gifQuery()} onInput={event=>setGifQuery(event.currentTarget.value)} onKeyDown={event=>{if(event.key==="Enter"){event.preventDefault();void findGifs();}}}/><button type="button" onClick={findGifs}>Search</button><button type="button" onClick={()=>setGifPicker(false)}>Close</button></div><small class="muted">Powered by GIPHY · Search terms are sent to GIPHY.</small><Show when={gifResults()?.query===gifSubmitted()}><For each={gifResults()?.gifs} fallback={<p class="muted">No GIF results.</p>}>{gif=><button type="button" onClick={()=>{replace("","",gif.url);setGifPicker(false);}}>{gif.title || "GIF"}</button>}</For></Show></div></Show>
    <div class="composer-input"><label class="visually-hidden" for={fieldId}>{props.thread ? "Thread message" : "Message"}</label>
      <textarea ref={field} onSelect={rememberSelection} onClick={rememberSelection} onKeyUp={rememberSelection} rows={Math.min(5, Math.max(1, memory.draft().split("\n").length))} placeholder={props.placeholder} id={fieldId} value={memory.draft()} disabled={props.blocked}
        onInput={event => { memory.change(event.currentTarget.value);updateMention(event.currentTarget.value,event.currentTarget.selectionStart); }}
        onCompositionStart={() => { composing = true; }} onCompositionEnd={() => { composing = false; }}
        onKeyDown={event => {
          if (event.key === "Escape" && mention()){setMention(undefined);return;}
          if (event.key !== "Enter" || event.shiftKey || event.isComposing || composing || event.keyCode === 229) return;
          event.preventDefault(); void submit();
        }} />
      <button class="composer-send" type="submit" onPointerDown={event=>event.preventDefault()} aria-label="Send" title="Send" disabled={props.blocked || memory.submitting() || !valid()}><Icon name="send" /></button>
    </div>
    <div class="composer-actions"><Show when={props.actions.richView?.().giphy_enabled && !props.blocked}><button type="button" onClick={()=>{rememberSelection();setGifPicker(!gifPicker());}}>GIF</button></Show>
      <small class="muted">{new TextEncoder().encode(memory.draft()).length > 4096 ? "Message exceeds 4096 bytes." : "Enter to send · Shift+Enter for a new line"}</small>
    </div>
  </form>;
}
