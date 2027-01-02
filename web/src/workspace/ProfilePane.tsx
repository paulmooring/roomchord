import { Show } from "solid-js";
import type { JSX } from "@solidjs/web";
import type { Member, Participant } from "../bridge/types";
import { Avatar, Icon } from "../components/Icon";

export function ProfilePane(props: {
  person: Participant;
  member?: Member;
  self: boolean;
  busy: boolean;
  close: () => void;
  message: () => void;
  covered: boolean;
  headerStart?: () => JSX.Element;
  headerEnd?: () => JSX.Element;
}) {
  return <div class="message-pane thread-pane profile-pane" role="region" aria-label="User profile" inert={props.covered}>
    <header class="pane-header">{props.headerStart?.()}<div class="pane-heading"><h2 tabindex={-1}>Profile</h2></div>
      <button class="icon-button" aria-label="Close profile" title="Close profile" onClick={props.close}><Icon name="close"/></button>{props.headerEnd?.()}</header>
    <div class="profile-content"><Avatar name={props.person.account_id}/><h3>{props.person.display_name}</h3>
      <Show when={props.member}><p class="muted">{props.member?.owner ? "Owner" : props.member?.moderator ? "Moderator" : "Member"}</p></Show>
      <Show when={!props.self}><button class="primary-action" disabled={props.busy} onClick={props.message}>Message</button></Show>
    </div>
  </div>;
}
