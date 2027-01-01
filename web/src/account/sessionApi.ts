import { api, HttpError } from "../bridge/wasm";
import * as native from "../bridge/tauri";
import type { DeviceSession, DeviceSessions } from "../bridge/types";

const isNative = "__TAURI_INTERNALS__" in window;
const validId = (value: unknown): value is string =>
  typeof value === "string" && /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(value);
const optionalString = (value: unknown) => typeof value === "string" ? value : null;

export async function listSessions(origin: string, signal: AbortSignal): Promise<DeviceSessions> {
  const result = isNative ? await native.listSessions(origin, signal) :
    await api<unknown>("/api/v1/auth/sessions", "GET", undefined, signal);
  // Project only the permitted fields even in the same-origin browser.
  if (!result || typeof result !== "object") throw new HttpError(500, "");
  const response = result as Record<string, unknown>;
  if (!validId(response.current_session_id) || !Array.isArray(response.sessions)) throw new HttpError(500, "");
  const sessions: DeviceSession[] = [];
  for (const item of response.sessions) {
    if (!item || typeof item !== "object" || !validId(item.id)) throw new HttpError(500, "");
    sessions.push({
      id: item.id,
      device_label: optionalString(item.device_label),
      created_at: optionalString(item.created_at),
      last_used_at: optionalString(item.last_used_at),
      expires_at: optionalString(item.expires_at),
    });
  }
  return { current_session_id: response.current_session_id, sessions };
}

export async function revokeSession(id: string, origin: string, signal: AbortSignal) {
  if (!validId(id)) throw new HttpError(400, "");
  if (isNative) await native.revokeSession(id, origin, signal);
  else await api("/api/v1/auth/sessions/" + id, "DELETE", undefined, signal);
}
