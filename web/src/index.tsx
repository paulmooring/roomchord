import { render } from "@solidjs/web";
import { createSignal, createEffect, For, onCleanup, Show } from "solid-js";
import { api as browserApi, createWasmBridge, HttpError } from "./bridge/wasm";
import { createTauriBridge, nativeApi } from "./bridge/tauri";

import type { ActionKind, CoreBridge, ViewState } from "./bridge/types";
import "./style.css";

import type { ChatActions } from "./workspace/types";
import { AccountStrip } from "./workspace/AccountStrip";
import { createConversationMemory } from "./workspace/ConversationMemory";
import { Workspace } from "./workspace/Workspace";

const isTauri = "__TAURI_INTERNALS__" in window;
const createBridge = isTauri ? createTauriBridge : createWasmBridge;
const api = isTauri ? nativeApi : browserApi;

import type { ChatProps } from "./onboarding/types";
import { NativeApp } from "./onboarding/NativeApp";
import { BrowserApp } from "./onboarding/BrowserApp";
import { InviteEntry } from "./onboarding/InviteEntry";
import { errorText } from "./onboarding/errors";

function Chat(props: ChatProps & { createBridge: () => CoreBridge }) {
  const bridge = props.createBridge();
  const [view, setView] = createSignal<ViewState>();
  const [loadFailed, setLoadFailed] = createSignal(false);
  const unsubscribe = bridge.subscribe(setView);
  let active = true;
  let loading = false;
  function connect(ticket: string) {
    if (loading || !active) return;
    loading = true;
    setLoadFailed(false);
    void bridge.connect(ticket, props.sessionLost).catch(() => {
      if (active) setLoadFailed(true);
    }).finally(() => { loading = false; });
  }
  connect(props.initialTicket);
  onCleanup(() => {
    active = false;
    unsubscribe();
    bridge.disconnect();
  });
  return <Show when={!loadFailed() && view()} fallback={<section>
    <p role="status">{loadFailed() ? "Could not load the chat client." : "Connecting…"}</p>
    <Show when={loadFailed()}><button type="button" onClick={() => connect("")}>Retry connection</button></Show>
    <button type="button" onClick={props.signOut}>Sign out</button>
    <Show when={props.changeInstance}><button type="button" onClick={props.changeInstance}>Change instance</button></Show>
  </section>}>
    {view => <ChatView {...props} bridge={bridge} view={view} />}
  </Show>;
}

function ChatView(props: ChatProps & { bridge: CoreBridge; view: () => ViewState }) {
  const view = props.view;
  const bridge = props.bridge;
  const memory = createConversationMemory();
  createEffect(view, state => memory.reconcile(state));
  onCleanup(memory.clear);
  const [linkFeedback, setLinkFeedback] = createSignal("");
  const [localFeedback, setLocalFeedback] = createSignal("");
  const [reconnecting, setReconnecting] = createSignal(false);
  const sessionKey = () => JSON.stringify([view().account_id, view().generation]);
  const [lastSelectedAccount, setLastSelectedAccount] = createSignal<string>();
  createEffect(() => ({ synchronized: view().synchronized, account: view().account_id, selected: !!view().active_conversation }), state => {
    if (state.synchronized) {
      if (state.selected) setLastSelectedAccount(state.account);
      else if (lastSelectedAccount() !== state.account) setLastSelectedAccount(undefined);
    }
  });
  createEffect(sessionKey, () => { setLocalFeedback(""); setLinkFeedback(""); });
  async function reconnect() {
    setReconnecting(true);
    try { await bridge.reconnect(); }
    catch { setLocalFeedback("Could not reconnect. Try again."); }
    finally { setReconnecting(false); }
  }
  const actions: ChatActions = {
    command: async payload => {
      const session = sessionKey();
      const submitted = await bridge.command(payload);
      if (view().synchronized && session === sessionKey()) setLocalFeedback(submitted ? "" : "Action could not be submitted. Check your input and permissions.");
      return submitted;
    },
    select: bridge.selectConversation,
    openThread: bridge.openThread,
    closeThread: bridge.closeThread,
    setSeenSeq: bridge.setSeenSeq,
    loadOlder: bridge.loadOlder,
    send: async (id, body) => {
      const session = sessionKey();
      const submitted = await bridge.sendMessage(id, body);
      if (view().synchronized && session === sessionKey()) setLocalFeedback(submitted ? "" : "Message could not be submitted. Check your input and permissions.");
      return submitted;
    },
    sendAgain: id => bridge.sendAgain(id, () => window.confirm("Sending again may create a duplicate message. Continue?")),
  };

  return <div class="chat-app">
    <AccountStrip view={view} instance={props.instance} reconnecting={reconnecting} reconnect={reconnect} signOut={props.signOut} changeInstance={props.changeInstance} />
    <InviteEntry token={props.invite} dismiss={props.dismiss} authenticated={view().synchronized} sessionLost={props.sessionLost} accepted={status => setLinkFeedback(status === "pending" ? "Invitation accepted; join request submitted." : "Invitation accepted.")} />
    <Show when={linkFeedback()}><p role="status">{linkFeedback()}</p></Show>
    <Show when={localFeedback() || view().feedback}><p class="action-feedback" role="status">{localFeedback() || view().feedback}</p></Show>
    <Show when={view().synchronized}>
      {props.invitationPrompt}
      <Show when={sessionKey()} keyed>
        {_session => <Workspace view={view} memory={memory} actions={actions} previouslySelected={() => !!view().account_id && view().account_id === lastSelectedAccount()} />}
      </Show>
      <details class="community-details" id="community-management" open>
        <summary>Community membership and invitations</summary>
        {props.nativeInvitation}
        <Incoming sessionLost={props.sessionLost} />
        <button type="button" onClick={() => document.getElementById("navigation-toggle")?.focus()}>Back to conversations</button>
        <Show when={view().community && view().generation + 1} keyed>
          {generation => <Management generation={generation - 1} view={view} action={bridge.action} sessionLost={props.sessionLost} />}
        </Show>
      </details>
    </Show>
  </div>;
}

type Invite = { id: string; kind: string; community_id: string; community_name?: string; created_by_account_id: string; target_account_id: string | null; created_at: string; expires_at: string | null; max_uses: number | null; uses_count: number };

function Incoming(props: { sessionLost: () => void }) {
  const [items, setItems] = createSignal<Invite[]>([]);
  const [busy, setBusy] = createSignal(false);
  const [feedback, setFeedback] = createSignal("");
  let active = true;
  const controller = new AbortController();
  onCleanup(() => { active = false; controller.abort(); });
  async function run(id?: string, operation?: string) {
    if (busy()) return;
    setBusy(true); setFeedback("");
    try {
      if (id && operation) {
        const result = await api<{status: string} | undefined>(`/api/v1/invites/incoming/${id}/${operation}`, "POST", undefined, controller.signal);
        if (active) setFeedback(result?.status === "pending" ? "Invitation accepted; join request submitted." : operation === "decline" ? "Invitation declined" : "Invitation accepted");
      }
      const rows = await api<Invite[]>("/api/v1/invites/incoming", "GET", undefined, controller.signal);
      if (active) setItems(rows);
    } catch (error) {
      if (active) {
        if (error instanceof HttpError && error.status === 401) props.sessionLost();
        else setFeedback(errorText(error));
      }
    } finally { if (active) setBusy(false); }
  }
  void run();
  return <section><h2>Incoming invitations</h2><button disabled={busy()} onClick={() => run()}>Refresh incoming invitations</button>
    <p role="status">{feedback()}</p>
    <ul><For each={items()}>{item => <li>{item.community_name}
      <button disabled={busy()} onClick={() => run(item.id, "accept")}>Accept</button>
      <button disabled={busy()} onClick={() => run(item.id, "decline")}>Decline</button>
    </li>}</For></ul>
  </section>;
}

function Management(props: { generation: number; view: () => ViewState; action: (kind: ActionKind, target?: string, enabled?: boolean) => void; sessionLost: () => void }) {
  const [open, setOpen] = createSignal(false);
  const [items, setItems] = createSignal<Invite[]>([]);
  const [link, setLink] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  const [reviews, setReviews] = createSignal<Record<string, string>>({});
  const generation = props.generation;
  let active = true;
  const controller = new AbortController();
  const current = () => active && props.view().synchronized && props.view().generation === generation;
  const path = () => `/api/v1/communities/${props.view().community?.id}`;
  onCleanup(() => { active = false; controller.abort(); });
  function fail(error: unknown) {
    if (error instanceof HttpError && error.status === 401) props.sessionLost();
    else {
      if (error instanceof HttpError && error.status === 403) { setItems([]); setLink(""); }
      setError(errorText(error));
    }
  }
  async function invites(method = "GET", body?: unknown, id?: string) {
    if (!current() || busy()) return;
    setBusy(true); setError("");
    try {
      if (method !== "GET") {
        setLink("");
        const result = await api<{share_url?: string} | undefined>(path() + "/invites" + (id ? "/" + id : ""), method, body, controller.signal);
        if (!current()) return;
        if (result?.share_url) setLink(result.share_url);
      }
      const rows = await api<Invite[]>(path() + "/invites", "GET", undefined, controller.signal);
      if (current()) setItems(rows);
    } catch (error) { if (current()) fail(error); }
    finally { if (current()) setBusy(false); }
  }
  async function review(id: string, operation: string) {
    if (!current() || reviews()[id] === "Working…") return;
    setReviews(old => ({...old, [id]: "Working…"}));
    try {
      await api(path() + "/join-requests/" + id + "/" + operation, "POST", undefined, controller.signal);
      if (current()) setReviews(old => ({...old, [id]: "Submitted"}));
    } catch (error) {
      if (current()) {
        if (error instanceof HttpError && error.status === 401) props.sessionLost();
        else setReviews(old => ({...old, [id]: errorText(error)}));
      }
    }
  }
  return <section>
    <h2>{props.view().community?.name}</h2>
    <Show when={props.view().settings && props.view().community?.settings.approval_required !== undefined}>
      <label><input type="checkbox" checked={props.view().community?.settings.approval_required} disabled={props.view().action_busy} onChange={e => {
        const value = e.currentTarget.checked;
        e.currentTarget.checked = !!props.view().community?.settings.approval_required;
        props.action("settings", "", value);
      }} /> Approval required</label>
    </Show>
    <Show when={props.view().invite}>
      <button disabled={busy()} onClick={() => { if (open()) { setOpen(false); setLink(""); setItems([]); } else { setOpen(true); void invites(); } }}> {open() ? "Close invitations" : "Manage invitations"}</button>
      <Show when={open()}>
        <form onSubmit={event => {
          event.preventDefault();
          const data = new FormData(event.currentTarget);
          const expiry = String(data.get("expiry"));
          const limit = String(data.get("limit"));
          const never = data.get("never") === "on";
          const body: { kind: string; expires_in?: number; max_uses?: number } = { kind: "link" };
          if (never) body.expires_in = 0;
          else if (expiry) body.expires_in = Number(expiry);
          if (limit) body.max_uses = Number(limit);
          void invites("POST", body);
        }}>
          <label>Expiry in seconds (optional)<input name="expiry" type="number" min="1" max="2147483647" /></label>
          <label><input type="checkbox" name="never" /> Never expires</label>
          <label>Use limit (optional)<input name="limit" type="number" min="1" max="2147483647" /></label>
          <button disabled={busy()}>Create link</button>
        </form>
        <form onSubmit={event => { event.preventDefault(); void invites("POST", {kind: "direct", username: new FormData(event.currentTarget).get("username")}); }}>
          <label>Exact local username<input name="username" required /></label><button disabled={busy()}>Send direct invitation</button>
        </form>
        <Show when={link()}><div><label>New invitation link<input readonly value={link()} /></label>
          <button onClick={() => void navigator.clipboard.writeText(link()).catch(() => { if (current()) setError("Copy failed"); })}>Copy link</button>
          <button onClick={() => setLink("")}>Dismiss link</button></div></Show>
        <button disabled={busy()} onClick={() => invites()}>Refresh invitations</button>
        <p role="status">{error()}</p>
        <ul><For each={items()}>{item => <li><strong>{item.kind === "direct" ? "Direct invitation" : "Link invitation"}</strong>
          <p>{item.uses_count}/{item.max_uses ?? "unlimited"} uses · {item.expires_at ? new Date(item.expires_at).toLocaleString() : "No expiry"}</p>
          <p>Created {new Date(item.created_at).toLocaleString()} by {props.view().roster?.find(member => member.account_id === item.created_by_account_id)?.name ?? item.created_by_account_id}</p>
          <Show when={item.target_account_id}><p>Recipient {props.view().roster?.find(member => member.account_id === item.target_account_id)?.name ?? item.target_account_id}</p></Show>
          <small>{item.id}</small>
          <button disabled={busy()} onClick={() => { if (confirm("Revoke invitation?")) void invites("DELETE", undefined, item.id); }}>Revoke</button>
        </li>}</For></ul>
      </Show>
    </Show>
    <Show when={props.view().review}>
      <h3>Pending join requests</h3>
      <ul><For each={props.view().queue ?? []}>{row => <li>{row.display_name} ({row.username})
        <button disabled={reviews()[row.id] === "Working…" || reviews()[row.id] === "Submitted"} onClick={() => review(row.id, "approve")}>Approve</button>
        <button disabled={reviews()[row.id] === "Working…" || reviews()[row.id] === "Submitted"} onClick={() => review(row.id, "reject")}>Reject</button>
        <span role="status">{reviews()[row.id]}</span>
      </li>}</For></ul>
    </Show>
    <h3>Members</h3>
    <ul><For each={props.view().roster ?? []}>{row => <li>{row.name} — {row.owner ? "Owner" : row.moderator ? "Mod" : "User"}
      <Show when={row.toggle_mod}><button disabled={props.view().action_busy} onClick={() => props.action("mod", row.account_id, !row.moderator)}>{row.moderator ? "Demote Mod" : "Promote to Mod"}</button></Show>
      <Show when={row.remove}><button disabled={props.view().action_busy} onClick={() => { if (confirm("Remove " + row.name + "?")) props.action("remove", row.account_id); }}>Remove</button></Show>
      <Show when={row.transfer}><button disabled={props.view().action_busy} onClick={() => { if (confirm("Transfer ownership to " + row.name + "? You will become Mod + User.")) props.action("transfer", row.account_id); }}>Transfer ownership</button></Show>
    </li>}</For></ul>
    <Show when={props.view().leave}><button disabled={props.view().action_busy} onClick={() => { if (confirm("Leave community?")) props.action("leave"); }}>Leave community</button></Show>
  </section>;
}

const root = document.getElementById("app");
if (root) {
  try {
    const renderChat = (props: ChatProps) => <Chat {...props} createBridge={createBridge} />;
    render(() => isTauri ? <NativeApp chat={renderChat} /> : <BrowserApp chat={renderChat} />, root);
  } catch {
    root.textContent = "Could not load the chat client.";
  }
}
