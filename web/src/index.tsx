import { render } from "@solidjs/web";
import { createSignal, For, onCleanup, Show } from "solid-js";
import init, { BrowserClient } from "./generated/chat_core.js";
import "./style.css";

type View = {
  channel: string;
  messages: { id: string; author: string; body: string }[];
  ready: boolean;
  deliveries: { id: string; body: string; status: string }[];
  error: string;
};

const FRAME_CAP = 512 * 1024;

interface Connection {
  readonly closed: boolean;
  send(frame: string, handedOff: () => void): void;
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
    send(frame, handedOff) {
      const control = hello;
      hello = false;
      queue = queue.then(async () => {
        if (closed) return;
        const stream = await withDeadline(session.createBidirectionalStream(), 2000);
        if (closed) return;
        const writer = stream.writable.getWriter();
        await withDeadline(writer.write(encodeFrame(frame)), 2000);
        if (!control) await withDeadline(writer.close(), 2000);
        writer.releaseLock();
        if (closed) return;
        handedOff();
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
    send(frame, handedOff) {
      if (closed) return;
      try {
        socket.send(frame);
        handedOff();
      } catch { close(); }
    },
    close,
  };
  return { connection, ready };
}

function Chat(props: { signOut: () => void }) {
  const core = new BrowserClient();
  const [view, setView] = createSignal<View>(JSON.parse(core.view()));
  const [draft, setDraft] = createSignal("");
  let socket: Connection | undefined;
  let connecting: Connection | undefined;
  let wtCooldownUntil = 0;
  let retry: number | undefined;
  let stopped = false;
  let retryDelay = 500;

  function refresh(): View {
    const next: View = JSON.parse(core.view());
    setView(next);
    return next;
  }

  function handOff(connection: Connection, frame: string) {
    connection.send(frame, () => {
      if (stopped || socket !== connection) return;
      core.handed_off(frame, performance.now(), Date.now());
      refresh();
    });
  }

  async function connect() {
    try {
      const ticket = await fetch("/api/v1/auth/connect-ticket", {
        method: "POST", headers: { "x-roomchord-client": "web" },
      });
      if (stopped) return;
      if (!ticket.ok) {
        if (ticket.status === 401) { props.signOut(); return; }
        throw new Error("Could not obtain connect ticket");
      }
      const payload = await ticket.json();
      if (stopped) return;
      const url = new URL("/chat", location.href);

      async function establish(useWt: boolean) {
        let connection: Connection;
        const receive = (data: string) => {
          if (stopped || socket !== connection) return;
          const responses = JSON.parse(core.receive(data, performance.now(), Date.now()));
          if (core.take_reconnect()) connection.close();
          else for (const response of responses) handOff(connection, JSON.stringify(response));
          if (refresh().ready) retryDelay = 500;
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
          handOff(connection, core.open(payload.ticket));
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
      <p role="status">{view().error || (view().ready ? "Connected" : "Connecting…")}</p>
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
    </>
  );
}

function App() {
  const [signedIn, setSignedIn] = createSignal(false);
  const [error, setError] = createSignal("");
  async function signOut() {
    await fetch("/api/v1/auth/logout", { method: "POST", headers: { "x-roomchord-client": "web" } });
    setSignedIn(false);
  }
  return (
    <Show when={signedIn()} fallback={
      <form onSubmit={async (event) => {
        event.preventDefault();
        const fields = new FormData(event.currentTarget);
        const response = await fetch("/api/v1/auth/login", {
          method: "POST", headers: { "x-roomchord-client": "web", "content-type": "application/json" },
          body: JSON.stringify({ username: fields.get("username"), password: fields.get("password"), device_label: "Browser" }),
        });
        if (response.ok) setSignedIn(true);
        else setError("Sign-in failed");
      }}>
        <h1>Local chat</h1>
        <label for="username">Username</label>
        <input id="username" name="username" required autocomplete="username" />
        <label for="password">Password</label>
        <input id="password" name="password" type="password" required autocomplete="current-password" />
        <button type="submit">Connect</button>
        <p role="status">{error()}</p>
      </form>
    }>
      <Chat signOut={signOut} />
    </Show>
  );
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
