import { Show } from "solid-js";
import { Brand, Button } from "../components/primitives";
import { onboardingError } from "../onboarding/errors";
import type { ViewState } from "../bridge/types";

export function AccountStrip(props: {
  view: () => ViewState;
  instance: string;
  reconnecting: () => boolean;
  reconnect: () => void;
  signOut: () => void;
  changeInstance?: () => void;
}) {
  const identity = () => {
    const state = props.view();
    if (!state.synchronized || !state.account_id) return "Account";
    return state.users.find(user => user.account_id === state.account_id)?.display_name
      || state.roster?.find(member => member.account_id === state.account_id)?.name
      || "Account";
  };
  return <header class="app-header">
    <Brand />
    <div class="account-context">
      <strong>{identity()}</strong>
      <small class="instance-origin">{props.instance}</small>
      <p role="status">{(props.view().connection_issue ? onboardingError(props.view().connection_issue) : props.view().error) || (props.view().synchronized ? "Connected" : "Connecting…")}</p>
      <Show when={props.view().ephemeral}><small>System keyring unavailable. Credentials are kept in memory only for this session.</small></Show>
    </div>
    <div class="account-actions">
      <Button variant="icon" disabled={props.reconnecting()} onClick={props.reconnect}>
        <svg aria-hidden="true" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M20 11a8 8 0 1 0-2 6M20 4v7h-7" /></svg>Reconnect
      </Button>
      <Show when={props.changeInstance}><button type="button" onClick={() => { if (window.confirm("Change instance? This clears the local session and returns to instance setup.")) props.changeInstance?.(); }}>Change instance</button></Show>
      <button type="button" onClick={props.signOut}>Sign out</button>
    </div>
  </header>;
}
