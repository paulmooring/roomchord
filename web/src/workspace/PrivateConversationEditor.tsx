import { createEffect, createMemo, createSignal, For, onCleanup, Show } from "solid-js";
import type { Command, Conversation, ViewState } from "../bridge/types";
import type { Editor } from "./types";

export function PrivateConversationEditor(props: {
  editor: Editor; view: () => ViewState; group: () => Conversation | undefined; command: Command; close: () => void;
}) {
  const kind = props.editor.kind;
  const title = kind === "dm" ? "New DM / Group DM" : kind === "add" ? "Add member" : "Rename group DM";
  const [search, setSearch] = createSignal("");
  const [selected, setSelected] = createSignal<string[]>([]);
  const [exact, setExact] = createSignal("");
  const [groupMode, setGroupMode] = createSignal(false);
  const [name, setName] = createSignal(props.group()?.name ?? "");
  const [error, setError] = createSignal("");
  const [submitting, setSubmitting] = createSignal(false);
  const cap = () => props.view().group_dm_max_participants ?? 16;
  const known = createMemo(() => props.view().users.filter(user => user.account_id !== props.view().account_id &&
    !(kind === "add" && props.group()?.participants.some(member => member.account_id === user.account_id))));
  const filtered = () => known().filter(user => user.display_name.toLowerCase().includes(search().trim().toLowerCase()));
  const accounts = () => selected().filter(id => known().some(user => user.account_id === id));
  const usernames = () => exact().split(/\r?\n/).map(value => value.trim()).filter(Boolean);
  const count = () => accounts().length + usernames().length;
  const group = () => groupMode() || count() > 1 || !!name().trim();
  const total = () => (kind === "add" ? props.group()?.participants.length ?? 0 : 1) + count();
  const full = () => kind === "add" && (props.group()?.participants.length ?? 0) >= cap();
  const busy = () => submitting() || props.view().action_busy;
  let running = false;
  let alive = true;
  let previousOutcome: string | undefined;
  let expectedKind = "";
  let dialog!: HTMLDialogElement;
  const trigger = document.activeElement as HTMLElement | null;
  onCleanup(() => {
    alive = false;
    if (trigger?.isConnected) trigger.focus({preventScroll:true});
  });
  function finish() { running = false; setSubmitting(false); }
  createEffect(() => props.view().command_outcome, outcome => {
    if (!running || !outcome || outcome.request_id === previousOutcome || outcome.kind !== expectedKind) return;
    finish();
    if (outcome.ok) props.close();
    else setError(outcome.message);
  });
  createEffect(() => props.view().feedback, feedback => {
    if (running && (feedback === "Action outcome unknown" || feedback === "Action was not sent")) {
      finish(); setError(feedback);
    }
  });
  function toggle(id: string) {
    if (kind === "add") setSelected(previous => previous.includes(id) ? [] : [id]);
    else setSelected(previous => previous.includes(id) ? previous.filter(value => value !== id) : [...previous, id]);
  }
  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (running || busy() || !props.view().synchronized) return;
    setError("");
    let payload: Parameters<Command>[0];
    if (kind === "rename") {
      expectedKind = "group_dm_updated";
      payload = {type:"update_group_dm", conversation_id:props.editor.id, name:name().trim() || null};
    } else {
      const names = usernames();
      const normalized = names.map(value => value.toLowerCase());
      if (normalized.some(value => !/^[a-z0-9_.-]{3,32}$/.test(value))) { setError("Use exact local usernames of 3–32 letters, numbers, dots, dashes or underscores."); return; }
      if (normalized.includes(props.view().username?.toLowerCase() ?? "")) { setError("Choose another account. You are already included."); return; }
      if (new Set(normalized).size !== names.length) { setError("Remove duplicate usernames."); return; }
      if (!count() || (kind === "add" && count() !== 1)) { setError(kind === "add" ? "Choose exactly one new member." : "Choose at least one recipient."); return; }
      if ((kind === "add" || group()) && total() > cap()) { setError("This group would exceed the participant limit."); return; }
      const members = [...accounts().map(account_id => ({account_id})), ...names.map(username => ({username}))];
      if (kind === "add") {
        expectedKind = "group_dm_member_added";
        payload = {type:"add_group_dm_member",conversation_id:props.editor.id,...members[0]};
      } else if (group()) {
        expectedKind = "group_dm_created";
        payload = {type:"create_group_dm",name:name().trim() || null,members};
      } else {
        expectedKind = "dm_ready";
        payload = {type:"create_dm",...(accounts().length ? {target_account_id:accounts()[0]} : {username:names[0]})};
      }
    }
    previousOutcome = props.view().command_outcome?.request_id;
    running = true; setSubmitting(true);
    try {
      if (!await props.command(payload) && alive) { finish(); setError("Action could not be submitted. Check your connection and permissions."); }
    } catch { if (alive) { finish(); setError("Action could not be submitted. Try again."); } }
  }
  return <dialog class="modal recipient-dialog" aria-label={title} ref={element => {
    dialog = element; queueMicrotask(() => { if (dialog.isConnected) { dialog.showModal(); dialog.querySelector<HTMLInputElement>("input")?.focus(); } });
  }} onCancel={event => {event.preventDefault(); props.close();}}>
    <header><h2>{title}</h2><button type="button" onClick={props.close}>Close</button></header>
    <form onSubmit={submit}>
      <div class="recipient-fields">
      <Show when={kind !== "rename"}>
        <label>Search known accounts<input value={search()} onInput={event=>setSearch(event.currentTarget.value)} disabled={busy() || full()} placeholder="Filter people you know"/></label>
        <div class="recipient-list" role="group" aria-label="Known accounts">
          <For each={filtered()} keyed={user=>user.account_id}>{user=>
            <label class="recipient-option"><input type="checkbox" checked={accounts().includes(user().account_id)} disabled={busy() || full()}
              onChange={()=>toggle(user().account_id)}/><span class="message-avatar" aria-hidden="true">{user().display_name.slice(0,2).toUpperCase()}</span>{user().display_name}</label>
          }</For>
          <Show when={!filtered().length}><p class="muted">No known accounts match.</p></Show>
        </div>
        <Show when={accounts().length}><p class="recipient-selection">{accounts().map(id=>known().find(user=>user.account_id===id)?.display_name).join(", ")}</p></Show>
        <label>{kind === "add" ? "Exact username" : "Exact usernames (one per line)"}<textarea rows={kind === "add" ? 1 : 3} value={exact()} disabled={busy() || full()} onInput={event=>setExact(event.currentTarget.value)}/></label>
        <small class="muted">An exact local username can reach someone outside your known accounts.</small>
        <Show when={kind === "dm"}>
          <label><input type="checkbox" checked={groupMode()} disabled={busy()} onChange={event=>setGroupMode(event.currentTarget.checked)}/> Create group DM</label>
        </Show>
      </Show>
      <Show when={kind === "rename" || kind === "dm"}><label>Group name (optional)<input maxlength="64" value={name()} disabled={busy()} onInput={event=>setName(event.currentTarget.value)}/></label></Show>
      </div>
      <div class="recipient-footer">
      <Show when={error()}><p role="alert">{error()}</p></Show>
      <Show when={submitting()}><p role="status">{props.view().feedback || "Waiting for the server…"}</p></Show>
      <div class="recipient-submit">
        <Show when={kind === "add" || (kind === "dm" && group())}><p class={total() > cap() ? "danger" : "muted"} role="status">{total()} / {cap()} participants (including you)<Show when={full()}> · Group is full</Show></p></Show>
        <button class="primary-action" disabled={busy() || full() || (kind !== "rename" && !count())}>{kind === "rename" ? "Save name" : kind === "add" ? "Add member" : group() ? "Create group DM" : "Open direct message"}</button>
      </div>
      </div>
    </form>
  </dialog>;
}
