import { render } from "@solidjs/web";
import { createSignal, createEffect, For, onCleanup, Show } from "solid-js";
import type { JSX } from "@solidjs/web";
import { api as browserApi, createWasmBridge, HttpError } from "./bridge/wasm";
import { createTauriBridge, getBootstrapState, setInstance, clearInstance, login, register, logout, nativeApi } from "./bridge/tauri";

import type { ActionKind, AuthResult, BootstrapState, CoreBridge, ViewState } from "./bridge/types";
import "./style.css";

import type { ChatActions } from "./workspace/types";
import { AccountStrip } from "./workspace/AccountStrip";
import { Workspace } from "./workspace/Workspace";

const isTauri = "__TAURI_INTERNALS__" in window;
const createBridge = isTauri ? createTauriBridge : createWasmBridge;
const api = isTauri ? nativeApi : browserApi;

type ChatProps = { instance: string; nativeInvitation?: JSX.Element; changeInstance?: () => void; signOut: () => void; sessionLost: () => void; initialTicket: string; invite: () => string | null; dismiss: () => void };

function Chat(props: ChatProps & { createBridge: () => CoreBridge }) {
  const bridge = props.createBridge();
  const [view, setView] = createSignal<ViewState>();
  const [loadFailed, setLoadFailed] = createSignal(false);
  const unsubscribe = bridge.subscribe(setView);
  void bridge.connect(props.initialTicket, props.sessionLost).catch(() => setLoadFailed(true));
  onCleanup(() => {
    unsubscribe();
    bridge.disconnect();
  });
  return <Show when={props.changeInstance && loadFailed() ? undefined : view()} fallback={loadFailed() ? (props.changeInstance ? <section>
    <p role="status">Could not load the chat client.</p>
    <button type="button" onClick={props.signOut}>Sign out</button>
    <button type="button" onClick={props.changeInstance}>Change instance</button>
  </section> : "Could not load the chat client.") : <section role="status">Connecting…</section>}>
    {view => <ChatView {...props} bridge={bridge} view={view} />}
  </Show>;
}

function ChatView(props: ChatProps & { bridge: CoreBridge; view: () => ViewState }) {
  const view = props.view;
  const bridge = props.bridge;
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
      <Show when={sessionKey()} keyed>
        {_session => <Workspace view={view} actions={actions} previouslySelected={() => !!view().account_id && view().account_id === lastSelectedAccount()} />}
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

function errorText(error: unknown) {
  if (error instanceof HttpError) {
    if (error.code === "invalid_invite") return "Invalid invitation";
    if (error.status === 429) return "Too many requests. Try again later.";
    if (error.status === 403) return "Permission denied. Refresh and try again.";
    if (error.status < 500) return "Request rejected. Check the information and try again.";
  }
  return "Request outcome uncertain. Check the current state before trying again.";
}

type Preview = { community_name: string; approval_required: boolean };
type Invite = { id: string; kind: string; community_id: string; community_name?: string; created_by_account_id: string; target_account_id: string | null; created_at: string; expires_at: string | null; max_uses: number | null; uses_count: number };

function InviteEntry(props: { token: () => string | null; dismiss: () => void; authenticated?: boolean; sessionLost?: () => void; previewChanged?: (valid: boolean) => void; invalidated?: boolean; accepted?: (status: string) => void }) {
  const [preview, setPreview] = createSignal<Preview>();
  const currentPreview = () => props.invalidated ? undefined : preview();
  const [error, setError] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  let active = true;
  const controller = new AbortController();
  onCleanup(() => { active = false; controller.abort(); });
  async function load() {
    const token = props.token();
    if (token === null) return;
    setPreview(undefined);
    props.previewChanged?.(false);
    setError("");
    if (!token) { setError("Invalid invitation"); return; }
    setBusy(true);
    try {
      const result = await api<Preview>("/api/v1/invites/" + encodeURIComponent(token), "GET", undefined, controller.signal);
      if (active && token === props.token()) { setPreview(result); props.previewChanged?.(true); }
    } catch (error) {
      if (active && token === props.token()) {
        setError(error instanceof HttpError && (error.code === "invalid_invite" || error.status === 429)
          ? errorText(error) : "Invitation temporarily unavailable. Try again.");
      }
    }
    finally { if (active) setBusy(false); }
  }
  void load();
  async function accept() {
    const token = props.token();
    if (!token || busy()) return;
    setBusy(true);
    try {
      const result = await api<{status: string}>("/api/v1/invites/" + encodeURIComponent(token) + "/accept", "POST", undefined, controller.signal);
      if (active && token === props.token()) { props.accepted?.(result.status); props.dismiss(); }
    } catch (error) {
      if (!active) return;
      if (error instanceof HttpError && error.status === 401) props.sessionLost?.();
      else { setError(errorText(error)); if (error instanceof HttpError && error.code === "invalid_invite") setPreview(undefined); }
    } finally { if (active) setBusy(false); }
  }
  return <Show when={props.token() !== null}>
    <section><h2>Community invitation</h2>
      <Show when={currentPreview()}>{(item) => <p>{item().community_name} — {item().approval_required ? "Approval required" : "Immediate membership"}</p>}</Show>
      <p role="status">{props.invalidated ? "Invalid invitation" : error() || (busy() ? "Checking invitation…" : "")}</p>
      <Show when={props.authenticated && currentPreview()}><button disabled={busy()} onClick={accept}>Accept invitation</button></Show>
      <Show when={!currentPreview()}><button disabled={busy()} onClick={load}>Refresh invitation</button></Show>
      <button disabled={busy()} onClick={props.dismiss}>Dismiss invitation</button>
    </section>
  </Show>;
}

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

function invitePath(): string | null {
  if (location.pathname === "/invite") return "";
  if (!location.pathname.startsWith("/invite/")) return null;
  const segment = location.pathname.slice("/invite/".length);
  try { const decoded = decodeURIComponent(segment); return /^[A-Za-z0-9_-]+$/.test(decoded) ? decoded : ""; }
  catch { return ""; }
}

function App() {
  const [signedIn, setSignedIn] = createSignal(false);
  let ticket = "";
  const [checking, setChecking] = createSignal(true);
  const [error, setError] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const [mode, setMode] = createSignal<"login" | "signup" | "invite">("login");
  const [token, setToken] = createSignal(invitePath());
  const [valid, setValid] = createSignal(false);
  const [invalidated, setInvalidated] = createSignal(false);
  function takeTicket() { const initial = ticket; ticket = ""; return initial; }
  function dismiss() { setToken(null); setValid(false); setInvalidated(false); setMode("login"); history.replaceState(null, "", "/"); }
  function sessionLost() { ticket = ""; setSignedIn(false); setChecking(false); setError("Sign in to continue"); }
  async function bootstrap() {
    setChecking(true); setError("");
    try { ticket = (await api<{ticket: string}>("/api/v1/auth/connect-ticket", "POST")).ticket; setSignedIn(true); }
    catch (error) {
      if (!(error instanceof HttpError && error.status === 401)) { setError(errorText(error)); return; }
    }
    setChecking(false);
  }
  void bootstrap();
  async function signOut() {
    ticket = ""; setSignedIn(false); dismiss(); setChecking(true);
    try { await api("/api/v1/auth/logout", "POST"); setChecking(false); }
    catch (error) { setError(errorText(error)); }
  }
  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (busy()) return;
    const data = new FormData(event.currentTarget as HTMLFormElement);
    const intent = mode();
    if (intent === "invite" && (!valid() || !token())) return;
    const body = {username: data.get("username"), password: data.get("password"), device_label: "Browser",
      ...(intent === "invite" ? {invite_token: token()} : intent === "signup" ? {signup_code: data.get("signup_code")} : {})};
    setBusy(true); setError("");
    try {
      await api("/api/v1/auth/" + (intent === "login" ? "login" : "register"), "POST", body);
      if (intent === "invite") dismiss();
      await bootstrap();
    } catch (error) {
      if (intent === "invite" && error instanceof HttpError && error.code === "invalid_invite") {
        setInvalidated(true);
        setValid(false);
        setError("");
      } else setError(errorText(error));
    } finally { setBusy(false); }
  }
  return <Show when={signedIn()} fallback={
    <Show when={!checking()} fallback={<><p role="status">{error() || "Checking session…"}</p><Show when={error()}><button onClick={bootstrap}>Retry session check</button></Show></>}>
      <InviteEntry token={token} dismiss={dismiss} invalidated={invalidated()} previewChanged={valid => { setValid(valid); setInvalidated(false); }} />
      <h1>Squelch</h1>
      <button disabled={busy()} onClick={() => setMode("login")}>Sign in</button>
      <button disabled={busy()} onClick={() => setMode("signup")}>Register with signup code</button>
      <Show when={valid()}><button disabled={busy()} onClick={() => setMode("invite")}>Register with invitation</button></Show>
      <h2>{mode() === "login" ? "Sign in" : mode() === "invite" ? "Register with invitation" : "Register with signup code"}</h2>
      <form onSubmit={submit}>
        <label for="username">Username</label><input id="username" name="username" required autocomplete="username" />
        <label for="password">Password</label><input id="password" name="password" type="password" required autocomplete={mode() === "login" ? "current-password" : "new-password"} />
        <Show when={mode() === "signup"}><label>Signup code<input name="signup_code" required /></label></Show>
        <button type="submit" disabled={busy() || (mode() === "invite" && !valid())}>{mode() === "login" ? "Connect" : "Register"}</button>
        <p role="status">{error()}</p>
      </form>
    </Show>
  }>
    <Chat instance={location.origin} createBridge={createBridge} initialTicket={takeTicket()} signOut={signOut} sessionLost={sessionLost} invite={token} dismiss={dismiss} />
  </Show>;
}

function pastedInviteToken(input: string, instance: string): string {
  const value = input.trim();
  if (/^[A-Za-z0-9_-]+$/.test(value)) return value;
  const url = new URL(value, instance);
  if (url.origin !== instance || !url.pathname.startsWith("/invite/")) throw new Error("Invalid invitation for this instance.");
  const token = decodeURIComponent(url.pathname.slice("/invite/".length));
  if (!/^[A-Za-z0-9_-]+$/.test(token)) throw new Error("Invalid invitation.");
  return token;
}

function nativeAuthError(result: AuthResult): string {
  if (result.code === "missing_token") return "The server did not return a session. Try signing in again.";
  if (result.code === "invalid_credentials") return "Invalid username or password.";
  if (result.code && result.code !== "request_failed") return result.code.replaceAll("_", " ");
  return "Authentication failed. Try again.";
}

function NativeApp() {
  const [state, setState] = createSignal<BootstrapState>();
  const [status, setStatus] = createSignal("Checking session…");
  const [busy, setBusy] = createSignal(false);
  const [mode, setMode] = createSignal<"login" | "signup" | "invite">("login");
  const [ready, setReady] = createSignal(false);
  async function bootstrap() {
    setBusy(true);
    try {
      const next = await getBootstrapState();
      setState(next);
      setReady(next.has_token);
      setStatus("");
    } catch { setStatus("Could not load the desktop client."); }
    finally { setBusy(false); }
  }
  void bootstrap();

  async function sessionLost() {
    setReady(false);
    setMode("login");
    setStatus("Sign in to continue");
    setBusy(true);
    try { setState(await getBootstrapState()); }
    catch { setStatus("Sign in to continue. Could not refresh session state."); }
    finally { setBusy(false); }
  }

  async function signOut() {
    if (busy()) return;
    setBusy(true);
    try { await logout(); await sessionLost(); }
    catch {
      await sessionLost();
      setStatus("Could not confirm sign out with the server.");
    } finally { setBusy(false); }
  }

  async function connectInstance(event: SubmitEvent) {
    event.preventDefault();
    if (busy()) return;
    const url = String(new FormData(event.currentTarget as HTMLFormElement).get("instance_url")).trim();
    setBusy(true);
    setStatus("");
    try {
      const next = await setInstance(url);
      setState(next);
      setReady(next.has_token);
      setMode("login");
    } catch { setStatus("Invalid instance URL or instance unreachable. Check the address and try again."); }
    finally { setBusy(false); }
  }

  async function changeInstance() {
    if (busy()) return;
    setBusy(true);
    setStatus("");
    try {
      setState(await clearInstance());
      setReady(false);
      setMode("login");
    } catch { setStatus("Could not clear the instance configuration."); }
    finally { setBusy(false); }
  }

  async function acceptInvite(event: SubmitEvent) {
    event.preventDefault();
    if (busy()) return;
    const form = event.currentTarget as HTMLFormElement;
    let token: string;
    try { token = pastedInviteToken(String(new FormData(form).get("invite_token")), state()!.instance_url!); }
    catch { setStatus("Invalid invitation for this instance."); return; }
    setBusy(true);
    setStatus("");
    try {
      const result = await api<{status: string}>("/api/v1/invites/" + encodeURIComponent(token) + "/accept", "POST");
      form.reset();
      setStatus(result.status === "pending" ? "Invitation accepted; join request submitted." : "Invitation accepted.");
      setReady(true);
    } catch (error) {
      if (error instanceof HttpError && error.status === 401) await sessionLost();
      else setStatus(errorText(error));
    } finally { setBusy(false); }
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (busy()) return;
    const data = new FormData(event.currentTarget as HTMLFormElement);
    const credentials = { username: String(data.get("username")), password: String(data.get("password")) };
    setBusy(true);
    setStatus("");
    try {
      let result: AuthResult;
      if (mode() === "login") result = await login(credentials);
      else if (mode() === "signup") result = await register({ ...credentials, signup_code: String(data.get("signup_code")).trim() });
      else {
        let invite_token: string;
        try { invite_token = pastedInviteToken(String(data.get("invite_token")), state()!.instance_url!); }
        catch { setStatus("Invalid invitation for this instance."); return; }
        result = await register({ ...credentials, invite_token });
      }
      if (!result.ok) { setStatus(nativeAuthError(result)); return; }
      const next = await getBootstrapState();
      setState(next);
      setReady(next.has_token);
      if (!next.has_token) setStatus("Could not load the session. Sign in again.");
    } catch { setStatus("Authentication could not be completed. Try again."); }
    finally { setBusy(false); }
  }

  return <>
    <Show when={state()?.instance_url?.startsWith("http://")}><p role="status">Loopback HTTP allows saving the instance and signing in, but realtime chat requires HTTPS. Change to an HTTPS instance to use chat.</p></Show>
    <Show when={state()?.ephemeral}><p role="status">System keyring unavailable. Credentials are kept in memory only for this session.</p></Show>
    <Show when={ready()} fallback={
      <Show when={state()} fallback={<><p role="status">{status()}</p><button disabled={busy()} onClick={bootstrap}>Retry session check</button></>}>
        <Show when={state()?.instance_url} fallback={
          <section>
            <h1>Connect to an instance</h1>
            <form onSubmit={connectInstance}>
              <label>Instance URL<input name="instance_url" type="url" placeholder="https://chat.example.com" required /></label>
              <button disabled={busy()} type="submit">Connect</button>
            </form>
          </section>
        }>
          <section>
            <h1>{mode() === "login" ? "Sign in" : "Register"}</h1>
            <p>{state()?.instance_url}</p>
            <button disabled={busy()} onClick={changeInstance}>Change instance</button>
            <button disabled={busy()} onClick={() => { setMode("login"); setStatus(""); }}>Sign in</button>
            <button disabled={busy()} onClick={() => { setMode("signup"); setStatus(""); }}>Register with signup code</button>
            <button disabled={busy()} onClick={() => { setMode("invite"); setStatus(""); }}>Register with invitation</button>
            <form onSubmit={submit}>
              <label>Username<input name="username" required autocomplete="username" /></label>
              <label>Password<input name="password" type="password" required autocomplete={mode() === "login" ? "current-password" : "new-password"} /></label>
              <Show when={mode() === "signup"}><label>Signup code<input name="signup_code" required /></label></Show>
              <Show when={mode() === "invite"}><label>Invitation URL or token<input name="invite_token" required /></label></Show>
              <button disabled={busy()} type="submit">{mode() === "login" ? "Sign in" : "Register"}{state()?.ephemeral ? " (memory only)" : ""}</button>
            </form>
          </section>
        </Show>
        <p role="status">{status()}</p>
      </Show>
    }>
      <Chat instance={state()?.instance_url ?? ""} nativeInvitation={<section>
        <form onSubmit={acceptInvite}>
          <label>Invitation URL or token<input name="invite_token" required /></label>
          <button disabled={busy()} type="submit">Accept invitation</button>
        </form>
        <p role="status">{status()}</p>
      </section>} createBridge={createBridge} initialTicket="" changeInstance={changeInstance} signOut={signOut} sessionLost={sessionLost} invite={() => null} dismiss={() => {}} />
    </Show>
  </>;
}

const root = document.getElementById("app");
if (root) {
  try {
    render(isTauri ? NativeApp : App, root);
  } catch {
    root.textContent = "Could not load the chat client.";
  }
}
