import { createEffect, onCleanup, Show } from "solid-js";
import { SettingsRail, personalPage, type SettingsPage } from "../settings/SettingsRail";
import { Icon, Avatar } from "../components/Icon";
import { Brand, Button, ConfirmAction } from "../components/primitives";
import { onboardingError } from "../onboarding/errors";
import { DeviceList } from "../account/DeviceList";
import type { ViewState } from "../bridge/types";

export function AccountStrip(props: {
  settingsPage: () => SettingsPage | undefined; selectSettings: (page?: SettingsPage) => void;
  view: () => ViewState;
  instance: string;
  reconnecting: () => boolean;
  reconnect: () => void;
  signOut: () => void;
  changeInstance?: () => void;
  sessionLost: () => void;
}) {
  const open = () => personalPage(props.settingsPage());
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
    props.selectSettings(undefined);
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
    <Show when={!props.view().synchronized}><Brand /></Show>
    <Avatar name={props.view().account_id || identity()} />
    <div class="account-context"><strong class="account-name" title={identity()}>{identity()}</strong><p role="status" title={connection()}><span class={props.view().synchronized ? "connection-dot connected" : "connection-dot"} />{connection()}</p></div>
    <div class="account-actions">
      <button ref={trigger} class="icon-button" aria-label="Account settings" title="Account settings" onClick={() => props.selectSettings("account")}><Icon name="settings" /><span class="visually-hidden">{identity()}</span></button>
    </div>
    <Show when={open()}><dialog class="account-panel modal" aria-label="Account settings" ref={element => {
        dialog = element;
        queueMicrotask(() => { if (element.isConnected) { element.showModal(); element.querySelector<HTMLButtonElement>(".account-close")?.focus(); } });
      }} onCancel={event => { event.preventDefault(); close(); }}>
        <button class="account-close icon-button settings-close" aria-label="Back to conversations" title="Close settings" onClick={close}><Icon name="close" /></button>
        <div class="settings-layout"><SettingsRail view={props.view} page={props.settingsPage()!} select={props.selectSettings} />
        <div class="account-panel-content settings-detail">
          <Show when={props.settingsPage()==="account"}>
          <section class="account-card">
            <h3>My account</h3>
            <div class="settings-person"><Avatar name={props.view().account_id || identity()} /><div><strong>{identity()}</strong><Show when={props.view().synchronized && props.view().username}><small>@{props.view().username}</small></Show></div></div>
            <div class="settings-entry"><span><strong>Instance</strong><small class="instance-origin">{props.instance}</small><small>{connection()}</small></span><Button disabled={props.reconnecting()} onClick={() => { close(); props.reconnect(); }}>Reconnect</Button></div>
            <Show when={props.view().ephemeral}><p class="muted">System keyring unavailable. Credentials are kept in memory only for this session.</p></Show>
            <div class="toolbar">
              <Show when={props.changeInstance}><ConfirmAction title="Change instance?" description="Your local session and unsent drafts will be cleared. You will return to instance setup." label="Change instance" disabled={false} confirm={() => { close(); props.changeInstance?.(); return true; }}/></Show>
              <ConfirmAction title="Sign out of this device?" description={`Sign out of ${props.instance}. Local drafts will be cleared.`} label="Sign out" disabled={false} confirm={() => { close(); props.signOut(); return true; }}/>
            </div>
          </section>
          </Show>
          <Show when={props.settingsPage()==="devices"}>
          <Show when={props.view().synchronized && props.view().account_id && scope()} keyed fallback={<p class="muted">Reconnect to manage device sessions.</p>}>
            {initial => <DeviceList instance={props.instance} current={() => open() && scope() === initial && props.view().synchronized} sessionLost={props.sessionLost}/>}
          </Show>
          </Show>
        </div></div>
      </dialog>
    </Show>
  </header>;
}
