import { createSignal, onCleanup, Show } from "solid-js";
import { api, HttpError } from "../bridge/wasm";
import { Button } from "../components/primitives";
import { AuthFrame, AuthForm } from "./AuthFrame";
import { InviteEntry } from "./InviteEntry";
import { onboardingError, resetError } from "./errors";
import type { AuthMode, ChatRenderer } from "./types";

function invitePath(): string | null {
  if (location.pathname === "/invite") return "";
  if (!location.pathname.startsWith("/invite/")) return null;
  return /^\/invite\/([A-Za-z0-9_-]+)$/.exec(location.pathname)?.[1] ?? "";
}

export function BrowserApp(props: { chat: ChatRenderer }) {
  const Chat = props.chat;
  const [signedIn, setSignedIn] = createSignal(false);
  const [checking, setChecking] = createSignal(true);
  const [status, setStatus] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const [logoutFailed, setLogoutFailed] = createSignal(false);
  const [mode, setMode] = createSignal<AuthMode>("login");
  const [token, setToken] = createSignal(invitePath());
  const [valid, setValid] = createSignal(false);
  const [invalidated, setInvalidated] = createSignal(false);
  let ticket = "";
  let generation = 0;
  let running = false;
  function invalidate() { generation++; running = false; setBusy(false); }
  onCleanup(invalidate);
  function dismiss() { setToken(null); setValid(false); setInvalidated(false); setMode("login"); history.replaceState(null, "", "/"); }
  function sessionLost() { invalidate(); ticket = ""; setSignedIn(false); setChecking(false); setMode("login"); setStatus("Sign in to continue"); }
  async function run(operation: (current: () => boolean) => Promise<void>) {
    if (running) return;
    running = true;
    const epoch = generation;
    const current = () => epoch === generation;
    setBusy(true);
    try { await operation(current); }
    catch (error) { if (current()) setStatus(onboardingError(error)); }
    finally { if (current()) { running = false; setBusy(false); } }
  }
  async function restore(current: () => boolean) {
    setChecking(true); setStatus("");
    try {
      const next = await api<{ticket: string}>("/api/v1/auth/connect-ticket", "POST");
      if (!current()) return;
      ticket = next.ticket; setSignedIn(true);
    } catch (error) {
      if (!current()) return;
      if (!(error instanceof HttpError && error.status === 401)) throw error;
    }
    if (current()) setChecking(false);
  }
  const bootstrap = () => void run(restore);
  bootstrap();
  function signOut() {
    if (running) return;
    ticket = ""; setSignedIn(false); dismiss(); setChecking(true); setLogoutFailed(true); setStatus("Signing out…");
    void run(async current => {
      try {
        await api("/api/v1/auth/logout", "POST");
        if (current()) { setLogoutFailed(false); setChecking(false); }
      } catch (error) {
        if (!current()) return;
        if (error instanceof HttpError && error.status === 401) { setLogoutFailed(false); setChecking(false); }
        else setStatus("Sign out could not be confirmed. Your browser session may still be active. Retry when connected.");
      }
    });
  }
  function submit(event: SubmitEvent) {
    event.preventDefault();
    if (running) return;
    const form = event.currentTarget as HTMLFormElement;
    const data = new FormData(form);
    const selected = mode();
    if (selected === "invite" && (!valid() || !token())) return;
    for (const input of form.querySelectorAll<HTMLInputElement>('input[type="password"]')) input.value = "";
    if (selected === "reset") {
      setStatus("Resetting password…");
      void run(async current => {
        try {
          await api("/api/v1/auth/reset", "POST", {
            username: data.get("username"), code: data.get("code"), new_password: data.get("new_password"),
          });
          if (!current()) return;
          ticket = ""; dismiss(); setStatus("Password reset. Every device must sign in again.");
        } catch (error) { if (current()) setStatus(resetError(error)); }
      });
      return;
    }
    const body = { username: data.get("username"), password: data.get("password"), device_label: "Browser",
      ...(selected === "invite" ? { invite_token: token() } : selected === "signup" ? { signup_code: data.get("signup_code") } : {}) };
    setStatus(selected === "login" ? "Signing in…" : "Creating account…");
    void run(async current => {
      try {
        await api("/api/v1/auth/" + (selected === "login" ? "login" : "register"), "POST", body);
        if (!current()) return;
        if (selected === "invite") dismiss();
        await restore(current);
      } catch (error) {
        if (!current()) return;
        if (selected === "invite" && error instanceof HttpError && error.code === "invalid_invite") {
          setInvalidated(true); setValid(false); setStatus("");
        } else setStatus(onboardingError(error));
      }
    });
  }
  return <Show when={signedIn()} fallback={<AuthFrame>
    <Show when={!checking()} fallback={<><h1>{logoutFailed() ? "Signing out" : "Checking session…"}</h1><p role="status">{status() || "Checking session…"}</p><Show when={status()}><Button disabled={busy()} onClick={logoutFailed() ? signOut : bootstrap}>{logoutFailed() ? "Retry sign out" : "Retry session check"}</Button></Show></>}>
      <InviteEntry token={token} dismiss={dismiss} disabled={busy()} invalidated={invalidated()} previewChanged={value => { setValid(value); setInvalidated(false); }} />
      <AuthForm instance={location.origin} mode={mode()} busy={busy()} status={status()} inviteAvailable={valid()} setMode={value => { setMode(value); setStatus(""); }} submit={submit} />
    </Show>
  </AuthFrame>}>
    <Chat instance={location.origin} initialTicket={ticket} signOut={signOut} sessionLost={sessionLost} invite={token} dismiss={dismiss} />
  </Show>;
}
