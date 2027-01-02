import { createSignal, For, Show } from "solid-js";
import type { SearchMatch, ViewState } from "../bridge/types";
import type { ChatActions } from "./types";

export function Search(props: { view: () => ViewState; actions: ChatActions; open: (row: SearchMatch) => void }) {
  const [expanded, setExpanded] = createSignal(false);
  const [query, setQuery] = createSignal("");
  const [privateMessages, setPrivateMessages] = createSignal(false);
  const [submitted, setSubmitted] = createSignal<{ query: string; include_private: boolean }>();
  const [error, setError] = createSignal("");
  const [previous, setPrevious] = createSignal<(string | null)[]>([]);
  const [cursor, setCursor] = createSignal<string | null>(null);
  let input!: HTMLInputElement;
  const results = () => props.view().search_results;
  const busy = () => props.view().action_busy || !props.view().synchronized;
  const outcome = () => props.view().command_outcome;
  async function search(before: string | null, payload = submitted()) {
    if (!payload || !payload.query.trim() || busy()) return false;
    setError("");
    if (!await props.actions.command({type:"search_messages", ...payload, before})) {
      setError("Search could not start. Try again."); return false;
    }
    setCursor(before); return true;
  }
  return <div class="message-search">
    <button type="button" class="search-trigger" aria-expanded={expanded()?"true":"false"} onClick={() => { const opening=!expanded();setExpanded(opening); if (opening) queueMicrotask(() => input?.focus()); }}>Search</button>
    <Show when={expanded()}><section class="search-panel" aria-label="Search messages">
      <form onSubmit={event => {event.preventDefault(); const payload={query:query().trim(),include_private:privateMessages()};setSubmitted(payload);setPrevious([]);void search(null,payload);}}>
        <div class="search-input-row"><input ref={input} aria-label="Search messages" placeholder="Search all channels" value={query()} maxlength={512} onInput={event=>setQuery(event.currentTarget.value)}/><button disabled={busy() || !query().trim()}>Search</button><button type="button" aria-label="Close search" onClick={()=>setExpanded(false)}>×</button></div>
        <label><input type="checkbox" checked={privateMessages()} onChange={event=>setPrivateMessages(event.currentTarget.checked)}/> Include private messages</label>
        <small class="muted">Use from:@username, channel:#name or quoted phrases.</small>
      </form>
      <Show when={error()}><p role="alert">{error()}</p></Show>
      <Show when={outcome()?.kind === "search_results" && !outcome()?.ok}><p role="alert">Search failed. Check the query and filters.</p></Show>
      <Show when={submitted() && busy() && !results()}><p role="status">Searching…</p></Show>
      <Show when={results()}>{page=><>
        <div class="search-results"><For each={page().matches} fallback={<p class="muted">No matching messages.</p>}>{row=><button class="search-result" onClick={()=>{setExpanded(false);props.open(row);}}><strong>{row.author}</strong><span class="muted">{row.label}{row.parent_id ? " · Replies" : ""} · {new Date(row.created_at).toLocaleString()}</span><span>{row.snippet}</span></button>}</For></div>
        <div class="toolbar"><button disabled={busy() || !previous().length} onClick={async()=>{const last=previous().at(-1) ?? null;if(await search(last))setPrevious(items=>items.slice(0,-1));}}>Previous</button><button disabled={busy() || !page().next} onClick={async()=>{const old=cursor();if(await search(page().next))setPrevious(items=>[...items,old]);}}>Next</button></div>
      </>}</Show>
    </section></Show>
  </div>;
}

export function Pins(props: {view:()=>ViewState; actions:ChatActions; id:string; open:(row:SearchMatch)=>void}) {
  const [expanded,setExpanded]=createSignal(false);
  const list=()=>props.view().pins_results?.conversation_id===props.id?props.view().pins_results:undefined;
  async function toggle() { if (expanded()) { setExpanded(false);return; } setExpanded(true);await refresh(); }
  async function refresh() { await props.actions.command({type:"list_pins",conversation_id:props.id}); }
  return <div class="message-search"><button type="button" title="Pinned messages" aria-expanded={expanded()?"true":"false"} onClick={toggle}>Pins</button><Show when={expanded()}><section class="search-panel" aria-label="Pinned messages">
    <div class="toolbar"><strong>Pinned messages</strong><button type="button" disabled={props.view().action_busy} onClick={refresh}>Refresh</button><button type="button" aria-label="Close pins" onClick={()=>setExpanded(false)}>×</button></div>
    <Show when={list()} fallback={<p class="muted">{props.view().action_busy?"Loading pinned messages…":"Refresh to see current pinned messages."}</p>}>{page=><div class="search-results"><For each={page().matches} fallback={<p class="muted">No pinned messages.</p>}>{row=><button class="search-result" onClick={()=>{setExpanded(false);props.open(row);}}><strong>{row.author}</strong><span>{row.snippet}</span></button>}</For></div>}</Show>
  </section></Show></div>;
}
