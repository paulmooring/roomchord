import { createEffect, For, onCleanup, Show } from "solid-js";
import type { JSX } from "@solidjs/web";
import type { ActionKind, Member, ViewState } from "../bridge/types";
import type { Editor } from "../workspace/types";
import { Avatar, Icon } from "../components/Icon";
import { communityPages, SettingsRail, type SettingsPage } from "../settings/SettingsRail";
import { FeedbackBanner } from "../components/FeedbackBanner";
import { ConfirmAction } from "../components/primitives";
import { IncomingInvitations } from "./IncomingInvitations";
import { InvitationManager } from "./InvitationManager";
import { ReviewQueue } from "./ReviewQueue";

export function CommunityAdmin(props: {
  page:SettingsPage; select:(page:SettingsPage)=>void; view:()=>ViewState; action:(kind:ActionKind,target?:string,enabled?:boolean)=>void;
  close:()=>void; edit:(kind:Editor["kind"],id?:string,scopeType?:Editor["scopeType"])=>void;
  sessionLost:()=>void; instance:string; nativeInvitation?:()=>JSX.Element;
}) {
  const view=props.view;
  const generation=view().generation, account=view().account_id;
  let alive=true;
  let dialog!:HTMLDialogElement;
  const trigger=document.activeElement as HTMLElement|null;
  const current=()=>alive&&view().synchronized&&view().generation===generation&&view().account_id===account;
  onCleanup(()=>{alive=false;dialog?.close();if(trigger?.isConnected)trigger.focus({preventScroll:true});});
  const busy=()=>view().action_busy;
  const channels=()=>[...view().uncategorized_channels,...view().categories.flatMap(category=>category.channels)];
  createEffect(() => communityPages(view()).some(page => page.id === props.page), allowed => {
    if (!allowed && current()) props.select(view().community ? "overview" : "incoming");
  });
  function memberAction(kind:ActionKind,row:Member,enabled?:boolean) {
    if(!current()||busy())return false;
    const target=view().roster?.find(member=>member.account_id===row.account_id);
    if(!target||!(kind==="mod"?target.toggle_mod:kind==="remove"?target.remove:target.transfer))return false;
    if(kind==="mod"&&target.moderator===enabled)return false;
    props.action(kind,target.account_id,enabled);
    return true;
  }
  return <dialog class="community-admin modal" aria-label="Community settings" ref={element=>{
    dialog=element;queueMicrotask(()=>{if(element.isConnected&&current()){element.showModal();element.querySelector<HTMLButtonElement>(".admin-close")?.focus();}});
  }} onCancel={event=>{event.preventDefault();props.close();}}>
    <button class="admin-close icon-button settings-close" type="button" aria-label="Back to conversations" title="Close settings" onClick={props.close}><Icon name="close" /></button>
    <div class="settings-layout">
      <SettingsRail view={view} page={props.page} select={props.select} />
      <div class="admin-content settings-detail">
        <FeedbackBanner text={view().feedback ? "Community action: "+view().feedback : ""} identity={view().command_outcome?.request_id} temporary={view().feedback==="Action completed"} />
        <Show when={view().community && props.page === "overview"}>
          <section class="admin-card" id="admin-overview"><h3>Community</h3>
            <p class="muted">{view().community?.name} · {props.instance.replace(/^https?:\/\//, "")}</p>
            <div class="settings-entry"><div><strong>Your role</strong><small>{view().owner?"Owner":view().roster?.find(m=>m.account_id===view().account_id)?.moderator?"Moderator":"Member"}</small></div></div>
            <Show when={view().settings&&view().community?.settings.approval_required!==undefined} fallback={<p>Membership approval is {view().community?.settings.approval_required?"required":"automatic with an invitation"}.</p>}>
              <label class="settings-entry"><span><strong>Approval required</strong><small>New members need moderator approval after accepting an invitation.</small></span><input type="checkbox" checked={view().community?.settings.approval_required} disabled={busy()} onChange={e=>{
                const value=e.currentTarget.checked;e.currentTarget.checked=!!view().community?.settings.approval_required;
                if(current()&&view().settings&&!busy())props.action("settings","",value);
              }}/></label>
            </Show>
            <h4 class="settings-kicker">Membership</h4><p class="muted">People still need an invitation when approval is disabled.</p>
            <Show when={view().leave}><ConfirmAction title="Leave community?" description={`Leave ${view().community?.name}. You will lose access to its channels and threads and need a new invitation to rejoin. Private direct messages remain available.`} label="Leave community" disabled={busy()} confirm={()=>{if(!current()||!view().leave||busy())return false;props.action("leave");return true;}}/></Show>
          </section>
        </Show>
        <Show when={view().community && props.page === "members"}>
          <section class="admin-card" id="admin-members">
            <h3>Members</h3><p class="muted">{view().roster?.length??0} members · {view().community?.name}</p>
            <ul class="admin-list"><For each={view().roster??[]} keyed={row=>row.account_id}>{row=><li>
              <div class="settings-person"><Avatar name={row().account_id}/><div><strong>{row().name}</strong><small>{row().owner?"Owner":row().moderator?"Mod":"User"}{row().account_id===view().account_id?" · You":""}</small></div></div>
              <div class="toolbar">
                <Show when={row().toggle_mod&&(row().moderator?"demote":"promote")} keyed>{mode=><ConfirmAction title={mode==="demote"?"Demote moderator?":"Promote member?"} description={mode==="demote"?`Remove moderator privileges from ${row().name}. They retain User membership.`:`Grant moderator privileges to ${row().name}. They can review requests and moderate within policy.`} label={mode==="demote"?"Demote Mod":"Promote to Mod"} disabled={busy()||!row().toggle_mod} confirm={()=>memberAction("mod",row(),mode==="promote")}/>}</Show>
                <Show when={row().remove}><ConfirmAction title="Remove member?" description={`Remove ${row().name} from ${view().community?.name}. Their access to its channels and threads will end.`} label="Remove" disabled={busy()||!row().remove} confirm={()=>memberAction("remove",row())}/></Show>
                <Show when={row().transfer}><ConfirmAction title="Transfer ownership?" description={`Transfer ownership to ${row().name}. You will become Mod + User and lose owner-only controls.`} label="Transfer ownership" disabled={busy()||!row().transfer} confirm={()=>memberAction("transfer",row())}/></Show>
              </div>
            </li>}</For></ul>
          </section>
        </Show>
        <Show when={view().invite&&view().community&&props.page==="invitations"}><InvitationManager view={view} current={current} instance={props.instance} sessionLost={props.sessionLost}/></Show>
        <Show when={props.page==="incoming"}><IncomingInvitations current={current} sessionLost={props.sessionLost}/></Show>
        <Show when={props.nativeInvitation && props.page==="incoming"}><section class="admin-card"><h3>Accept a link invitation</h3>{props.nativeInvitation?.()}</section></Show>
        <Show when={view().review&&view().community&&props.page==="review"}><ReviewQueue view={view} current={current} sessionLost={props.sessionLost}/></Show>
        <Show when={props.page==="channels" && communityPages(view()).some(page=>page.id==="channels")}>
          <section class="admin-card" id="admin-channels"><header><h3>Channels &amp; access</h3>
            <Show when={view().can_manage_channels}><div class="toolbar"><button disabled={busy()} onClick={()=>props.edit("category")}>New category</button><button disabled={busy()} onClick={()=>props.edit("channel")}>New channel</button></div></Show>
          </header>
          <ul class="admin-list"><For each={view().categories} keyed={category=>category.id}>{category=><li>
            <span>{category().name} · {category().access_mode}</span><Show when={category().can_manage}><div class="toolbar"><button disabled={busy()} onClick={()=>props.edit("category",category().id)}>Edit category</button><button disabled={busy()} onClick={()=>props.edit("scope",category().id,"category")}>Roles</button></div></Show>
          </li>}</For>
          <For each={channels()} keyed={channel=>channel.id}>{channel=><li>
            <div><strong># {channel().name}</strong><small> · {channel().access_mode??"community"}{channel().archived?" · Archived":!channel().can_send?" · Read only":""}</small></div>
            <Show when={channel().can_manage}><div class="toolbar"><button disabled={busy()} onClick={()=>props.edit("channel",channel().id)}>Edit channel</button><button disabled={busy()} onClick={()=>props.edit("scope",channel().id,"channel")}>Roles</button></div></Show>
          </li>}</For></ul>
          </section>
        </Show>
      </div>
    </div>
  </dialog>;
}
