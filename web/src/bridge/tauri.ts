import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { ActionKind, AuthResult, BootstrapState, CommandPayload, CoreBridge, LoginCredentials, LogoutResult, RegisterCredentials, DeviceSessions, ResetCredentials, SessionLostListener, ViewListener, ViewState } from "./types";
import { HttpError } from "./wasm";

export function getBootstrapState(): Promise<BootstrapState> {
  return dispatch({ type: "bootstrap" });
}

// Tauri invocations are asynchronous; keep the user's intent order across
// navigation, read reports, and session lifecycle commands.
let commandQueue: Promise<unknown> = Promise.resolve();
function dispatch<T>(cmd: CommandPayload, signal?: AbortSignal): Promise<T> {
  const result = commandQueue.then(() => {
    signal?.throwIfAborted();
    return invoke<T>("core_command", { cmd });
  });
  commandQueue = result.catch(() => {});
  return result;
}

export function setInstance(url: string): Promise<BootstrapState> {
  return dispatch({ type: "set_instance", instance_url: url });
}

export function clearInstance(): Promise<BootstrapState> {
  return dispatch({ type: "clear_instance" });
}

export function login(creds: LoginCredentials, expectedOrigin: string): Promise<AuthResult> {
  return dispatch({ ...creds, expected_origin: expectedOrigin, type: "login" });
}

export function register(creds: RegisterCredentials, expectedOrigin: string): Promise<AuthResult> {
  return dispatch({ ...creds, expected_origin: expectedOrigin, type: "register" });
}

export function logout(): Promise<LogoutResult> {
  return dispatch({ type: "logout" });
}

export async function acceptInvitation(inviteToken: string, expectedOrigin: string): Promise<{status: string}> {
  const response = await dispatch<{ status: number; body: { status: string; code?: string } }>({
    type: "accept_invitation", invite_token: inviteToken, expected_origin: expectedOrigin
  });
  if (response.status < 200 || response.status >= 300) throw new HttpError(response.status, response.body?.code ?? "");
  return response.body;
}

type DeviceResult = AuthResult & { devices?: DeviceSessions; local_cleared?: boolean };

async function accountCommand(command: CommandPayload, signal?: AbortSignal): Promise<DeviceResult> {
  signal?.throwIfAborted();
  const result = await dispatch<DeviceResult>(command, signal);
  signal?.throwIfAborted();
  return result;
}

export async function listSessions(origin: string, signal?: AbortSignal): Promise<DeviceSessions> {
  const result = await accountCommand({ type: "list_sessions", expected_origin: origin }, signal);
  if (!result.ok || !result.devices) throw new HttpError(result.status ?? 500, result.code ?? "");
  return result.devices;
}

export async function revokeSession(id: string, origin: string, signal?: AbortSignal): Promise<void> {
  const result = await accountCommand({ type: "revoke_session", session_id: id, expected_origin: origin }, signal);
  if (!result.ok) throw new HttpError(result.status ?? 500, result.code ?? "");
}

export function resetPassword(credentials: ResetCredentials, origin: string): Promise<DeviceResult> {
  return accountCommand({ type: "reset_password", ...credentials, expected_origin: origin });
}

export async function nativeApi<T>(path: string, method = "GET", body?: unknown, signal?: AbortSignal): Promise<T> {
  signal?.throwIfAborted();
  const response = await dispatch<{ status: number; body: T & { code?: string } }>({ type: "api", path, method, body }, signal);
  signal?.throwIfAborted();
  if (response.status < 200 || response.status >= 300) throw new HttpError(response.status, response.body?.code ?? "");
  return response.body;
}

export function createTauriBridge(): CoreBridge {
  const listeners = new Set<ViewListener>();
  const unlisten: UnlistenFn[] = [];
  let stopped = false;
  let latest: ViewState | undefined;
  let onSessionLost: SessionLostListener;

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
      onSessionLost = sessionLost;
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
    async reconnect() {
      if (stopped) return;
      const state = await dispatch<BootstrapState>({ type: "reconnect" });
      if (!stopped && !state.has_token) onSessionLost();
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
