import { createSignal, For, onCleanup, Show } from "solid-js";
import { HttpError } from "../bridge/wasm";
import { communityApi, communityError, permissionDenied, type Invite } from "./api";

export function IncomingInvitations(props: { sessionLost: () => void; current: () => boolean }) {
  const [items, setItems] = createSignal<Invite[]>([]);
  const [busy, setBusy] = createSignal(false);
  const [loaded, setLoaded] = createSignal(false);
  const [feedback, setFeedback] = createSignal("");
  let running = false;
  let active = true;
  const controller = new AbortController();
  const current = () => active && props.current();
  onCleanup(() => { active = false; controller.abort(); setItems([]); });
  async function run(id?: string, operation?: string) {
    if (running || !current()) return;
    running = true; setBusy(true); setFeedback("");
    try {
      if (id && operation) {
        const result = await communityApi<{status: string} | undefined>(`/api/v1/invites/incoming/${id}/${operation}`, "POST", undefined, controller.signal);
        if (!current()) return;
        setItems(rows => rows.filter(row => row.id !== id));
        setFeedback(result?.status === "pending" ? "Invitation accepted; join request submitted." : operation === "decline" ? "Invitation declined" : "Invitation accepted");
      }
      const rows = await communityApi<Invite[]>("/api/v1/invites/incoming", "GET", undefined, controller.signal);
      if (current()) { setItems(rows); setLoaded(true); }
    } catch (error) {
      if (!current()) return;
      if (permissionDenied(error) || (error instanceof HttpError && error.status === 409)) { setItems([]); setLoaded(false); }
      if (error instanceof HttpError && error.status === 401) props.sessionLost();
      else setFeedback(communityError(error));
    } finally { if (current()) { running = false; setBusy(false); } }
  }
  void run();
  return <section class="admin-card" id="admin-incoming">
    <header><h3>Incoming invitations</h3><button disabled={busy()} onClick={() => void run()}>Refresh incoming invitations</button></header>
    <p role="status">{feedback() || (busy() ? "Checking invitations…" : "")}</p>
    <ul class="admin-list"><For each={items()} keyed={item => item.id}>{item => <li>{item().community_name}
      <div class="toolbar"><button disabled={busy()} onClick={() => void run(item().id, "accept")}>Accept</button>
      <button disabled={busy()} onClick={() => void run(item().id, "decline")}>Decline</button></div>
    </li>}</For></ul>
    <Show when={loaded() && !items().length && !busy()}><p class="muted">No incoming invitations.</p></Show>
  </section>;
}
