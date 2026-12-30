import { render } from "@solidjs/web";
import { createSignal, For, onCleanup, Show } from "solid-js";
import init, { BrowserClient } from "./generated/chat_core.js";
import "./style.css";

type ActionKind = "settings" | "mod" | "remove" | "leave" | "transfer";
type Member = {
  account_id: string;
  name: string;
  owner: boolean;
  moderator: boolean;
  toggle_mod: boolean;
  remove: boolean;
  transfer: boolean;
};
type Request = { id: string; username: string; display_name: string };
type View = {
  synchronized: boolean;
  generation: number;
  state: "connecting" | "member" | "pending" | "rejected" | "lobby";
  account_id?: string;
  community?: { id: string; name: string; settings: { approval_required?: boolean } };
  owner?: boolean;
  settings?: boolean;
  leave?: boolean;
  invite?: boolean;
  review?: boolean;
  roster?: Member[];
  queue?: Request[];
  feedback: string;
  action_busy: boolean;
  channel: string;
  conversation_id: string | null;
  messages: { id: string; author: string; body: string }[];
  ready: boolean;
  deliveries: { id: string; body: string; status: string }[];
  error: string;
};

const FRAME_CAP = 512 * 1024;

interface Connection {
  readonly closed: boolean;
  send(frame: string, handedOff: () => void, permitted: () => boolean): void;
  close(): void;
}

function withDeadline<T>(promise: Promise<T>, ms: number): Promise<T> {
  let timer: number;
  return Promise.race([
    promise,
    new Promise<never>((_, reject) => {
      timer = window.setTimeout(() => reject(new Error("Transport deadline exceeded")), ms);
    }),
  ]).finally(() => clearTimeout(timer));
}

function encodeFrame(frame: string): Uint8Array<ArrayBuffer> {
  const payload = new TextEncoder().encode(frame);
  if (!payload.length || payload.length > FRAME_CAP) throw new Error("Invalid frame length");
  const bytes = new Uint8Array(4 + payload.length);
  new DataView(bytes.buffer).setUint32(0, payload.length);
  bytes.set(payload, 4);
  return bytes;
}

async function readFrames(stream: ReadableStream<Uint8Array>, receive: (frame: string) => void, single: boolean) {
  const reader = stream.getReader();
  let chunk: Uint8Array = new Uint8Array(0);
  let offset = 0;
  async function exact(length: number): Promise<Uint8Array | undefined> {
    const bytes = new Uint8Array(length);
    let filled = 0;
    while (filled < length) {
      if (offset === chunk.length) {
        const next = await reader.read();
        if (next.done) {
          if (filled === 0) return undefined;
          throw new Error("Incomplete frame");
        }
        chunk = next.value;
        offset = 0;
      }
      const count = Math.min(length - filled, chunk.length - offset);
      bytes.set(chunk.subarray(offset, offset + count), filled);
      filled += count;
      offset += count;
    }
    return bytes;
  }
  try {
    do {
      const prefix = await exact(4);
      if (!prefix) throw new Error("Stream closed");
      const length = new DataView(prefix.buffer).getUint32(0);
      if (!length || length > FRAME_CAP) throw new Error("Invalid frame length");
      const bytes = await exact(length);
      if (!bytes) throw new Error("Incomplete frame");
      const frame = new TextDecoder("utf-8", { fatal: true }).decode(bytes);
      if (single && await exact(1)) throw new Error("Trailing response data");
      receive(frame);
    } while (!single);
  } finally {
    reader.releaseLock();
  }
}

function openWt(url: URL, receive: (frame: string) => void, ended: () => void) {
  const session = new WebTransport(url.href);
  let closed = false;
  let hello = true;
  let queue = Promise.resolve();
  const close = () => {
    if (closed) return;
    closed = true;
    session.close();
    ended();
  };
  // Observe rejection even if the ready promise is still pending.
  void session.closed.then(close, close);
  const connection: Connection = {
    get closed() { return closed; },
    send(frame, handedOff, permitted) {
      const control = hello;
      hello = false;
      queue = queue.then(async () => {
        if (closed || !permitted()) return;
        const stream = await withDeadline(session.createBidirectionalStream(), 2000);
        if (closed || !permitted()) {
          void stream.writable.abort().catch(() => {});
          void stream.readable.cancel().catch(() => {});
          return;
        }
        const writer = stream.writable.getWriter();
        const bytes = encodeFrame(frame);
        const write = writer.write(bytes);
        handedOff(); // Write was initiated; a later failure may be an uncertain delivery.
        await withDeadline(write, 2000);
        if (!control) await withDeadline(writer.close(), 2000);
        writer.releaseLock();
        if (closed) return;
        if (control) {
          // Leave the hello stream's send side open for the session lifetime.
          void readFrames(stream.readable, receive, false).catch(close);
        } else {
          await readFrames(stream.readable, receive, true);
        }
      }).catch(close);
    },
    close,
  };
  return { connection, ready: session.ready };
}

function pingId(): string {
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  let timestamp = Date.now();
  for (let i = 5; i >= 0; i--) {
    bytes[i] = timestamp % 256;
    timestamp = Math.floor(timestamp / 256);
  }
  bytes[6] = (bytes[6] & 15) | 0x70;
  bytes[8] = (bytes[8] & 63) | 0x80;
  const hex = Array.from(bytes, byte => byte.toString(16).padStart(2, "0")).join("");
  return [hex.slice(0, 8), hex.slice(8, 12), hex.slice(12, 16), hex.slice(16, 20), hex.slice(20)].join("-");
}

function openWs(url: URL, receive: (frame: string) => void, ended: () => void) {
  url.protocol = url.protocol === "https:" ? "wss:" : "ws:";
  const socket = new WebSocket(url);
  let lastInbound = performance.now();
  let ping: { id: string; deadline: number } | undefined;
  let closed = false;
  const close = () => {
    if (closed) return;
    closed = true;
    clearInterval(timer);
    socket.close();
    ended();
  };
  const ready = new Promise<void>((resolve, reject) => {
    socket.onopen = () => { lastInbound = performance.now(); resolve(); };
    socket.onclose = () => { reject(new Error("WebSocket closed")); close(); };
    socket.onerror = () => { reject(new Error("WebSocket failed")); close(); };
  });
  socket.onmessage = ({ data }) => {
    if (closed) return;
    if (typeof data !== "string") { close(); return; }
    lastInbound = performance.now();
    try {
      const message = JSON.parse(data);
      if (message.type === "pong" && message.request_id === ping?.id) ping = undefined;
      receive(data);
    } catch { close(); }
  };
  const timer = window.setInterval(() => {
    if (socket.readyState !== WebSocket.OPEN) return;
    const now = performance.now();
    if (ping) {
      if (now >= ping.deadline) close();
    } else if (now - lastInbound >= 35000) {
      const id = pingId();
      ping = { id, deadline: now + 10000 };
      try { socket.send(JSON.stringify({ type: "ping", request_id: id })); }
      catch { close(); }
    }
  }, 1000);
  const connection: Connection = {
    get closed() { return closed; },
    send(frame, handedOff, permitted) {
      if (closed || !permitted()) return;
      try {
        socket.send(frame);
        handedOff();
      } catch { close(); }
    },
    close,
  };
  return { connection, ready };
}

function Chat(props: { signOut: () => void; sessionLost: () => void; initialTicket: string; invite: () => string | null; dismiss: () => void }) {
  const core = new BrowserClient();
  const [view, setView] = createSignal<View>(JSON.parse(core.view()));
  const [draft, setDraft] = createSignal("");
  const [linkFeedback, setLinkFeedback] = createSignal("");
  let socket: Connection | undefined;
  let connecting: Connection | undefined;
  let wtCooldownUntil = 0;
  let retry: number | undefined;
  let stopped = false;
  const controller = new AbortController();
  let retryDelay = 500;
  let initialTicket = props.initialTicket;
  let draftScope: string | null = null;

  function refresh(): View {
    const next: View = JSON.parse(core.view());
    if (next.synchronized && draftScope !== next.conversation_id) {
      draftScope = next.conversation_id;
      setDraft("");
    }
    setView(next);
    return next;
  }

  function handOff(connection: Connection, frame: string) {
    connection.send(frame, () => {
      if (stopped || socket !== connection) return;
      core.handed_off(frame, performance.now(), Date.now());
      refresh();
    }, () => !stopped && socket === connection && core.can_hand_off(frame, performance.now(), Date.now()));
  }

  async function connect() {
    try {
      let ticket = initialTicket;
      initialTicket = "";
      if (!ticket) {
        try { ticket = (await api<{ticket: string}>("/api/v1/auth/connect-ticket", "POST", undefined, controller.signal)).ticket; }
        catch (error) {
          if (error instanceof HttpError && error.status === 401) { props.sessionLost(); return; }
          throw error;
        }
      }
      if (stopped) return;
      const url = new URL("/chat", location.href);

      async function establish(useWt: boolean) {
        let connection: Connection;
        const receive = (data: string) => {
          if (stopped || socket !== connection) return;
          const responses = JSON.parse(core.receive(data, performance.now(), Date.now()));
          if (core.take_session_lost()) { props.sessionLost(); return; }
          if (refresh().synchronized) retryDelay = 500;
          if (core.take_reconnect()) connection.close();
          else for (const response of responses) handOff(connection, JSON.stringify(response));
        };
        const ended = () => {
          if (stopped || socket !== connection) return;
          socket = undefined;
          core.disconnected();
          refresh();
          scheduleReconnect();
        };
        const opened = useWt ? openWt(url, receive, ended) : openWs(url, receive, ended);
        connection = opened.connection;
        connecting = connection;
        try {
          await withDeadline(opened.ready, useWt ? 3000 : 10000);
          if (stopped || connecting !== connection) { connection.close(); return; }
          if (connection.closed) throw new Error("Transport closed during establishment");
          connecting = undefined;
          socket = connection;
          handOff(connection, core.open(ticket));
        } catch (error) {
          connecting = undefined;
          connection.close();
          throw error;
        }
      }

      if (url.protocol === "https:" && isSecureContext && typeof WebTransport === "function"
          && performance.now() >= wtCooldownUntil) {
        try {
          await establish(true);
          return;
        } catch (error) {
          if (stopped) return;
          // Browsers can obscure QUIC certificate errors. HTTPS ticket fetch
          // and WSS each enforce browser TLS verification independently.
          if (error instanceof DOMException && error.name === "SecurityError") throw error;
          wtCooldownUntil = performance.now() + 10 * 60 * 1000;
        }
      }
      await establish(false);
    } catch {
      if (!stopped) scheduleReconnect();
    }
  }

  function scheduleReconnect() {
    retry = window.setTimeout(connect, retryDelay * (0.8 + Math.random() * 0.4));
    retryDelay = Math.min(30000, retryDelay * 2);
  }

  function sendAgain(id: string) {
    if (!socket || !window.confirm("Sending again may create a duplicate message. Continue?")) return;
    const request = core.send_again(id, performance.now(), Date.now());
    if (request) handOff(socket, request);
    refresh();
  }

  function submit(event: SubmitEvent) {
    event.preventDefault();
    if (!socket) return;
    const request = core.send(draft(), performance.now(), Date.now());
    if (request) {
      setDraft("");
      handOff(socket, request);
      refresh();
    }
  }

  function action(kind: ActionKind, target = "", enabled = false) {
    if (!socket) return;
    const frame = core.action(kind, target, enabled);
    if (frame) handOff(socket, frame);
    refresh();
  }

  connect();
  const timer = window.setInterval(() => {
    const requests = JSON.parse(core.tick(performance.now(), Date.now()));
    if (socket) {
      for (const request of requests) handOff(socket, JSON.stringify(request));
    }
    refresh();
  }, 1000);
  onCleanup(() => {
    stopped = true;
    controller.abort();
    clearTimeout(retry);
    clearInterval(timer);
    connecting?.close();
    socket?.close();
    core.free();
  });

  return (
    <>
      <header>
        <h1>{view().channel ? `# ${view().channel}` : "Chat"}</h1>
        <button type="button" onClick={props.signOut}>Sign out</button>
      </header>
      <p role="status">{view().error || (view().synchronized ? "Connected" : "Connecting…")}</p>
      <InviteEntry token={props.invite} dismiss={props.dismiss} authenticated={view().synchronized} sessionLost={props.sessionLost} accepted={status => setLinkFeedback(status === "pending" ? "Invitation accepted; join request submitted." : "Invitation accepted.")} />
      <p role="status">{linkFeedback()}</p>
      <Show when={view().synchronized}><Incoming sessionLost={props.sessionLost} /></Show>
      <Show when={view().state === "pending"}><h2>Waiting for approval</h2></Show>
      <Show when={view().state === "rejected"}><h2>Join request rejected</h2></Show>
      <Show when={view().state === "lobby"}><h2>Community lobby</h2><p>Accept an invitation to join a community.</p></Show>
      <p role="status">{view().feedback}</p>
      <Show when={view().synchronized && view().community && view().generation + 1} keyed>
        {generation => <Management generation={generation - 1} view={view} action={action} sessionLost={props.sessionLost} />}
      </Show>
      <Show when={view().ready}>
      <ol aria-label="Message history" role="log">
        <For each={view().messages}>
          {(message) => (
            <li><strong>{message.author}</strong><p>{message.body}</p></li>
          )}
        </For>
      </ol>
      <ul aria-label="Delivery status">
        <For each={view().deliveries}>{(delivery) =>
          <li>{delivery.body} — {delivery.status}
            <Show when={delivery.status === "Delivery unknown"}>
              <button type="button" disabled={!view().ready} onClick={() => sendAgain(delivery.id)}>Send again</button>
            </Show>
          </li>
        }</For>
      </ul>
      <form onSubmit={submit}>
        <label for="message">Message</label>
        <textarea id="message" value={draft()} onInput={(event) => setDraft(event.currentTarget.value)} />
        <button type="submit" disabled={!view().ready || !draft().trim()}>
          Send
        </button>
      </form>
      </Show>
    </>
  );
}

class HttpError extends Error {
  constructor(readonly status: number, readonly code: string) { super("Request failed"); }
}

async function api<T = unknown>(path: string, method = "GET", body?: unknown, signal?: AbortSignal): Promise<T> {
  const response = await fetch(path, {
    method, signal, credentials: "same-origin", referrerPolicy: "no-referrer",
    headers: { "X-Roomchord-Client": "web", ...(body === undefined ? {} : { "Content-Type": "application/json" }) },
    ...(body === undefined ? {} : { body: JSON.stringify(body) }),
  });
  if (!response.ok) {
    const error = await response.json().catch(() => ({}));
    throw new HttpError(response.status, error.code ?? "");
  }
  return response.status === 204 ? undefined as T : response.json();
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

function Management(props: { generation: number; view: () => View; action: (kind: ActionKind, target?: string, enabled?: boolean) => void; sessionLost: () => void }) {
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
      <h1>Local chat</h1>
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
    <Chat initialTicket={takeTicket()} signOut={signOut} sessionLost={sessionLost} invite={token} dismiss={dismiss} />
  </Show>;
}

const root = document.getElementById("app");
if (root) {
  try {
    await init();
    render(App, root);
  } catch {
    root.textContent = "Could not load the chat client.";
  }
}
