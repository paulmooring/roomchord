import { createSignal, onCleanup, Show } from "solid-js";
import { Button, TextField, Notice } from "../components/primitives";
import { acceptInvitation, clearInstance, getBootstrapState, login, logout, register, resetPassword, setInstance } from "../bridge/tauri";
import { HttpError } from "../bridge/wasm";
import type { BootstrapState } from "../bridge/types";
import { AuthFrame, AuthForm } from "./AuthFrame";
import { parseDestination, invitationToken, type Destination } from "./destination";
import { authError, onboardingError, resetError } from "./errors";
import type { AuthMode, ChatRenderer } from "./types";
import styles from "./auth.module.css";

export function NativeApp(props: { chat: ChatRenderer }) {
  const Chat = props.chat;
  const [state, setState] = createSignal<BootstrapState>();
  const [ready, setReady] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  const [status, setStatus] = createSignal("Checking session…");
  const [mode, setMode] = createSignal<AuthMode>("login");
  const [candidate, setCandidate] = createSignal<Destination>();
  const [intent, setIntent] = createSignal<Destination>();
  const [inviteFeedback, setInviteFeedback] = createSignal("");
  let generation = 0;
  let running = false;
  function invalidate() { generation++; running = false; setBusy(false); }
  onCleanup(invalidate);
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
  function bootstrap() {
    void run(async current => {
      const next = await getBootstrapState();
      if (!current()) return;
      setState(next); setReady(next.has_token); setStatus("");
    });
  }
  bootstrap();

  function sessionLost() {
    invalidate(); setReady(false); setMode("login"); setInviteFeedback(""); setStatus("Sign in to continue");
    void run(async current => {
      const next = await getBootstrapState();
      if (current()) setState(next);
    });
  }
  function clearIntent() { setIntent(undefined); setCandidate(undefined); setInviteFeedback(""); }
  function signOut() {
    invalidate();
    setReady(false); clearIntent(); setMode("login"); setStatus("Signing out…");
    void run(async current => {
      const result = await logout();
      if (!current()) return;
      const next = await getBootstrapState();
      if (!current()) return;
      setState(next);
      setStatus(!result.local_cleared
        ? "Signed out of this app. Could not confirm cleanup of the system keyring. " +
          (result.server_revoked ? "Server session revoked." : "Server session revocation could not be confirmed.")
        : result.server_revoked ? "Signed out." : "Signed out locally. Server session revocation could not be confirmed.");
    });
  }
  function changeInstance() {
    invalidate();
    setReady(false); clearIntent(); setMode("login"); setStatus("Clearing instance…");
    void run(async current => {
      try {
        const next = await clearInstance();
        if (current()) { setState(next); setStatus(""); }
      } catch (error) {
        const next = await getBootstrapState();
        if (current()) { setState(next); setStatus(onboardingError(error)); }
      }
    });
  }
  function confirmDestination(destination: Destination) {
    setStatus("Checking instance…");
    void run(async current => {
      const next = await setInstance(destination.origin);
      if (!current()) return;
      if (next.instance_url !== destination.origin) throw new Error("instance_changed");
      setState(next); setIntent(destination.token ? destination : undefined);
      setCandidate(undefined); setMode(destination.token ? "invite" : "login"); setReady(next.has_token); setStatus("");
    });
  }
  function connectInstance(event: SubmitEvent) {
    event.preventDefault();
    if (running) return;
    const form = event.currentTarget as HTMLFormElement;
    try {
      const destination = parseDestination(String(new FormData(form).get("instance_url")), undefined, state()?.allow_insecure_loopback);
      form.reset(); setCandidate(destination); setStatus("");
      if (!destination.token) confirmDestination(destination);
    } catch (error) { form.reset(); setStatus(onboardingError(error)); }
  }
  function submit(event: SubmitEvent) {
    event.preventDefault();
    if (running) return;
    const form = event.currentTarget as HTMLFormElement;
    const data = new FormData(form);
    for (const input of form.querySelectorAll<HTMLInputElement>('input[type="password"]')) input.value = "";
    const instance = state()?.instance_url;
    if (!instance) return;
    const selected = mode();
    if (selected === "reset") {
      setStatus("Resetting password…");
      void run(async current => {
        const result = await resetPassword({
          username: String(data.get("username")), code: String(data.get("code")), new_password: String(data.get("new_password")),
        }, instance);
        if (!current()) return;
        if (!result.ok) { setStatus(result.status === 429 ? onboardingError("rate_limited") : resetError(result.code)); return; }
        const next = await getBootstrapState();
        if (!current()) return;
        setState(next); setReady(false); clearIntent(); setMode("login");
        setStatus("Password reset. Every device must sign in again." + (result.local_cleared === false ? " System keyring cleanup could not be confirmed." : ""));
      });
      return;
    }
    const credentials = { username: String(data.get("username")), password: String(data.get("password")) };
    let token: string | undefined;
    try {
      if (selected === "invite") token = intent()?.token ?? invitationToken(String(data.get("invite_token")), instance, state()?.allow_insecure_loopback);
    } catch (error) { setStatus(onboardingError(error)); return; }
    setStatus(selected === "login" ? "Signing in…" : "Creating account…");
    void run(async current => {
      const result = selected === "login" ? await login(credentials, instance) :
        await register({ ...credentials, ...(selected === "invite" ? { invite_token: token } : { signup_code: String(data.get("signup_code")).trim() }) }, instance);
      if (!current()) return;
      if (!result.ok) { setStatus(authError(result)); return; }
      if (selected === "invite") setIntent(undefined);
      const next = await getBootstrapState();
      if (!current()) return;
      if (next.instance_url !== instance) throw new Error("instance_changed");
      setState(next); setReady(next.has_token); setStatus("");
      if (!next.has_token) setStatus("Could not load the session. Sign in again.");
    });
  }
  function accept(token: string) {
    if (running) return;
    const instance = state()?.instance_url;
    if (!instance) return;
    setInviteFeedback("Accepting invitation…");
    void run(async current => {
      try {
        const result = await acceptInvitation(token, instance);
        if (!current()) return;
        setIntent(undefined);
        setInviteFeedback(result.status === "pending" ? "Invitation accepted; join request submitted." : "Invitation accepted.");
      } catch (error) {
        if (!current()) return;
        if (error instanceof HttpError && error.status === 401) sessionLost();
        else setInviteFeedback(onboardingError(error));
      }
    });
  }
  function acceptManual(event: SubmitEvent) {
    event.preventDefault();
    if (running) return;
    const form = event.currentTarget as HTMLFormElement;
    const value = String(new FormData(form).get("invite_token"));
    form.reset();
    try { accept(invitationToken(value, state()?.instance_url ?? "", state()?.allow_insecure_loopback)); }
    catch (error) { setInviteFeedback(onboardingError(error)); }
  }
  const dismiss = () => { setIntent(undefined); setMode("login"); setStatus(""); setInviteFeedback(""); };
  return <Show when={ready()} fallback={<AuthFrame>
    <Show when={state()} fallback={<><h1>Checking session…</h1><p role="status">{status()}</p><Button disabled={busy()} onClick={bootstrap}>Retry session check</Button></>}>
      <Show when={state()?.instance_url} fallback={<>
        <h1>Connect to Squelch</h1>
        <p>An instance is the server where your account and conversations live.</p>
        <Show when={candidate()} fallback={<form class={styles.form} onSubmit={connectInstance}>
          <TextField id="instance-url" label="Instance address or invitation link"><input id="instance-url" name="instance_url" type="text" placeholder="https://chat.example.com" required autocomplete="off" disabled={busy()} /></TextField>
          <Show when={status()}><p role="status" class={styles.status}>{status()}</p></Show>
          <Button type="submit" variant="primary" disabled={busy()}>Connect</Button>
          <p class={styles.accountSwitch}>Have an invitation token? Connect to your instance first.</p>
        </form>}>{destination => <>
          <p>Confirm the destination before connecting.</p><p class={styles.origin}>{destination().origin}</p>
          <Show when={destination().token}><p>Invitation provided for this instance.</p></Show>
          <Button autofocus variant="primary" disabled={busy()} onClick={() => confirmDestination(destination())}>Confirm instance</Button>
          <Button disabled={busy()} onClick={() => { setCandidate(undefined); setStatus(""); }}>Edit address</Button>
        </>}</Show>
        <Show when={candidate() && status()}><p role="status" class={styles.status}>{status()}</p></Show>
      </>}>
        <Show when={state()?.instance_url?.startsWith("http://")}><Notice>Loopback HTTP is for development. Realtime chat requires HTTPS.</Notice></Show>
        <AuthForm instance={state()?.instance_url ?? ""} native mode={mode()} busy={busy()} status={status()} ephemeral={state()?.ephemeral} inviteAvailable inviteSupplied={!!intent()} setMode={value => { setMode(value); setStatus(""); }} changeInstance={changeInstance} dismissInvite={dismiss} submit={submit} />
      </Show>
    </Show>
  </AuthFrame>}>
    <Chat instance={state()?.instance_url ?? ""} initialTicket="" signOut={signOut} changeInstance={changeInstance} sessionLost={sessionLost} invite={() => null} dismiss={dismiss}
      invitationPrompt={<Show when={intent() || inviteFeedback()}><section>
        <Show when={intent()}><h2>Community invitation</h2><p>Accept the invitation for this instance.</p><Button disabled={busy()} onClick={() => { const token = intent()?.token; if (token) accept(token); }}>Accept invitation</Button><Button disabled={busy()} onClick={dismiss}>Dismiss invitation</Button></Show>
        <p role="status">{inviteFeedback()}</p>
      </section></Show>}
      nativeInvitation={() => <Show when={!intent()}><form onSubmit={acceptManual}>
        <TextField id="manual-invite" label="Invitation URL or token"><input id="manual-invite" name="invite_token" type="password" required autocomplete="off" disabled={busy()} /></TextField>
        <Button type="submit" disabled={busy() || !!intent()}>Accept invitation</Button>
      </form></Show>} />
  </Show>;
}
