import { createSignal, For, onCleanup, Show } from "solid-js";
import { ConfirmAction } from "../components/primitives";
import { HttpError } from "../bridge/wasm";
import type { DeviceSession, DeviceSessions } from "../bridge/types";
import { listSessions, revokeSession } from "./sessionApi";

const label = (device: DeviceSession) => device.device_label?.trim() || "Unnamed device";
function date(value?: string | null) {
  if (!value) return "Unavailable";
  const normalized = value.replace(" ", "T").replace(/(\.\d{3})\d+/, "$1").replace(/([+-]\d{2})$/, "$1:00");
  const parsed = new Date(normalized);
  return Number.isFinite(parsed.getTime()) ? parsed.toLocaleString() : "Unavailable";
}

export function DeviceList(props: { instance: string; current: () => boolean; sessionLost: () => void }) {
  const [devices, setDevices] = createSignal<DeviceSessions>();
  const [busy, setBusy] = createSignal(false);
  const [notice, setNotice] = createSignal("");
  const controller = new AbortController();
  let active = true;
  let running = false;
  const current = () => active && props.current();
  onCleanup(() => { active = false; controller.abort(); setDevices(undefined); });

  function failed(error: unknown) {
    if (!current()) return;
    if (error instanceof HttpError && (error.status === 401 || error.status === 403)) {
      setDevices(undefined);
      if (error.status === 401) props.sessionLost();
      else setNotice("Device sessions are no longer available to this account.");
    } else setNotice("Could not update device sessions. Check the connection and try again.");
  }
  async function run(target?: DeviceSession) {
    if (running || !current()) return false;
    if (target && (target.id === devices()?.current_session_id || !devices()?.sessions.some(row => row.id === target.id))) return false;
    running = true;
    setBusy(true);
    setNotice("");
    try {
      if (target) {
        try {
          await revokeSession(target.id, props.instance, controller.signal);
          if (!current()) return false;
          setNotice(`${label(target)} was signed out.`);
        } catch (error) {
          if (!current()) return false;
          if (!(error instanceof HttpError && error.status === 404)) throw error;
          setNotice(`${label(target)} is already unavailable. Refreshing devices.`);
        }
        setDevices(previous => previous && ({ ...previous, sessions: previous.sessions.filter(row => row.id !== target.id) }));
      }
      const result = await listSessions(props.instance, controller.signal);
      if (current()) setDevices(result);
      return current();
    } catch (error) {
      failed(error);
      return false;
    } finally {
      if (current()) { running = false; setBusy(false); }
    }
  }
  void run();
  return <section class="account-card">
    <header><h3>Devices</h3><button disabled={busy()} onClick={() => void run()}>Refresh devices</button></header>
    <p class="muted">Manage sessions signed into this instance.</p>
    <p role="status">{notice() || (busy() ? "Checking devices…" : "")}</p>
    <ul class="device-list"><For each={devices()?.sessions ?? []} keyed={row => row.id}>{row => <li>
      <div><strong>{label(row())}</strong>
        <Show when={row().id === devices()?.current_session_id}><span class="badge">Current session</span></Show>
        <dl><dt>Last active</dt><dd>{date(row().last_used_at)}</dd><dt>Signed in</dt><dd>{date(row().created_at)}</dd><dt>Expires</dt><dd>{date(row().expires_at)}</dd></dl>
      </div>
      <Show when={row().id !== devices()?.current_session_id}>
        <ConfirmAction title="Revoke session?" description={`${label(row())} will be signed out of this instance and will need to sign in again.`} label="Revoke session" disabled={busy()} confirm={() => run(row())}/>
      </Show>
    </li>}</For></ul>
    <Show when={devices() && !devices()?.sessions.length}><p>No active device sessions.</p></Show>
  </section>;
}
