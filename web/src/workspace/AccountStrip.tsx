import { createEffect, createSignal, onCleanup, Show } from "solid-js";
import { Brand, Button, ConfirmAction } from "../components/primitives";
import { onboardingError } from "../onboarding/errors";
import { DeviceList } from "../account/DeviceList";
import type { ViewState } from "../bridge/types";

export function AccountStrip(props: {
  view: () => ViewState;
  instance: string;
  reconnecting: () => boolean;
  reconnect: () => void;
  signOut: () => void;
  changeInstance?: () => void;
  sessionLost: () => void;
}) {
  const [open, setOpen] = createSignal(false);
  let trigger!: HTMLButtonElement;
  let dialog: HTMLDialogElement | undefined;
  const identity = () => {
    const state = props.view();
    if (!state.synchronized || !state.account_id) return "Account";
    return state.users.find(user => user.account_id === state.account_id)?.display_name
      || state.roster?.find(member => member.account_id === state.account_id)?.name
      || state.username || "Account";
  };
  const connection = () => (props.view().connection_issue ? onboardingError(props.view().connection_issue) : props.view().error)
    || (props.view().synchronized ? "Connected" : "Connecting…");
  function close() {
    dialog?.close();
    setOpen(false);
    if (trigger?.isConnected) trigger.focus({ preventScroll: true });
  }
  const scope = () => JSON.stringify([props.instance, props.view().account_id, props.view().generation, props.view().synchronized]);
  let lastAccount = props.view().account_id;
  createEffect(() => props.view().account_id, account => {
    if (account && lastAccount && account !== lastAccount) close();
    if (account) lastAccount = account;
  });
  onCleanup(() => dialog?.close());
  return <header class="app-header">
    <Brand />
    <div class="account-context"><p role="status">{connection()}</p></div>
    <div class="account-actions">
      <Button ref={trigger} variant="icon" aria-label="Account settings" onClick={() => setOpen(true)}><svg aria-hidden="true" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><circle cx="12" cy="8" r="4"/><path d="M4 21v-2a8 8 0 0 1 16 0v2"/></svg><span class="account-name" title={identity()}>{identity()}</span><span aria-hidden="true">▾</span></Button>
    </div>
    <Show when={open()}><dialog class="account-panel modal" aria-label="Account settings" ref={element => {
        dialog = element;
        queueMicrotask(() => { if (element.isConnected) { element.showModal(); element.querySelector<HTMLButtonElement>(".account-close")?.focus(); } });
      }} onCancel={event => { event.preventDefault(); close(); }}>
        <header class="account-panel-header"><h2>My account</h2><button class="account-close" onClick={close}>Back to conversations</button></header>
        <div class="account-panel-content">
          <section class="account-card">
            <h3>{identity()}</h3>
            <Show when={props.view().synchronized && props.view().username}><p>@{props.view().username}</p></Show>
            <p class="muted instance-origin">{props.instance}</p>
            <p>{connection()}</p>
            <Show when={props.view().ephemeral}><p class="muted">System keyring unavailable. Credentials are kept in memory only for this session.</p></Show>
            <div class="toolbar">
              <Button disabled={props.reconnecting()} onClick={() => { close(); props.reconnect(); }}>Reconnect</Button>
              <Show when={props.changeInstance}><ConfirmAction title="Change instance?" description="Your local session and unsent drafts will be cleared. You will return to instance setup." label="Change instance" disabled={false} confirm={() => { close(); props.changeInstance?.(); return true; }}/></Show>
              <ConfirmAction title="Sign out of this device?" description={`Sign out of ${props.instance}. Local drafts will be cleared.`} label="Sign out" disabled={false} confirm={() => { close(); props.signOut(); return true; }}/>
            </div>
          </section>
          <Show when={props.view().synchronized && props.view().account_id && scope()} keyed fallback={<p class="muted">Reconnect to manage device sessions.</p>}>
            {initial => <DeviceList instance={props.instance} current={() => open() && scope() === initial && props.view().synchronized} sessionLost={props.sessionLost}/>}
          </Show>
        </div>
      </dialog>
    </Show>
  </header>;
}
