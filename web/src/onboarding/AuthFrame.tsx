import { Show } from "solid-js";
import type { JSX } from "@solidjs/web";
import { Button, Notice, TextField } from "../components/primitives";
import mark from "../assets/branding/mark-signal.svg";
import wordmark from "../assets/branding/wordmark.svg";
import styles from "./auth.module.css";
import type { AuthMode } from "./types";

export function AuthFrame(props: { children: JSX.Element }) {
  return <div class={`auth-screen ${styles.frame}`}>
    <div class={styles.art} aria-hidden="true">
      <div class={styles.lockup}><img class={styles.mark} src={mark} alt="" /><img class={styles.wordmark} src={wordmark} alt="" /><p>Own your signal</p></div>
    </div>
    <div class={styles.content}><div class={styles.card}>{props.children}</div></div>
  </div>;
}

export function AuthForm(props: {
  instance: string; mode: AuthMode; busy: boolean; status: string; ephemeral?: boolean;
  inviteAvailable: boolean; inviteSupplied?: boolean; native?: boolean;
  setMode: (mode: AuthMode) => void; changeInstance?: () => void;
  dismissInvite?: () => void; submit: (event: SubmitEvent) => void;
}) {
  return <>
    <p class={styles.origin}>{props.instance}</p>
    <h1>{props.mode === "login" ? "Sign in" : props.mode === "signup" ? "Register with signup code" : props.mode === "reset" ? "Reset password" : "Register with invitation"}</h1>
    <Show when={props.ephemeral}><Notice>System keyring unavailable. Credentials are kept in memory only for this session. Sign in again after quitting.</Notice></Show>
    <div class={styles.modes} aria-label="Account options">
      <Button disabled={props.busy} aria-pressed={props.mode === "login" ? "true" : "false"} onClick={() => props.setMode("login")}>Sign in</Button>
      <Button disabled={props.busy} aria-pressed={props.mode === "signup" ? "true" : "false"} onClick={() => props.setMode("signup")}>Register with signup code</Button>
      <Button disabled={props.busy} aria-pressed={props.mode === "reset" ? "true" : "false"} onClick={() => props.setMode("reset")}>Reset password</Button>
      <Show when={props.inviteAvailable}><Button disabled={props.busy} aria-pressed={props.mode === "invite" ? "true" : "false"} onClick={() => props.setMode("invite")}>Register with invitation</Button></Show>
    </div>
    <Show when={props.inviteSupplied}><div class={styles.invite}><p>Invitation added for this instance.</p><Button disabled={props.busy} onClick={props.dismissInvite}>Dismiss invitation</Button></div></Show>
    <Show when={props.mode} keyed>{mode =>
      <form class={styles.form} onSubmit={props.submit}>
        <TextField id="username" label="Username"><input id="username" name="username" required autocomplete="username" disabled={props.busy} /></TextField>
        <Show when={mode === "reset"} fallback={<TextField id="password" label="Password"><input id="password" name="password" type="password" required autocomplete={mode === "login" ? "current-password" : "new-password"} disabled={props.busy}/></TextField>}>
          <p class="muted">Ask your instance operator for a reset code. Resetting your password signs out every device.</p>
          <TextField id="reset-code" label="Operator code"><input id="reset-code" name="code" type="password" required autocomplete="off" disabled={props.busy}/></TextField>
          <TextField id="new-password" label="New password"><input id="new-password" name="new_password" type="password" required autocomplete="new-password" disabled={props.busy}/></TextField>
        </Show>
        <Show when={mode === "signup"}><TextField id="signup-code" label="Signup code"><input id="signup-code" name="signup_code" type="password" autocomplete="off" required disabled={props.busy}/></TextField></Show>
        <Show when={props.native && mode === "invite" && !props.inviteSupplied}><TextField id="invite-token" label="Invitation URL or token"><input id="invite-token" name="invite_token" type="password" autocomplete="off" required disabled={props.busy}/></TextField></Show>
        <Button type="submit" variant="primary" disabled={props.busy || (mode === "invite" && !props.inviteAvailable)}>
          {mode === "reset" ? "Reset and return to sign in" : mode === "login" ? props.native ? "Sign in" : "Connect" : "Register"}{props.ephemeral && mode !== "reset" ? " (memory only)" : ""}
        </Button>
      </form>
    }</Show>
    <p role="status" class={styles.status}>{props.status}</p>
    <Show when={props.changeInstance}><Button disabled={props.busy} onClick={props.changeInstance}>Change instance</Button></Show>
  </>;
}
