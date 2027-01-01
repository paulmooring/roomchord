import * as wasm from "../generated/chat_core.js";
import type { BrowserClient } from "../generated/chat_core.js";
import type { ActionKind, AuthResult, BootstrapState, CoreBridge, LoginCredentials, RegisterCredentials, SessionLostListener, ViewListener, ViewState } from "./types";

let loadedCore: Promise<typeof wasm> | undefined;

async function initializeCore() {
  // A failed asset fetch can be transient, especially during recovery from a
  // network change. Keep WASM initialization lazy, but allow it to retry.
  for (let attempt = 0; ; attempt++) {
    try {
      await wasm.default();
      return wasm;
    } catch (error) {
      if (attempt >= 2 || !(error instanceof TypeError)) throw error;
      await new Promise(resolve => window.setTimeout(resolve, 250 * (attempt + 1)));
    }
  }
}

function loadCore() {
  return loadedCore ??= initializeCore().catch(error => {
    loadedCore = undefined;
    throw error;
  });
}

export class HttpError extends Error {
  constructor(readonly status: number, readonly code: string) { super("Request failed"); }
}

export async function api<T = unknown>(path: string, method = "GET", body?: unknown, signal?: AbortSignal): Promise<T> {
  if (!path.startsWith("/api/v1/") || new URL(path, location.origin).origin !== location.origin) throw new Error("Invalid API destination");
  const response = await fetch(path, {
    method, signal, credentials: "same-origin", referrerPolicy: "no-referrer", redirect: "error",
    headers: { "X-Squelch-Client": "web", ...(body === undefined ? {} : { "Content-Type": "application/json" }) },
    ...(body === undefined ? {} : { body: JSON.stringify(body) }),
  });
  if (!response.ok) {
    const error = await response.json().catch(() => ({}));
    throw new HttpError(response.status, error.code ?? "");
  }
  return response.status === 204 ? undefined as T : response.json();
}

export async function getBootstrapState(): Promise<BootstrapState> {
  // The browser App checks its cookie session by fetching its initial ticket.
  return { instance_url: location.origin, has_token: true, ephemeral: false };
}

export async function setInstance(url: string): Promise<BootstrapState> {
  if (new URL(url).origin !== location.origin) throw new Error("Browser clients use their own instance");
  return getBootstrapState();
}

async function authenticate(path: string, creds: LoginCredentials | RegisterCredentials): Promise<AuthResult> {
  try {
    await api(path, "POST", { device_label: "Browser", ...creds });
    return { ok: true };
  } catch (error) {
    if (error instanceof HttpError) return { ok: false, status: error.status, code: error.code };
    throw error;
  }
}

export function login(creds: LoginCredentials): Promise<AuthResult> {
  return authenticate("/api/v1/auth/login", creds);
}

export function register(creds: RegisterCredentials): Promise<AuthResult> {
  return authenticate("/api/v1/auth/register", creds);
}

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

export function createWasmBridge(): CoreBridge {
  let socket: Connection | undefined;
  let connecting: Connection | undefined;
  let wtCooldownUntil = 0;
  let retry: number | undefined;
  let stopped = false;
  const controller = new AbortController();
  let retryDelay = 500;
  let connectionIssue: string | undefined;
  let cycle = 0;
  let initialTicket = "";
  let core: BrowserClient;
  let timer: number | undefined;
  let sessionLost: SessionLostListener;
  const listeners = new Set<ViewListener>();

  function refresh(): ViewState {
    const next = core.presentation_view() as ViewState;
    next.connection_issue = connectionIssue;
    for (const listener of listeners) listener(next);
    return next;
  }

  function handOff(connection: Connection, frame: string) {
    connection.send(frame, () => {
      if (stopped || socket !== connection) return;
      core.handed_off(frame, performance.now(), Date.now());
      refresh();
    }, () => !stopped && socket === connection && core.can_hand_off(frame, performance.now(), Date.now()));
  }

  async function connectTransport() {
    const currentCycle = cycle;
    const active = () => !stopped && currentCycle === cycle;
    if (!active()) return;
    try {
      let ticket = initialTicket;
      initialTicket = "";
      if (!ticket) {
        try { ticket = (await api<{ticket: string}>("/api/v1/auth/connect-ticket", "POST", undefined, controller.signal)).ticket; }
        catch (error) {
          if (error instanceof HttpError && error.status === 401) { if (active()) sessionLost(); return; }
          throw error;
        }
      }
      if (!active()) return;
      const url = new URL("/chat", location.href);

      async function establish(useWt: boolean) {
        let connection: Connection;
        const receive = (data: string) => {
          if (stopped || socket !== connection) return;
          const responses = JSON.parse(core.receive(data, performance.now(), Date.now()));
          if (core.take_session_lost()) { sessionLost(); return; }
          if (refresh().synchronized) retryDelay = 500;
          if (core.take_reconnect()) connection.close();
          else for (const response of responses) handOff(connection, JSON.stringify(response));
        };
        const ended = () => {
          if (stopped || socket !== connection) return;
          socket = undefined;
          core.disconnected();
          connectionIssue = "unreachable";
          refresh();
          scheduleReconnect();
        };
        const opened = useWt ? openWt(url, receive, ended) : openWs(url, receive, ended);
        connection = opened.connection;
        connecting = connection;
        try {
          await withDeadline(opened.ready, useWt ? 3000 : 10000);
          if (!active() || connecting !== connection) { connection.close(); return; }
          if (connection.closed) throw new Error("Transport closed during establishment");
          connecting = undefined;
          socket = connection;
          connectionIssue = undefined;
          refresh();
          handOff(connection, core.open(ticket));
        } catch (error) {
          if (connecting === connection) connecting = undefined;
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
          if (!active()) return;
          // Browsers can obscure QUIC certificate errors. HTTPS ticket fetch
          // and WSS each enforce browser TLS verification independently.
          if (error instanceof DOMException && error.name === "SecurityError") throw error;
          wtCooldownUntil = performance.now() + 10 * 60 * 1000;
        }
      }
      await establish(false);
    } catch (error) {
      if (active()) {
        connectionIssue = error instanceof DOMException && error.name === "SecurityError" ? "tls_failure" : "unreachable";
        refresh();
        if (connectionIssue !== "tls_failure") scheduleReconnect();
      }
    }
  }

  function scheduleReconnect() {
    retry = window.setTimeout(connectTransport, retryDelay * (0.8 + Math.random() * 0.4));
    retryDelay = Math.min(30000, retryDelay * 2);
  }

  function sendAgain(id: string, confirm: () => boolean) {
    if (!socket || !confirm()) return;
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
  function reportRead(id: string, seq: number, explicit: boolean) {
    if (explicit) core.mark_read(id, BigInt(seq), performance.now());
    else core.set_seen_seq(id, BigInt(seq), performance.now());
    clearTimeout(readTimers.get(id));
    readTimers.set(id, window.setTimeout(() => {
      readTimers.delete(id);
      tick();
    }, 500));
    refresh();
  }

  function action(kind: ActionKind, target = "", enabled = false) {
    if (!socket) return;
    const frame = core.action(kind, target, enabled);
    if (frame) handOff(socket, frame);
    refresh();
  }

  function tick() {
    const { frames, changed } = core.tick_presentation(performance.now(), Date.now()) as { frames: string; changed: boolean };
    if (socket) {
      for (const request of JSON.parse(frames)) handOff(socket, JSON.stringify(request));
    }
    if (changed) refresh();
  }
  function disconnect() {
    if (stopped) return;
    for (const readTimer of readTimers.values()) clearTimeout(readTimer);
    stopped = true;
    controller.abort();
    clearTimeout(retry);
    clearInterval(timer);
    connecting?.close();
    socket?.close();
    socket = undefined;
    connecting = undefined;
    core?.free();
    listeners.clear();
  }

  return {
    async connect(ticket, onSessionLost) {
      const wasm = await loadCore();
      if (stopped) return;
      core = new wasm.BrowserClient();
      initialTicket = ticket;
      sessionLost = onSessionLost;
      refresh();
      if (stopped) return;
      void connectTransport();
      timer = window.setInterval(tick, 250);
    },
    async reconnect() {
      if (stopped || !core) return;
      cycle++;
      clearTimeout(retry);
      const previous = socket;
      socket = undefined;
      const pending = connecting;
      connecting = undefined;
      previous?.close();
      pending?.close();
      core.disconnected();
      wtCooldownUntil = 0;
      retryDelay = 500;
      initialTicket = "";
      refresh();
      await connectTransport();
    },
    disconnect,
    subscribe(listener) {
      listeners.add(listener);
      if (core && !stopped) listener(core.presentation_view() as ViewState);
      return () => { listeners.delete(listener); };
    },
    command: payload => !!socket && dispatch(core.command(JSON.stringify(payload), performance.now(), Date.now())),
    action,
    selectConversation: id => { navigate(core.select_conversation(id)); },
    openThread: id => { navigate(core.open_thread(id)); },
    closeThread: () => { core.close_thread(); navigate(); },
    setSeenSeq: (id, seq) => reportRead(id, seq, false),
    markRead: (id, seq) => reportRead(id, seq, true),
    loadOlder: id => { dispatch(core.load_older(id)); },
    sendMessage: (id, body) => !!socket && dispatch(core.send_to(id, body, performance.now(), Date.now())),
    sendAgain,
  };
}
