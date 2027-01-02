import { createSignal, For, onCleanup, Show } from "solid-js";
import { ConfirmAction } from "../components/primitives";
import type { ViewState } from "../bridge/types";
import { HttpError } from "../bridge/wasm";
import { communityApi, communityError, permissionDenied, type Invite } from "./api";

export function InvitationManager(props: { view: () => ViewState; current: () => boolean; sessionLost: () => void; instance: string }) {
  const communityId = props.view().community!.id;
  const path = `/api/v1/communities/${communityId}/invites`;
  const [items, setItems] = createSignal<Invite[]>([]);
  const [link, setLink] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const [loaded, setLoaded] = createSignal(false);
  const [status, setStatus] = createSignal("");
  const [never, setNever] = createSignal(false);
  const [editor, setEditor] = createSignal<"link" | "direct">();
  let editorDialog: HTMLDialogElement | undefined;
  let editorTrigger: HTMLButtonElement | undefined;
  function closeEditor() { editorDialog?.close(); setEditor(undefined); editorTrigger?.focus({preventScroll:true}); }
  let linkInput!: HTMLInputElement;
  let active = true;
  let running = false;
  const controller = new AbortController();
  const current = () => active && props.current() && !!props.view().invite && props.view().community?.id === communityId;
  onCleanup(() => { editorDialog?.close(); active = false; controller.abort(); setItems([]); setLink(""); });
  function fail(error: unknown) {
    if (!current()) return;
    if (permissionDenied(error)) { setItems([]); setLink(""); setLoaded(false); }
    if (error instanceof HttpError && error.status === 401) props.sessionLost();
    else setStatus(communityError(error));
  }
  async function run(method = "GET", body?: unknown, id?: string) {
    if (!current() || running) return false;
    running = true; setBusy(true); setStatus("");
    try {
      if (method !== "GET") {
        setLink("");
        const result = await communityApi<{share_url?: string} | undefined>(path + (id ? "/" + id : ""), method, body, controller.signal);
        if (!current()) return false;
        if (result?.share_url) {
          // The one-time link must be for the currently configured instance.
          try {
            const url = new URL(result.share_url);
            if (url.origin === props.instance && /^\/invite\/[A-Za-z0-9_-]+$/.test(url.pathname) && !url.username && !url.password && !url.search && !url.hash) setLink(result.share_url);
            else setStatus("The instance returned an unexpected invitation URL.");
          } catch { setStatus("The instance returned an invalid invitation URL."); }
        } else setStatus(method === "DELETE" ? "Invitation revoked." : "Direct invitation sent.");
      }
      const rows = await communityApi<Invite[]>(path, "GET", undefined, controller.signal);
      if (current()) { setItems(rows); setLoaded(true); }
      return current();
    } catch (error) { fail(error); return false; }
    finally { if (current()) { running = false; setBusy(false); } }
  }
  function createLink(event: SubmitEvent) {
    event.preventDefault();
    if (running || !current()) return;
    const data = new FormData(event.currentTarget as HTMLFormElement);
    const expiry = data.get("expiry");
    const limit = data.get("limit");
    const body: { kind: string; expires_in?: number; max_uses?: number } = { kind: "link" };
    if (never()) body.expires_in = 0;
    else if (expiry) body.expires_in = Number(expiry);
    if (limit) body.max_uses = Number(limit);
    void run("POST", body).then(ok => { if (ok && current()) closeEditor(); });
  }
  function direct(event: SubmitEvent) {
    event.preventDefault();
    if (running || !current()) return;
    const form = event.currentTarget as HTMLFormElement;
    const username = String(new FormData(form).get("username")).trim();
    if (!username) return;
    void run("POST", {kind: "direct", username}).then(ok => { if (ok && current()) { form.reset(); closeEditor(); } });
  }
  async function copy() {
    const value = link();
    if (!current() || !value) return;
    try {
      await navigator.clipboard.writeText(value);
      if (current() && link() === value) setStatus("Invitation copied.");
    } catch {
      if (current() && link() === value) {
        linkInput?.focus(); linkInput?.select();
        setStatus("Clipboard unavailable. Select the link and copy it manually.");
      }
    }
  }
  const accountName = (id: string) => props.view().roster?.find(member => member.account_id === id)?.name
    ?? props.view().users.find(user => user.account_id === id)?.display_name ?? id;
  void run();
  return <section class="admin-card" id="admin-invitations">
    <header><h3>Invitations</h3><button disabled={busy()} onClick={() => void run()}>Refresh invitations</button></header>
    <p>Invite people to {props.view().community?.name}. {props.view().community?.settings.approval_required ? "Membership requires approval." : "Invited people join immediately."}</p>
    <div class="toolbar"><button class="primary-action" disabled={busy()} onClick={event=>{editorTrigger=event.currentTarget;setNever(false);setEditor("link");}}>Create link</button>
      <button disabled={busy()} onClick={event=>{editorTrigger=event.currentTarget;setEditor("direct");}}>Direct invite</button></div>
    <Show when={editor()} keyed>{kind=><dialog class="modal settings-editor" aria-label={kind==="link"?"Create invitation link":"Direct invitation"} ref={element=>{editorDialog=element;queueMicrotask(()=>{if(element.isConnected&&current()){element.showModal();element.querySelector("input")?.focus();}});}} onCancel={event=>{event.preventDefault();if(!busy())closeEditor();}}>
      <h2>{kind==="link"?"Create invitation link":"Direct invitation"}</h2>
      <Show when={kind==="link"} fallback={<form onSubmit={direct}>
        <label>Exact local username<input name="username" required disabled={busy()}/></label>
        <small class="muted">Send a single-use invitation to an exact local account.</small>
        <div class="toolbar"><button type="button" disabled={busy()} onClick={closeEditor}>Cancel</button><button class="primary-action" disabled={busy()}>Send direct invitation</button></div>
      </form>}>
      <form onSubmit={createLink}>
        <label>Expiry in seconds (optional)<input name="expiry" type="number" min="1" max="2147483647" disabled={never() || busy()}/></label>
        <label><input type="checkbox" name="never" checked={never()} disabled={busy()} onChange={e=>setNever(e.currentTarget.checked)}/> Never expires</label>
        <label>Use limit (optional)<input name="limit" type="number" min="1" max="2147483647" disabled={busy()}/></label>
        <small class="muted">Default expiry is seven days. Leave the use limit empty for unlimited uses.</small>
        <div class="toolbar"><button type="button" disabled={busy()} onClick={closeEditor}>Cancel</button><button class="primary-action" disabled={busy()}>Create link</button></div>
      </form>
      </Show>
      <p role="status">{status() || (busy() ? "Updating invitations…" : "")}</p>
    </dialog>}</Show>
    <Show when={link()}><div class="invitation-secret"><p>Copy this link now. It is shown only once.</p>
      <label>New invitation link<input ref={linkInput} readonly value={link()}/></label>
      <div class="toolbar"><button onClick={()=>void copy()}>Copy link</button><button onClick={()=>setLink("")}>Dismiss link</button></div>
    </div></Show>
    <p role="status">{status() || (busy() ? "Updating invitations…" : "")}</p>
    <h4>Active invitations</h4>
    <ul class="admin-list"><For each={items()} keyed={item=>item.id}>{item=><li>
      <div><strong>{item().kind === "direct" ? "Direct invitation" : "Link invitation"}</strong>
        <p>{item().uses_count}/{item().max_uses ?? "unlimited"} uses · {item().expires_at ? new Date(item().expires_at!).toLocaleString() : "No expiry"}</p>
        <small>Created by {accountName(item().created_by_account_id)}{item().target_account_id ? " · Recipient " + accountName(item().target_account_id!) : ""}</small>
      </div>
      <ConfirmAction title="Revoke invitation?" description={`Revoke this ${item().kind} invitation created by ${accountName(item().created_by_account_id)}. The unused invitation will no longer be valid.`} label="Revoke" disabled={busy() || !current()} confirm={()=>run("DELETE",undefined,item().id)}/>
    </li>}</For></ul>
    <Show when={loaded() && !items().length && !busy()}><p class="muted">No active invitations.</p></Show>
  </section>;
}
