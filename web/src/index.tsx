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

function Chat(props: { signOut: () => void }) {
  const core = new BrowserClient();
  const [view, setView] = createSignal<View>(JSON.parse(core.view()));
  const [draft, setDraft] = createSignal("");
  let socket: WebSocket | undefined;
  let retry: number | undefined;
  let stopped = false;
  let retryDelay = 500;

  function refresh(): View {
    const next: View = JSON.parse(core.view());
    setView(next);
    return next;
  }

  function handOff(connection: WebSocket, frame: string) {
    connection.send(frame);
    core.handed_off(frame, performance.now(), Date.now());
  }

  async function connect() {
    try {
      const ticket = await fetch("/api/v1/auth/connect-ticket", {
        method: "POST", headers: { "x-roomchord-client": "web" },
      });
      if (!ticket.ok) {
        if (ticket.status === 401) { props.signOut(); return; }
        throw new Error("Could not obtain connect ticket");
      }
      const payload = await ticket.json();
      if (stopped) return;
      const url = new URL("/chat", location.href);
      url.protocol = location.protocol === "https:" ? "wss:" : "ws:";
      const connection = new WebSocket(url);
      socket = connection;
      connection.onopen = () => connection.send(core.open(payload.ticket));
      connection.onmessage = ({ data }) => {
        if (typeof data !== "string") return connection.close();
        const responses = JSON.parse(core.receive(data, performance.now(), Date.now()));
        if (core.take_reconnect()) connection.close();
        else for (const response of responses) handOff(connection, JSON.stringify(response));
        if (refresh().ready) retryDelay = 500;
      };
      connection.onclose = () => {
        if (stopped) return;
        core.disconnected();
        refresh();
        scheduleReconnect();
      };
    } catch {
      if (!stopped) scheduleReconnect();
    }
  }

  function scheduleReconnect() {
    retry = window.setTimeout(connect, retryDelay * (0.8 + Math.random() * 0.4));
    retryDelay = Math.min(30000, retryDelay * 2);
  }

  function sendAgain(id: string) {
    if (socket?.readyState !== WebSocket.OPEN || !window.confirm("Sending again may create a duplicate message. Continue?")) return;
    const request = core.send_again(id, performance.now(), Date.now());
    if (request) handOff(socket, request);
    refresh();
  }

  function submit(event: SubmitEvent) {
    event.preventDefault();
    if (socket?.readyState !== WebSocket.OPEN) return;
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
    if (socket?.readyState === WebSocket.OPEN) {
      for (const request of requests) handOff(socket, JSON.stringify(request));
    }
    refresh();
  }, 1000);
  onCleanup(() => {
    stopped = true;
    clearTimeout(retry);
    clearInterval(timer);
    if (socket) {
      socket.onopen = null;
      socket.onmessage = null;
      socket.onclose = null;
      socket.close();
    }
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
