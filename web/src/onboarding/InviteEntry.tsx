import { createSignal, onCleanup, Show } from "solid-js";
import { api, HttpError } from "../bridge/wasm";
import { errorText } from "./errors";

type Preview = { community_name: string; approval_required: boolean };
export function InviteEntry(props: { token: () => string | null; dismiss: () => void; authenticated?: boolean; sessionLost?: () => void; previewChanged?: (valid: boolean) => void; invalidated?: boolean; accepted?: (status: string) => void; disabled?: boolean }) {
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
      if (!active || token !== props.token()) return;
      if (error instanceof HttpError && error.status === 401) props.sessionLost?.();
      else { setError(errorText(error)); if (error instanceof HttpError && error.code === "invalid_invite") setPreview(undefined); }
    } finally { if (active) setBusy(false); }
  }
  return <Show when={props.token() !== null}>
    <section><h2>Community invitation</h2>
      <Show when={currentPreview()}>{(item) => <p>{item().community_name} — {item().approval_required ? "Approval required" : "Immediate membership"}</p>}</Show>
      <p role="status">{props.invalidated ? "Invalid invitation" : error() || (busy() ? "Checking invitation…" : "")}</p>
      <Show when={props.authenticated && currentPreview()}><button disabled={busy() || props.disabled} onClick={accept}>Accept invitation</button></Show>
      <Show when={!currentPreview()}><button disabled={busy() || props.disabled} onClick={load}>Refresh invitation</button></Show>
      <button disabled={busy() || props.disabled} onClick={props.dismiss}>Dismiss invitation</button>
    </section>
  </Show>;
}
