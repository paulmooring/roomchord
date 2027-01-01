import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { ActionKind, CommandPayload, CoreBridge, ViewListener, ViewState } from "./types";
import { HttpError } from "./wasm";

export type BootstrapState = { instance_url: string | null; has_token: boolean; ephemeral: boolean };

export function getBootstrapState(): Promise<BootstrapState> {
  return invoke("get_bootstrap_state");
}

// Tauri invocations are asynchronous; keep the user's intent order across
// navigation, read reports, and session lifecycle commands.
let commandQueue: Promise<unknown> = Promise.resolve();
function dispatch<T>(cmd: CommandPayload): Promise<T> {
  const result = commandQueue.then(() => invoke<T>("core_command", { cmd }));
  commandQueue = result.catch(() => {});
  return result;
}

export function logout(): Promise<boolean> {
  return dispatch({ type: "logout" });
}

export async function nativeApi<T>(path: string, method = "GET", body?: unknown, signal?: AbortSignal): Promise<T> {
  signal?.throwIfAborted();
  const response = await dispatch<{ status: number; body: T & { code?: string } }>({ type: "api", path, method, body });
  signal?.throwIfAborted();
  if (response.status < 200 || response.status >= 300) throw new HttpError(response.status, response.body?.code ?? "");
  return response.body;
}

export function createTauriBridge(): CoreBridge {
  const listeners = new Set<ViewListener>();
  const unlisten: UnlistenFn[] = [];
  let stopped = false;
  let latest: ViewState | undefined;

  function retain(cleanup: UnlistenFn) {
    if (stopped) cleanup();
    else unlisten.push(cleanup);
  }

  function submit(cmd: CommandPayload): Promise<boolean> {
    if (stopped) return Promise.resolve(false);
    return dispatch<boolean>(cmd).catch(() => false);
  }

  function notify(cmd: CommandPayload) {
    void submit(cmd);
  }

  return {
    async connect(_ticket, sessionLost) {
      try {
        retain(await listen<string>("core:view_updated", ({ payload }) => {
          if (stopped) return;
          latest = JSON.parse(payload) as ViewState;
          for (const listener of listeners) listener(latest);
        }));
        retain(await listen("core:session_lost", () => { if (!stopped) sessionLost(); }));
        if (stopped) return;
        const state = await dispatch<BootstrapState>({ type: "connect" });
        if (!stopped && !state.has_token) sessionLost();
      } catch (error) {
        for (const cleanup of unlisten.splice(0)) cleanup();
        throw error;
      }
    },
    disconnect() {
      if (stopped) return;
      stopped = true;
      for (const cleanup of unlisten.splice(0)) cleanup();
      listeners.clear();
      void dispatch({ type: "disconnect" }).catch(() => {});
    },
    subscribe(listener) {
      listeners.add(listener);
      if (latest) listener(latest);
      return () => { listeners.delete(listener); };
    },
    command: payload => submit({ type: "command", payload }),
    action: (kind: ActionKind, target = "", enabled = false) => notify({ type: "action", kind, target, enabled }),
    selectConversation: id => notify({ type: "select_conversation", id }),
    openThread: id => notify({ type: "open_thread", id }),
    closeThread: () => notify({ type: "close_thread" }),
    setSeenSeq: (id, seq) => notify({ type: "set_seen_seq", id, seq }),
    markRead: (id, seq) => notify({ type: "mark_read", id, seq }),
    loadOlder: id => notify({ type: "load_older", id }),
    sendMessage: (id, body) => submit({ type: "send_to", id, body }),
    sendAgain: (id, confirm) => { if (confirm()) notify({ type: "send_again", id }); },
  };
}
