import { createSignal, For, Show } from "solid-js";
import emojiUrl from "emojibase-data/en/compact.json?url";

export interface Emoji { unicode: string; label: string; hexcode: string; tags?: string[]; order?: number; skins?: Emoji[] }
let emojiData: Promise<Emoji[]> | undefined;
export function loadEmoji() {
  return emojiData ??= fetch(emojiUrl).then(response => { if (!response.ok) throw Error("Could not load emoji"); return response.json() as Promise<Emoji[]>; }).then(items => items.sort((a,b)=>(a.order??Infinity)-(b.order??Infinity))).catch(error => {
    emojiData = undefined;
    throw error;
  });
}

const formats = [
  { label: "Bold", symbol: "B", before: "**", after: "**", class: "bold" },
  { label: "Italic", symbol: "I", before: "_", after: "_", class: "italic" },
  { label: "Strikethrough", symbol: "S", before: "~~", after: "~~", class: "strike" },
  { label: "Inline code", symbol: "<>", before: "`", after: "`", class: "mono" },
  { label: "Code block", symbol: "{ }", before: "```\n", after: "\n```", class: "mono" },
];

export function ComposerTools(props: {
  disabled: boolean;
  wrap: (before: string, after: string) => void;
  insert: (text: string) => void;
  rememberSelection: () => void;
  restoreFocus: () => void;
}) {
  const [picker, setPicker] = createSignal(false);
  const [emoji, setEmoji] = createSignal<Emoji[]>();
  const [failure, setFailure] = createSignal(false);
  const [search, setSearch] = createSignal("");
  const [page, setPage] = createSignal(1);
  const results = () => {
    const query = search().trim().toLowerCase();
    const items=emoji() ?? [];
    return query ? items.flatMap(item=>[item,...(item.skins??[])]).filter(item=>item.label.toLowerCase().includes(query) || item.unicode.includes(query) || item.tags?.some(tag=>tag.includes(query))) : items;
  };
  let opener!: HTMLButtonElement;
  function openPicker() {
    if (picker()) { setPicker(false); opener.focus(); return; }
    props.rememberSelection(); setPicker(true); setSearch(""); setPage(1); setFailure(false);
    void loadEmoji().then(setEmoji, () => setFailure(true));
  }
  function closePicker() { setPicker(false); props.restoreFocus(); }
  return <div class="composer-tools" role="toolbar" aria-label="Message formatting">
    <For each={formats}>{format => <button class={"format-button " + format.class} type="button" title={format.label} aria-label={format.label} disabled={props.disabled}
      onPointerDown={event => event.preventDefault()} onClick={() => props.wrap(format.before, format.after)}>{format.symbol}</button>}</For>
    <span class="format-divider" aria-hidden="true" />
    <button class="format-button" type="button" ref={opener} aria-label="Insert emoji" title="Insert emoji" aria-expanded={picker() ? "true" : "false"} disabled={props.disabled} onPointerDown={event => event.preventDefault()} onClick={openPicker}>☺</button>
    <Show when={picker()}>
      <div class="emoji-picker" role="dialog" aria-label="Choose emoji" onKeyDown={event => { if (event.key === "Escape") { event.stopPropagation(); closePicker(); } }}>
        <input aria-label="Search emoji" type="search" placeholder="Search emoji" value={search()} ref={element => queueMicrotask(() => element.isConnected && element.focus())} onInput={event => { setSearch(event.currentTarget.value); setPage(1); }}/>
        <Show when={failure()}><p role="status">Could not load emoji.</p><button type="button" onClick={() => { setFailure(false); void loadEmoji().then(setEmoji, () => setFailure(true)); }}>Retry</button></Show>
        <Show when={!emoji() && !failure()}><p role="status">Loading emoji…</p></Show>
        <Show when={emoji()}>
          <div class="emoji-grid"><For each={results().slice(0, page() * 96)} keyed={item => item.hexcode}>{item => <button type="button" title={item().label} aria-label={item().label} onClick={() => { props.insert(item().unicode); setPicker(false); }}>{item().unicode}</button>}</For></div>
          <Show when={!results().length}><p role="status">No matching emoji.</p></Show>
          <Show when={results().length > page() * 96}><button type="button" onClick={() => setPage(value => value + 1)}>Show more emoji</button></Show>
        </Show>
        <button type="button" onClick={closePicker}>Close emoji</button>
      </div>
    </Show>
  </div>;
}
