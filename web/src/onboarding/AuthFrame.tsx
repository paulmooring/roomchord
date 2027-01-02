import { Show } from "solid-js";
import type { JSX } from "@solidjs/web";
import { Icon } from "../components/Icon";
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
    <p class={styles.origin}><Icon name="hash" />{props.instance}</p>
    <h1>{props.mode === "login" ? "Welcome back" : props.mode === "reset" ? "Reset password" : "Create your account"}</h1>
    <Show when={props.ephemeral}><Notice>System keyring unavailable. Credentials are kept in memory only for this session. Sign in again after quitting.</Notice></Show>
    <Show when={props.mode === "signup" || props.mode === "invite"}>
      <div class={styles.modes} aria-label="Registration method">
        <Show when={props.inviteAvailable}><button type="button" aria-label="Register with invitation" disabled={props.busy} aria-pressed={props.mode === "invite" ? "true" : "false"} onClick={() => props.setMode("invite")}>Invitation</button></Show>
        <button type="button" aria-label="Register with signup code" disabled={props.busy} aria-pressed={props.mode === "signup" ? "true" : "false"} onClick={() => props.setMode("signup")}>Signup code</button>
      </div>
    </Show>
    <Show when={props.inviteSupplied}><div class={styles.invite}><p>Invitation added for this instance.</p><Button disabled={props.busy} onClick={props.dismissInvite}>Dismiss invitation</Button></div></Show>
    <Show when={props.mode} keyed>{mode =>
      <form class={styles.form} onSubmit={props.submit}>
        <Show when={mode === "signup"}><TextField id="signup-code" label="Signup code"><input id="signup-code" name="signup_code" type="password" placeholder="Enter your code" autocomplete="off" required disabled={props.busy}/></TextField></Show>
        <Show when={props.native && mode === "invite" && !props.inviteSupplied}><TextField id="invite-token" label="Invitation URL or token"><input id="invite-token" name="invite_token" type="password" placeholder="Paste your invitation" autocomplete="off" required disabled={props.busy}/></TextField></Show>
        <TextField id="username" label="Username"><input id="username" name="username" placeholder="Your local username" required autocomplete="username" disabled={props.busy} /></TextField>
        <Show when={mode === "reset"} fallback={<TextField id="password" label="Password"><input id="password" name="password" type="password" placeholder="Enter your password" required autocomplete={mode === "login" ? "current-password" : "new-password"} disabled={props.busy}/></TextField>}>
          <p class="muted">Ask your instance operator for a reset code. Resetting your password signs out every device.</p>
          <TextField id="reset-code" label="Operator code"><input id="reset-code" name="code" type="password" required autocomplete="off" disabled={props.busy}/></TextField>
          <TextField id="new-password" label="New password"><input id="new-password" name="new_password" type="password" required autocomplete="new-password" disabled={props.busy}/></TextField>
        </Show>
        <Show when={mode === "login"}><button class={styles.resetLink} type="button" disabled={props.busy} onClick={() => props.setMode("reset")}>Reset password</button></Show>
        <Show when={props.status}><p role="status" class={styles.status}>{props.status}</p></Show>
        <Button type="submit" variant="primary" disabled={props.busy || (mode === "invite" && !props.inviteAvailable)}>
          {mode === "reset" ? "Reset and return to sign in" : mode === "login" ? props.native ? "Sign in" : "Connect" : "Register"}{props.ephemeral && mode !== "reset" ? " (memory only)" : ""}
        </Button>
      </form>
    }</Show>
    <div class={styles.accountSwitch}>
      <Show when={props.mode === "login"} fallback={<span>Already registered? <button type="button" class={styles.link} disabled={props.busy} onClick={() => props.setMode("login")}>Sign in</button></span>}>
        <span>New to this instance? <button type="button" class={styles.link} disabled={props.busy} onClick={() => props.setMode(props.inviteAvailable ? "invite" : "signup")}>Create account</button></span>
      </Show>
    </div>
    <Show when={props.changeInstance}><button class={styles.changeInstance} type="button" disabled={props.busy} onClick={props.changeInstance}>Change instance</button></Show>
  </>;
}
