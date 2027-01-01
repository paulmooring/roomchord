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
  categories: Category[];
  uncategorized_channels: Conversation[];
  dms: Conversation[];
  group_dms: Conversation[];
  active_conversation: Pane | null;
  active_thread: ThreadPane | null;
  users: Participant[];
  can_manage_channels: boolean;
  roles: { id: string; name: string; system_kind?: string; community_id: string }[];
  role_scopes: { role_id: string; scope_type: string; scope_id: string; permissions: string[] }[];
  error: string;
};

type Participant = { account_id: string; display_name: string };
type Category = {
  id: string; name: string; position: number; access_mode: string; can_manage: boolean; channels: Conversation[];
};
type Conversation = {
  id: string; kind: "channel" | "dm" | "group_dm" | "thread"; name: string | null;
  label: string; category_id?: string | null; position: number; access_mode?: string;
  participants: Participant[]; archived: boolean; can_send: boolean; can_manage: boolean;
  read_seq: number; unread_count: number; has_unread: boolean; has_unread_threads: boolean;
};
type Message = {
  message_id: string; seq: number; author_display_name: string; body: string;
  edited: boolean; deleted_at: string | null; deleted: boolean; can_edit: boolean; can_delete: boolean;
  can_start_thread: boolean; thread: { id: string; name: string; reply_count: number; archived: boolean; unread_count: number; has_unread: boolean } | null;
};
type Pane = Conversation & {
  messages: Message[]; pending: { id: string; body: string; status: string }[];
};
type ThreadPane = Pane & {
  parent_archived: boolean; can_archive: boolean;
  parent_message_preview: { body: string; deleted_at: string | null; deleted: boolean } | null;
};
type Command = (payload: { type: string; [key: string]: unknown }) => boolean;
type ChatActions = {
  command: Command;
  select: (id: string) => void;
  openThread: (id: string) => void;
  closeThread: () => void;
  setSeenSeq: (id: string, seq: number) => void;
  loadOlder: (id: string) => void;
  send: (id: string, body: string) => boolean;
  sendAgain: (id: string) => void;
};
type Editor = { kind: "category" | "channel" | "scope" | "dm" | "rename" | "add"; id?: string; scopeType?: "category" | "channel" };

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

async function readFrames(stream: ReadableStream<Uint8Array>, receive: (frame: string) => void, single: boolean, status = false) {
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
    let received = false;
    do {
      const prefix = await exact(4);
      if (!prefix) {
        if (status && received) return;
        throw new Error("Stream closed");
      }
      const length = new DataView(prefix.buffer).getUint32(0);
      if (!length || length > FRAME_CAP) throw new Error("Invalid frame length");
      const bytes = await exact(length);
      if (!bytes) throw new Error("Incomplete frame");
      const frame = new TextDecoder("utf-8", { fatal: true }).decode(bytes);
      if (single && await exact(1)) throw new Error("Trailing response data");
      if (status && JSON.parse(frame).type !== "request_status") {
        if (received || await exact(1)) throw new Error("Trailing response data");
        receive(frame);
        return;
      }
      receive(frame);
      received = true;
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
          const status = JSON.parse(frame).type === "request_status";
          await readFrames(stream.readable, receive, !status, status);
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
  const [view, setView] = createSignal<View>(core.view() as View);
  const [linkFeedback, setLinkFeedback] = createSignal("");
  const [localFeedback, setLocalFeedback] = createSignal("");
  let socket: Connection | undefined;
  let connecting: Connection | undefined;
  let wtCooldownUntil = 0;
  let retry: number | undefined;
  let stopped = false;
  const controller = new AbortController();
  let retryDelay = 500;
  let initialTicket = props.initialTicket;

  function refresh(): View {
    const next: View = core.view() as View;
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

  function dispatch(frame: string | undefined): boolean {
    if (frame && socket) handOff(socket, frame);
    refresh();
    return !!frame;
  }

  function flushReads() {
    if (socket) {
      for (const request of JSON.parse(core.flush_pending_reads())) {
        handOff(socket, JSON.stringify(request));
      }
    }
  }

  function navigate(frame?: string) {
    flushReads();
    dispatch(frame);
  }

  const readTimers = new Map<string, number>();
  const actions: ChatActions = {
    command: payload => {
      const submitted = !!socket && dispatch(core.command(JSON.stringify(payload), performance.now(), Date.now()));
      setLocalFeedback(submitted ? "" : "Action could not be submitted. Check your input and permissions.");
      return submitted;
    },
    select: id => { navigate(core.select_conversation(id)); },
    openThread: id => { navigate(core.open_thread(id)); },
    closeThread: () => { core.close_thread(); navigate(); },
    setSeenSeq: (id, seq) => {
      core.set_seen_seq(id, BigInt(seq), performance.now());
      clearTimeout(readTimers.get(id));
      readTimers.set(id, window.setTimeout(() => {
        readTimers.delete(id);
        tick();
      }, 500));
      refresh();
    },
    loadOlder: id => { dispatch(core.load_older(id)); },
    send: (id, body) => {
      const submitted = !!socket && dispatch(core.send_to(id, body, performance.now(), Date.now()));
      setLocalFeedback(submitted ? "" : "Message could not be submitted. Check your input and permissions.");
      return submitted;
    },
    sendAgain,
  };

  function action(kind: ActionKind, target = "", enabled = false) {
    if (!socket) return;
    const frame = core.action(kind, target, enabled);
    if (frame) handOff(socket, frame);
    refresh();
  }

  connect();
  function tick() {
    const requests = JSON.parse(core.tick(performance.now(), Date.now()));
    if (socket) {
      for (const request of requests) handOff(socket, JSON.stringify(request));
    }
    refresh();
  }
  const timer = window.setInterval(tick, 250);
  onCleanup(() => {
    for (const readTimer of readTimers.values()) clearTimeout(readTimer);
    stopped = true;
    controller.abort();
    clearTimeout(retry);
    clearInterval(timer);
    connecting?.close();
    socket?.close();
    core.free();
  });

  return <div class="chat-app">
    <header class="app-header">
      <h1>Roomchord</h1>
      <p role="status">{view().error || (view().synchronized ? "Connected" : "Connecting…")}</p>
      <button type="button" onClick={props.signOut}>Sign out</button>
    </header>
    <InviteEntry token={props.invite} dismiss={props.dismiss} authenticated={view().synchronized} sessionLost={props.sessionLost} accepted={status => setLinkFeedback(status === "pending" ? "Invitation accepted; join request submitted." : "Invitation accepted.")} />
    <Show when={linkFeedback()}><p role="status">{linkFeedback()}</p></Show>
    <Show when={localFeedback() || view().feedback}><p class="action-feedback" role="status">{localFeedback() || view().feedback}</p></Show>
    <Show when={view().synchronized}>
      <Workspace view={view} actions={actions} />
      <details class="community-details" open>
        <summary>Community membership and invitations</summary>
        <Incoming sessionLost={props.sessionLost} />
        <Show when={view().state === "pending"}><h2>Waiting for approval</h2></Show>
        <Show when={view().state === "rejected"}><h2>Join request rejected</h2></Show>
        <Show when={view().state === "lobby"}><h2>Community lobby</h2><p>Accept an invitation to join a community.</p></Show>
        <Show when={view().community && view().generation + 1} keyed>
          {generation => <Management generation={generation - 1} view={view} action={action} sessionLost={props.sessionLost} />}
        </Show>
      </details>
    </Show>
  </div>;
}

function UnreadCount(props: { count: number; hasUnread: boolean }) {
  return <Show when={props.hasUnread}>
    <span class="unread-badge unread-count" aria-label={`${props.count} unread messages`}>{props.count}</span>
  </Show>;
}

function UnreadThreads(props: { unread: boolean }) {
  return <Show when={props.unread}>
    <span class="unread-thread-dot" title="Unread threads" aria-label="Unread threads" />
  </Show>;
}

function Workspace(props: { view: () => View; actions: ChatActions }) {
  const [editor, setEditor] = createSignal<Editor>();
  const view = props.view;
  const actions = props.actions;
  const channels = () => [...view().uncategorized_channels, ...view().categories.flatMap(category => category.channels)];
  const busy = () => view().action_busy;
  const edit = (kind: Editor["kind"], id?: string, scopeType?: Editor["scopeType"]) => setEditor({ kind, id, scopeType });
  function select(id: string) { setEditor(undefined); actions.select(id); }
  function channelRow(channel: () => Conversation) {
    return <div class="nav-row">
      <button class={channel().has_unread ? "nav-item unread" : "nav-item"} aria-current={view().active_conversation?.id === channel().id ? "page" : undefined} onClick={() => select(channel().id)}>
        # {channel().name} <UnreadCount count={channel().unread_count} hasUnread={channel().has_unread} />
        <UnreadThreads unread={channel().has_unread_threads} />
        <Show when={channel().archived}><span class="badge">Archived</span></Show>
      </button>
      <Show when={channel().can_manage}>
        <button class="compact" disabled={busy()} onClick={() => edit("channel", channel().id)}>Edit</button>
        <button class="compact" disabled={busy()} onClick={() => edit("scope", channel().id, "channel")}>Roles</button>
      </Show>
    </div>;
  }
  return <div class={view().active_thread ? "chat-workspace has-thread" : "chat-workspace"}>
    <aside class="sidebar" aria-label="Conversations">
      <Show when={view().community} fallback={<h2>Communities</h2>}>
        <h2>{view().community?.name}</h2>
        <Show when={view().can_manage_channels}>
          <div class="toolbar">
            <button disabled={busy()} onClick={() => edit("category")}>New category</button>
            <button disabled={busy()} onClick={() => edit("channel")}>New channel</button>
          </div>
        </Show>
        <nav aria-label="Channels">
          <For each={view().categories} keyed={category => category.id}>{category => <div class="category">
            <div class="category-heading"><h3>{category().name}</h3>
              <Show when={category().can_manage}>
                <button class="compact" disabled={busy()} onClick={() => edit("category", category().id)}>Edit</button>
                <button class="compact" disabled={busy()} onClick={() => edit("scope", category().id, "category")}>Roles</button>
              </Show>
            </div>
            <For each={category().channels} keyed={channel => channel.id}>{channelRow}</For>
          </div>}</For>
          <Show when={view().uncategorized_channels.length}>
            <h3>Uncategorized</h3>
            <For each={view().uncategorized_channels} keyed={channel => channel.id}>{channelRow}</For>
          </Show>
          <Show when={!channels().length}><p class="muted">No visible channels.</p></Show>
        </nav>
      </Show>
      <nav class="direct-messages" aria-label="Direct Messages">
        <h2>Direct Messages</h2>
        <button disabled={busy()} onClick={() => edit("dm")}>New DM / Group DM</button>
        <For each={[...view().dms, ...view().group_dms]} keyed={dm => dm.id}>{dm =>
          <button class={dm().has_unread ? "nav-item unread" : "nav-item"} aria-current={view().active_conversation?.id === dm().id ? "page" : undefined} onClick={() => select(dm().id)}>{dm().label} <UnreadCount count={dm().unread_count} hasUnread={dm().has_unread} />
            <UnreadThreads unread={dm().has_unread_threads} />
          </button>
        }</For>
      </nav>
    </aside>
    <Show when={view().active_conversation?.id} keyed fallback={<div class="empty-pane"><h2>No conversation selected</h2><p>Choose a channel or direct message, or start a new DM.</p></div>}>
      {id => <MessagePane pane={() => view().active_conversation!} id={id} actions={actions} busy={busy} edit={edit} />}
    </Show>
    <Show when={view().active_thread?.id} keyed>
      {id => <MessagePane pane={() => view().active_thread!} id={id} actions={actions} busy={busy} edit={edit} thread={() => view().active_thread!} />}
    </Show>
    <Show when={editor()} keyed>{item => {
      const category = () => view().categories.find(category => category.id === item.id);
      const channel = () => channels().find(channel => channel.id === item.id);
      const group = () => view().group_dms.find(group => group.id === item.id);
      const allowed = () => item.kind === "dm" || ((item.kind === "rename" || item.kind === "add") ? !!group() :
        (!item.id ? view().can_manage_channels : !!(item.scopeType === "category" || item.kind === "category" ? category()?.can_manage : channel()?.can_manage)));
      return <Show when={allowed()}>
        <ConversationEditor editor={item} view={view} category={category()} channel={channel()} group={group()} command={actions.command} close={() => setEditor(undefined)} />
      </Show>;
    }}</Show>
  </div>;
}

function MessagePane(props: { pane: () => Pane; id: string; actions: ChatActions; busy: () => boolean; edit: (kind: Editor["kind"], id?: string) => void; thread?: () => ThreadPane }) {
  const pane = props.pane;
  const [draft, setDraft] = createSignal("");
  let timeline: HTMLDivElement;
  function reportSeen() {
    if (!timeline?.isConnected || timeline.clientHeight === 0) return;
    const row = timeline.querySelector("ol > .message-row:last-child");
    if (!row) return;
    const rect = row.getBoundingClientRect();
    const clip = timeline.getBoundingClientRect();
    const viewport = window.visualViewport;
    const top = viewport?.offsetTop ?? 0;
    const left = viewport?.offsetLeft ?? 0;
    const visibleTop = Math.max(top, clip.top);
    const visibleBottom = Math.min(top + (viewport?.height ?? document.documentElement.clientHeight), clip.bottom);
    const visibleLeft = Math.max(left, clip.left);
    const visibleRight = Math.min(left + (viewport?.width ?? document.documentElement.clientWidth), clip.right);
    if (visibleTop >= visibleBottom || visibleLeft >= visibleRight ||
        rect.right <= visibleLeft || rect.left >= visibleRight ||
        rect.top >= visibleBottom || rect.bottom <= visibleTop ||
        rect.bottom > visibleBottom + 1) return;
    if (document.querySelector("dialog[open]")) {
      const x = (Math.max(rect.left, visibleLeft) + Math.min(rect.right, visibleRight)) / 2;
      const y = (Math.max(rect.top, visibleTop) + Math.min(rect.bottom, visibleBottom)) / 2;
      if (document.elementFromPoint(x, y)?.closest(".message-row") !== row) return;
    }
    const latest = pane().messages.at(-1)?.seq;
    if (latest !== undefined && latest > pane().read_seq) props.actions.setSeenSeq(props.id, latest);
  }
  const observer = new ResizeObserver(reportSeen);
  // The editor removes its dialog from the DOM when dismissed, which need not
  // dispatch a close or focusin event on the document.
  let dialogOpen = !!document.querySelector("dialog[open]");
  const dialogObserver = new MutationObserver(() => {
    const open = !!document.querySelector("dialog[open]");
    if (dialogOpen && !open) reportSeen();
    dialogOpen = open;
  });
  dialogObserver.observe(document.body, { subtree: true, childList: true, attributes: true, attributeFilter: ["open"] });
  window.addEventListener("scroll", reportSeen, true);
  window.addEventListener("resize", reportSeen);
  const viewport = window.visualViewport;
  viewport?.addEventListener("scroll", reportSeen);
  viewport?.addEventListener("resize", reportSeen);
  onCleanup(() => {
    observer.disconnect();
    dialogObserver.disconnect();
    window.removeEventListener("scroll", reportSeen, true);
    window.removeEventListener("resize", reportSeen);
    viewport?.removeEventListener("scroll", reportSeen);
    viewport?.removeEventListener("resize", reportSeen);
  });
  const blocked = () => pane().archived || props.thread?.().parent_archived || !pane().can_send;
  const reason = () => props.thread?.().parent_archived ? "Parent conversation is archived." : pane().archived ? "This conversation is archived." : "You do not have permission to send messages.";
  const command = props.actions.command;
  return <div class={props.thread ? "message-pane thread-pane" : "message-pane"}>
    <header class="pane-header">
      <div><h2>{pane().kind === "channel" ? `# ${pane().name}` : pane().label}</h2>
        <Show when={pane().archived}><span class="badge">Archived</span></Show>
        <Show when={pane().kind === "dm" || pane().kind === "group_dm"}>
          <p class="muted members">Members: {pane().participants.map(member => member.display_name).join(", ")}</p>
        </Show>
      </div>
      <Show when={pane().kind === "group_dm"}>
        <div class="toolbar">
          <button disabled={props.busy()} onClick={() => props.edit("rename", props.id)}>Rename</button>
          <button disabled={props.busy()} onClick={() => props.edit("add", props.id)}>Add member</button>
          <button disabled={props.busy()} onClick={() => { if (confirm("Leave this group DM?")) command({ type: "leave_group_dm", conversation_id: props.id }); }}>Leave</button>
        </div>
      </Show>
      <Show when={props.thread}>
        <div class="toolbar">
          <Show when={props.thread?.().can_archive}>
            <button disabled={props.busy()} onClick={() => command({ type: "archive_thread", conversation_id: props.id, archived: !pane().archived })}>{pane().archived ? "Unarchive" : "Archive"}</button>
          </Show>
          <button onClick={props.actions.closeThread}>Close thread</button>
        </div>
      </Show>
    </header>
    <Show when={props.thread}>
      <div class="parent-preview"><strong>Parent message</strong>
        <p class={!props.thread?.().parent_message_preview || props.thread?.().parent_message_preview?.deleted_at ? "muted" : ""}>
          {props.thread?.().parent_message_preview?.deleted_at ? "Message deleted" : props.thread?.().parent_message_preview?.body ?? "Parent message unavailable"}
        </p>
      </div>
    </Show>
    <div class="timeline" ref={element => { timeline = element; observer.observe(element); }} onScroll={reportSeen}>
      <button class="compact" onClick={() => props.actions.loadOlder(props.id)}>Load older messages</button>
      <ol ref={element => observer.observe(element)} aria-label={props.thread ? "Thread message history" : "Message history"} role="log">
        <For each={pane().messages} keyed={message => message.message_id}>{message => <MessageRow message={message} conversationId={props.id} actions={props.actions} busy={props.busy} />}</For>
      </ol>
      <Show when={!pane().messages.length}><p class="muted">No messages yet.</p></Show>
      <ul class="deliveries" aria-label="Delivery status">
        <For each={pane().pending}>{delivery => <li>{delivery.body} — {delivery.status}
          <Show when={delivery.status === "Delivery unknown"}><button disabled={blocked()} onClick={() => props.actions.sendAgain(delivery.id)}>Send again</button></Show>
        </li>}</For>
      </ul>
    </div>
    <form class="composer" onSubmit={event => {
      event.preventDefault();
      if (props.actions.send(props.id, draft())) setDraft("");
    }}>
      <Show when={blocked()}><p class="notice" role="status">{reason()}</p></Show>
      <label for={props.thread ? "thread-message" : "message"}>{props.thread ? "Thread message" : "Message"}</label>
      <textarea id={props.thread ? "thread-message" : "message"} value={draft()} disabled={blocked()} onInput={event => setDraft(event.currentTarget.value)} />
      <button type="submit" disabled={blocked() || !draft().trim()}>Send</button>
    </form>
  </div>;
}

function MessageRow(props: { message: () => Message; conversationId: string; actions: ChatActions; busy: () => boolean }) {
  const message = props.message;
  const [editing, setEditing] = createSignal(false);
  const [body, setBody] = createSignal("");
  const command = props.actions.command;
  const target = () => ({ conversation_id: props.conversationId, message_id: message().message_id });
  return <li class="message-row">
    <strong>{message().author_display_name}</strong> <Show when={message().edited}><small class="muted">(edited)</small></Show>
    <Show when={editing() && message().can_edit} fallback={<p class={message().deleted_at ? "tombstone" : ""}>{message().deleted_at ? "Message deleted" : message().body}</p>}>
      <form onSubmit={event => {
        event.preventDefault();
        if (command({ type: "edit_message", ...target(), body: body() })) setEditing(false);
      }}>
        <textarea aria-label="Edit message" value={body()} onInput={event => setBody(event.currentTarget.value)} />
        <div class="toolbar"><button disabled={props.busy() || !body().trim()}>Save edit</button><button type="button" onClick={() => setEditing(false)}>Cancel</button></div>
      </form>
    </Show>
    <div class="toolbar message-actions">
      <Show when={message().can_edit && !editing()}><button disabled={props.busy()} onClick={() => { setBody(message().body ?? ""); setEditing(true); }}>Edit</button></Show>
      <Show when={message().can_delete}><button disabled={props.busy()} onClick={() => { if (confirm("Delete this message?")) command({ type: "delete_message", ...target() }); }}>Delete</button></Show>
      <Show when={message().thread}>
        <button class={message().thread?.has_unread ? "thread-chip unread" : "thread-chip"} title={message().thread?.name} onClick={() => props.actions.openThread(message().thread!.id)}>{message().thread?.reply_count} replies <UnreadCount count={message().thread?.unread_count ?? 0} hasUnread={message().thread?.has_unread ?? false} /> <Show when={message().thread?.archived}><span class="badge">Archived</span></Show></button>
      </Show>
      <Show when={message().can_start_thread}><button disabled={props.busy()} onClick={() => {
        const name = prompt("Thread name");
        if (name?.trim()) command({ type: "create_thread", parent_conversation_id: props.conversationId, parent_message_id: message().message_id, name: name.trim() });
      }}>Start thread</button></Show>
    </div>
  </li>;
}


const CHANNEL_PERMISSIONS = ["view_channel", "send_messages", "moderate_messages", "manage_channels"] as const;

function ConversationEditor(props: {
  editor: Editor; view: () => View; category?: Category; channel?: Conversation; group?: Conversation;
  command: Command; close: () => void;
}) {
  const item = props.editor;
  const view = props.view;
  const initialChannel = props.channel;
  const initialGroup = props.group;
  const initial = item.kind === "category" ? props.category : initialChannel;
  const [error, setError] = createSignal("");
  const [groupMode, setGroupMode] = createSignal(false);
  const [roleId, setRoleId] = createSignal("");
  const roles = () => view().roles.filter(role => role.system_kind !== "owner" && role.community_id === view().community?.id);
  const busy = () => view().action_busy;
  const isChannel = item.kind === "channel";
  const title = item.kind === "dm" ? "New DM / Group DM" : item.kind === "scope" ? "Role permissions" : item.kind === "rename" ? "Rename group DM" : item.kind === "add" ? "Add member" : `${item.id ? "Edit" : "New"} ${item.kind}`;
  function submit(payload: Parameters<Command>[0]) {
    if (props.command(payload)) props.close();
    else setError("Action could not be submitted. Check your input and permissions.");
  }
  function save(event: SubmitEvent) {
    event.preventDefault();
    const data = new FormData(event.currentTarget as HTMLFormElement);
    const fields = { name: String(data.get("name")).trim(), position: Number(data.get("position")), access_mode: data.get("access_mode") };
    if (isChannel) {
      const channel = { ...fields, category_id: data.get("category_id") || null };
      submit(item.id ? { type: "update_channel", conversation_id: item.id, ...channel, archived: data.has("archived") } : { type: "create_channel", community_id: view().community?.id, ...channel });
    } else {
      submit(item.id ? { type: "update_category", category_id: item.id, ...fields } : { type: "create_category", community_id: view().community?.id, ...fields });
    }
  }
  function saveMembers(event: SubmitEvent) {
    event.preventDefault();
    const data = new FormData(event.currentTarget as HTMLFormElement);
    const accounts = data.getAll("account_id").map(String).filter(Boolean);
    const usernames = String(data.get("usernames") ?? "").split(/\r?\n/).map(name => name.trim()).filter(Boolean);
    const members = [...accounts.map(account_id => ({ account_id })), ...usernames.map(username => ({ username }))];
    if (!members.length || (item.kind === "add" && members.length !== 1)) {
      setError(item.kind === "add" ? "Choose one account or enter one exact username." : "Choose at least one recipient.");
      return;
    }
    if (item.kind === "add") submit({ type: "add_group_dm_member", conversation_id: item.id, ...members[0] });
    else if (members.length > 1 || groupMode() || String(data.get("name") ?? "").trim()) submit({ type: "create_group_dm", name: String(data.get("name") ?? "").trim() || null, members });
    else submit({ type: "create_dm", ...(accounts.length ? { target_account_id: accounts[0] } : { username: usernames[0] }) });
  }
  return <dialog class="modal" aria-label={title} ref={element => queueMicrotask(() => { if (element.isConnected) element.showModal(); })} onCancel={event => { event.preventDefault(); props.close(); }}>
      <header><h2>{title}</h2><button type="button" onClick={props.close}>Close</button></header>
      <Show when={item.kind === "category" || item.kind === "channel"}>
        <form onSubmit={save}>
          <label>Name<input name="name" required value={initial?.name ?? ""} /></label>
          <label>Position<input name="position" type="number" step="1" required value={initial?.position ?? 0} /></label>
          <label>Access mode<select name="access_mode" value={initial?.access_mode ?? "community"}><option value="community">Community</option><option value="scoped">Scoped</option></select></label>
          <Show when={isChannel}>
            <label>Category<select name="category_id" value={initialChannel?.category_id ?? ""}>
              <option value="">Uncategorized</option>
              <For each={view().categories} keyed={category => category.id}>{category => <option value={category().id}>{category().name}</option>}</For>
            </select></label>
            <Show when={item.id}><label><input name="archived" type="checkbox" checked={initialChannel?.archived} /> Archived</label></Show>
          </Show>
          <div class="toolbar"><button disabled={busy()}>Save {item.kind}</button>
            <Show when={item.id && view().can_manage_channels}><button type="button" class="danger" disabled={busy()} onClick={() => {
              if (confirm(isChannel ? "Delete this channel and its threads?" : "Delete this category? Its channels will become uncategorized.")) {
                submit(isChannel ? { type: "delete_channel", conversation_id: item.id } : { type: "delete_category", category_id: item.id });
              }
            }}>Delete {item.kind}</button></Show>
          </div>
        </form>
      </Show>
      <Show when={item.kind === "scope"}>
        <label>Role<select value={roleId()} onChange={event => setRoleId(event.currentTarget.value)}>
          <option value="">Select a role</option><For each={roles()} keyed={role => role.id}>{role => <option value={role().id}>{role().name}</option>}</For>
        </select></label>
        <Show when={roles().find(role => role.id === roleId())?.id} keyed>{id => {
          const permissions = view().role_scopes.find(scope => scope.role_id === id && scope.scope_type === item.scopeType && scope.scope_id === item.id)?.permissions ?? [];
          return <form onSubmit={event => {
            event.preventDefault();
            submit({ type: "set_role_scope", community_id: view().community?.id, role_id: id, scope_type: item.scopeType, scope_id: item.id, permissions: new FormData(event.currentTarget).getAll("permissions") });
          }}>
            <p class="muted">Additional permissions for this scope.</p>
            <For each={CHANNEL_PERMISSIONS}>{permission => <label><input type="checkbox" name="permissions" value={permission} checked={permissions.includes(permission)} /> {permission.replaceAll("_", " ")}</label>}</For>
            <button disabled={busy()}>Save role permissions</button>
          </form>;
        }}</Show>
      </Show>
      <Show when={item.kind === "dm" || item.kind === "add"}>
        <form onSubmit={saveMembers}>
          <label>Known accounts<select name="account_id" multiple={item.kind === "dm"}>
            <Show when={item.kind === "add"}><option value="">Choose an account</option></Show>
            <For each={view().users.filter(user => user.account_id !== view().account_id)} keyed={user => user.account_id}>{user => <option value={user().account_id}>{user().display_name}</option>}</For>
          </select></label>
          <label>{item.kind === "add" ? "Exact username" : "Exact usernames (one per line)"}<textarea name="usernames" rows={item.kind === "add" ? 1 : 3} /></label>
          <Show when={item.kind === "dm"}>
            <label><input type="checkbox" checked={groupMode()} onChange={event => setGroupMode(event.currentTarget.checked)} /> Create group DM</label>
            <label>Group name (optional)<input name="name" /></label>
          </Show>
          <button disabled={busy()}>{item.kind === "add" ? "Add member" : "Create conversation"}</button>
        </form>
      </Show>
      <Show when={item.kind === "rename"}>
        <form onSubmit={event => {
          event.preventDefault();
          submit({ type: "update_group_dm", conversation_id: item.id, name: String(new FormData(event.currentTarget).get("name")).trim() || null });
        }}><label>Group name (leave empty to use member names)<input name="name" value={initialGroup?.name ?? ""} /></label><button disabled={busy()}>Save name</button></form>
      </Show>
      <Show when={error()}><p role="alert">{error()}</p></Show>
  </dialog>;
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
