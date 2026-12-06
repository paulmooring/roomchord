import { render } from "@solidjs/web";
import { createSignal, For, onCleanup, Show } from "solid-js";
import init, { Client } from "./generated/chat_core.js";
import "./style.css";

type View = {
  channel: string;
  messages: { id: string; author: string; body: string }[];
  ready: boolean;
  sending: boolean;
  error: string;
  fatal: boolean;
};

function Chat(props: { token: string; signOut: () => void }) {
  const core = new Client(props.token);
  const [view, setView] = createSignal<View>(JSON.parse(core.view()));
  const [draft, setDraft] = createSignal("");
  let socket: WebSocket | undefined;
  let retry: number | undefined;
  let stopped = false;

  function refresh(): View {
    const next: View = JSON.parse(core.view());
    setView(next);
    return next;
  }

  function connect() {
    const url = new URL("/chat", location.href);
    url.protocol = location.protocol === "https:" ? "wss:" : "ws:";
    const connection = new WebSocket(url);
    socket = connection;
    connection.onopen = () => connection.send(core.open());
    connection.onmessage = ({ data }) => {
      if (typeof data !== "string") return connection.close();
      const response = core.receive(data);
      const next = refresh();
      if (next.fatal || core.take_reconnect()) connection.close();
      else if (response) connection.send(response);
    };
    connection.onclose = () => {
      if (stopped) return;
      core.disconnected();
      if (!refresh().fatal) retry = window.setTimeout(connect, 500);
    };
  }

  function submit(event: SubmitEvent) {
    event.preventDefault();
    if (socket?.readyState !== WebSocket.OPEN) return;
    const request = core.send(crypto.randomUUID(), draft());
    refresh();
    if (request) {
      setDraft("");
      socket.send(request);
    }
  }

  connect();
  onCleanup(() => {
    stopped = true;
    clearTimeout(retry);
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
      <form onSubmit={submit}>
        <label for="message">Message</label>
        <textarea id="message" value={draft()} onInput={(event) => setDraft(event.currentTarget.value)} />
        <button type="submit" disabled={!view().ready || view().sending || !draft().trim()}>
          {view().sending ? "Sending…" : "Send"}
        </button>
      </form>
    </>
  );
}

function App() {
  const [token, setToken] = createSignal("");
  return (
    <Show keyed when={token()} fallback={
      <form onSubmit={(event) => {
        event.preventDefault();
        setToken(String(new FormData(event.currentTarget).get("token") ?? "").trim());
      }}>
        <h1>Local chat</h1>
        <label for="token">Device token</label>
        <input id="token" name="token" type="password" required autocomplete="off" />
        <button type="submit">Connect</button>
      </form>
    }>
      {(deviceToken) => <Chat token={deviceToken} signOut={() => setToken("")} />}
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
