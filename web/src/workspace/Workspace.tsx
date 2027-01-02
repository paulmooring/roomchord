import { createEffect, createSignal, onCleanup, Show } from "solid-js";
import type { JSX } from "@solidjs/web";
import type { ActionKind, SearchMatch, ViewState } from "../bridge/types";
import type { ChatActions, Editor } from "./types";
import { type SettingsPage, personalPage } from "../settings/SettingsRail";
import { Icon } from "../components/Icon";
import { Navigator } from "./Navigator";
import { ProfilePane } from "./ProfilePane";
import { PendingThread } from "./PendingThread";
import { Search, Pins } from "./Search";
import { MessagePane } from "./MessagePane";
import type { ConversationMemory } from "./ConversationMemory";
import { PrivateConversationEditor } from "./PrivateConversationEditor";
import { CommunityAdmin } from "../community/CommunityAdmin";
import { ConversationEditor } from "./ConversationEditor";

export function Workspace(props: { settingsPage: () => SettingsPage | undefined; selectSettings: (page?: SettingsPage) => void; view: () => ViewState; actions: ChatActions; previouslySelected: () => boolean; memory: ConversationMemory; action: (kind: ActionKind, target?: string, enabled?: boolean) => void; sessionLost:()=>void; instance:string; nativeInvitation?:()=>JSX.Element }) {
  const [editor, setEditor] = createSignal<Editor>();
  let editorTrigger: HTMLElement | undefined;
  let adminTrigger!: HTMLButtonElement;
  function closeEditor(item: Editor) {
    if (editor() !== item) return;
    const trigger = editorTrigger;
    editorTrigger = undefined;
    setEditor(undefined);
    queueMicrotask(() => {
      if (editor()) return;
      if (trigger?.isConnected && !trigger.closest("[hidden], [inert]") && !trigger.matches(":disabled") && trigger.getClientRects().length) trigger.focus({preventScroll:true});
      else if (opener()?.isConnected) opener()?.focus({preventScroll:true});
    });
  }
  const adminOpen = () => !!props.settingsPage() && !personalPage(props.settingsPage());
  function openAdmin(section?: SettingsPage) { props.selectSettings(section ?? (props.view().community ? "overview" : "incoming")); }
  const [collapsed, setCollapsed] = createSignal(false);
  const [sections, setSections] = createSignal<ReadonlySet<string>>(new Set<string>());
  function toggleSection(key: string, expanded?: boolean) {
    setSections(previous => {
      const next = new Set(previous);
      if (expanded ?? previous.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  }
  const query = window.matchMedia("(max-width: 960px)");
  const [compact, setCompact] = createSignal(query.matches);
  const [drawer, setDrawer] = createSignal(false);
  const opener = () => document.querySelector<HTMLButtonElement>("#navigation-toggle");
  let navigationDialog: HTMLDialogElement | undefined;
  const view = props.view;
  props.memory.reconcile(view());
  const actions: ChatActions = {
    ...props.actions,
    richView: view,
    replyTo,
    profile:openProfile,
    canProfile:id=>!!knownPerson(id),
    closeThread: () => {
      const thread = view().active_thread;
      const messageId = thread?.parent_message_id ?? view().active_conversation?.messages.find(message => message.thread?.id === thread?.id)?.message_id;
      if (messageId) {
        // Wait for the authoritative view to make the compact parent visible.
        restoreThreadFocus = messageId;
      }
      props.actions.closeThread();
    }
  };
  let restoreThreadFocus: string | undefined;
  createEffect(() => view().active_thread?.id, id => {
    if (!id && restoreThreadFocus) {
      const messageId = restoreThreadFocus;
      restoreThreadFocus = undefined;
      requestAnimationFrame(() => {
        // An explicit focus change made while the view was settling wins.
        const focused = document.activeElement;
        if (focused && focused !== document.body && focused.isConnected && !focused.closest(".thread-pane")) return;
        const row = document.querySelector<HTMLElement>(`.conversation-slot [data-message-id="${CSS.escape(messageId)}"]`);
        (row?.querySelector<HTMLElement>(".thread-chip") ?? row ?? document.querySelector<HTMLElement>(".conversation-slot .pane-header h2"))?.focus({preventScroll:true});
      });
    } else if (id && compact()) {
      requestAnimationFrame(() => {
        if (view().active_thread?.id === id && compact() && !document.activeElement?.closest(".thread-pane")) {
          document.querySelector<HTMLElement>(".thread-pane .thread-back")?.focus({preventScroll:true});
        }
      });
    }
  });
  const channels = () => [...view().uncategorized_channels, ...view().categories.flatMap(category => category.channels)];
  const busy = () => view().action_busy;
  const sessionKey = () => JSON.stringify([view().account_id, view().generation]);
  type PendingReply = { parent: string; message: string; session: string };
  const [pendingReply,setPendingReply] = createSignal<PendingReply>();
  const [profileId,setProfileId] = createSignal<string>();
  function knownPerson(id:string) {
    const state=view();
    const known=state.users.find(user=>user.account_id===id) ?? state.active_conversation?.participants.find(user=>user.account_id===id)
      ?? state.active_thread?.participants.find(user=>user.account_id===id)
      ?? [...state.dms,...state.group_dms].flatMap(conversation=>conversation.participants).find(user=>user.account_id===id);
    const member=state.roster?.find(user=>user.account_id===id);
    return known ?? (member ? {account_id:member.account_id,display_name:member.name} : undefined);
  }
  const profilePerson = () => profileId() ? knownPerson(profileId()!) : undefined;
  function openProfile(id:string) {
    if(!knownPerson(id))return;
    const hadPending=!!pendingReply();
    clearPending();
    if(view().active_thread||hadPending)props.actions.closeThread();
    closeDrawer(false);
    setProfileId(id);
    queueMicrotask(()=>document.querySelector<HTMLElement>(".profile-pane h2")?.focus({preventScroll:true}));
  }
  function closeProfile() { setProfileId(undefined); queueMicrotask(()=>document.querySelector<HTMLElement>(".conversation-slot .pane-header h2")?.focus({preventScroll:true})); }
  createEffect(()=>({id:profileId(),person:profilePerson()}),state=>{if(state.id && !state.person)setProfileId(undefined);});

  const [replyWaiting,setReplyWaiting] = createSignal(false);
  const [replyError,setReplyError] = createSignal("");
  let firstReply: { target: PendingReply; body: string; previousOutcome?: string } | undefined;
  let openingThread: string | undefined;
  const pendingMessage = () => {
    const pending = pendingReply();
    const conversation = view().active_conversation;
    return pending && conversation?.id === pending.parent ? conversation.messages.find(message=>message.message_id===pending.message) : undefined;
  };
  function clearPending() {
    const target=pendingReply();
    if(target)props.memory.discardEmptyReply(target.parent,target.message);
    setPendingReply(undefined); setReplyWaiting(false); setReplyError(""); firstReply=undefined; openingThread=undefined;
  }
  function closePending() {
    const messageId=pendingReply()?.message;
    clearPending();
    // Invalidate the Rust core's pending navigation revision even when
    // creation was already submitted and cannot be canceled.
    props.actions.closeThread();
    queueMicrotask(()=>{const row=messageId&&document.querySelector<HTMLElement>(`.conversation-slot [data-message-id="${CSS.escape(messageId)}"]`);(row || document.querySelector<HTMLElement>(".conversation-slot .pane-header h2"))?.focus({preventScroll:true});});
  }
  function replyTo(conversationId:string,messageId:string) {
    const conversation=view().active_conversation;
    const message=conversation?.id===conversationId ? conversation.messages.find(row=>row.message_id===messageId) : undefined;
    if (!message) return;
    setProfileId(undefined);
    if (message.thread) {
      const draft=props.memory.replyDraft(conversationId,messageId);
      if(draft.draft()) {
        const actual=props.memory.get(message.thread.id);
        actual.change(actual.draft() ? actual.draft()+"\n"+draft.draft() : draft.draft());
      }
      props.memory.forgetReply(conversationId,messageId);
      clearPending(); props.actions.openThread(message.thread.id); return;
    }
    if (!message.can_start_thread || busy()) return;
    if(view().active_thread) props.actions.closeThread();
    clearPending();
    setPendingReply({parent:conversationId,message:messageId,session:sessionKey()});
    queueMicrotask(()=>document.querySelector<HTMLTextAreaElement>(".thread-pane textarea")?.focus({preventScroll:true}));
  }
  async function sendFirstReply(body:string) {
    const target=pendingReply(), message=pendingMessage();
    if (!target || !message || replyWaiting() || busy() || target.session!==sessionKey()) return false;
    firstReply={target,body,previousOutcome:view().command_outcome?.request_id};
    setReplyWaiting(true); setReplyError("");
    if (message.thread) { openingThread=message.thread.id; props.actions.openThread(message.thread.id); }
    else if (!message.can_start_thread || !await props.actions.command({type:"create_thread",parent_conversation_id:target.parent,parent_message_id:target.message,name:"Replies"})) {
      if (pendingReply()===target) { firstReply=undefined;setReplyWaiting(false);setReplyError("Could not open this thread. Check access and try again."); }
    }
    // The provisional composer retains its draft until the authoritative
    // thread arrives; it never sends to a provisional ID.
    return false;
  }
  createEffect(() => ({ target:pendingReply(), message:pendingMessage(), state:view() }), snapshot=>{
    const {target,message,state}=snapshot;
    if(!target)return;
    if(!state.synchronized || target.session!==sessionKey() || !message || (!message.thread && !message.can_start_thread)) {
      props.memory.forgetReply(target.parent,target.message);
      clearPending(); return;
    }
    const active=state.active_thread;
    if(active && (active.parent_message_id===target.message || message.thread?.id===active.id)) {
      const draft=props.memory.replyDraft(target.parent,target.message);
      const body=draft.draft();
      const actual=props.memory.get(active.id);
      const attempt=firstReply;
      const submitted=attempt?.target===target?attempt.body:undefined;
      const focused=document.activeElement?.closest(".thread-pane");
      const existing=actual.draft();
      if(body && !existing) actual.change(body);
      else if(body && !submitted) actual.change(existing+"\n"+body);
      const revision=actual.revision();
      props.memory.forgetReply(target.parent,target.message);
      clearPending();
      if(submitted && active.can_send && !active.archived && !active.parent_archived) {
        actual.setSubmitting(true);
        void Promise.resolve(props.actions.send(active.id,submitted)).then(accepted=>{
          if(!actual.active())return;
          if(accepted && actual.revision()===revision && actual.draft()===submitted) actual.change("");
          else if(!accepted && actual.draft()!==submitted) actual.change(actual.draft() ? actual.draft()+"\n"+submitted : submitted);
        }).finally(()=>{if(actual.active()) actual.setSubmitting(false);});
      }
      if(focused) queueMicrotask(()=>document.querySelector<HTMLTextAreaElement>(".thread-pane textarea")?.focus({preventScroll:true}));
      return;
    }
    if(message.thread && openingThread!==message.thread.id) {
      openingThread=message.thread.id;
      props.actions.openThread(message.thread.id);
    }
    const outcome=state.command_outcome;
    if(firstReply && outcome?.request_id!==firstReply.previousOutcome && outcome?.kind==="thread_created" && !outcome.ok && !outcome.message.includes("already exists")) {
      firstReply=undefined;setReplyWaiting(false);setReplyError(outcome.message);
    } else if(firstReply && state.feedback==="Action outcome unknown") {
      firstReply=undefined;setReplyWaiting(false);setReplyError("Thread creation is still uncertain. Your reply has been kept.");
    }
  });

  createEffect(() => {
    const pane = view().active_conversation;
    if (!pane) return "";
    const category = view().categories.find(item => item.channels.some(channel => channel.id === pane.id));
    const section = pane.kind === "channel" ? (category ? `category:${category.id}` : "uncategorized") : "direct";
    return JSON.stringify([pane.id, section]);
  }, selection => {
    if (selection) toggleSection(JSON.parse(selection)[1], true);
  });
  function closeDrawer(restoreFocus = true) {
    const wasOpen = drawer();
    navigationDialog?.close();
    setDrawer(false);
    if (wasOpen && restoreFocus) { opener()?.focus(); queueMicrotask(() => opener()?.focus({preventScroll:true})); }
  }
  function resize(event: MediaQueryListEvent) {
    const restoreFocus = drawer() || (event.matches && !!document.activeElement?.closest(".sidebar"));
    closeDrawer(false);
    setCompact(event.matches);
    if (restoreFocus) queueMicrotask(() => opener()?.focus({ preventScroll: true }));
  }
  query.addEventListener("change", resize);
  onCleanup(() => {
    query.removeEventListener("change", resize);
    navigationDialog?.close();
  });
  function edit(kind: Editor["kind"], id?: string, scopeType?: Editor["scopeType"]) {
    editorTrigger = adminOpen() ? adminTrigger : drawer() ? opener() ?? undefined : document.activeElement as HTMLElement;
    closeDrawer(false);
    props.selectSettings(undefined);
    setEditor({ kind, id, scopeType });
  }
  function select(id: string) {
    clearPending();
    setProfileId(undefined);
    closeDrawer();
    editorTrigger = undefined;
    setEditor(undefined);
    actions.select(id);
  }
  function toggle() {
    if (compact()) setDrawer(true);
    else { setCollapsed(value => !value); queueMicrotask(() => opener()?.focus({ preventScroll: true })); }
  }
  const showSidebar = () => !compact() && !collapsed();
  const threadOnly = () => compact() && (!!view().active_thread || !!pendingReply() || !!profilePerson());
  const navigationToggle = () => <button class="icon-button" type="button" id="navigation-toggle"
    aria-label={compact() ? "Open navigation" : showSidebar() ? "Hide navigation" : "Show navigation"}
    title={compact() ? "Open navigation" : showSidebar() ? "Hide navigation" : "Show navigation"}
    aria-expanded={(compact() ? drawer() : showSidebar()) ? "true" : "false"} onClick={toggle}><Icon name="panel" /></button>;
  const skip = () => <button class="skip-conversation" type="button" onClick={() => document.querySelector<HTMLElement>(threadOnly() ? ".thread-pane .pane-header h2" : ".conversation-slot .pane-header h2, .conversation-slot .empty-pane h2")?.focus({preventScroll:true})}>Go to conversation</button>;
  const settings = () => <button class="icon-button" ref={adminTrigger} type="button" aria-label="Community settings" title="Community settings" onClick={() => openAdmin()}><Icon name="settings" /></button>;
  const navigator = (isDrawer = false) => <Navigator view={view} select={select} command={actions.command} profile={openProfile} edit={edit} collapsed={sections} toggle={toggleSection}
    header={isDrawer ? undefined : navigationToggle()} instance={props.instance}
    openCommunity={() => { closeDrawer(false); openAdmin(); }} skip={isDrawer ? undefined : skip()} />;
  const headerStart = () => <Show when={!showSidebar() && !threadOnly()}>{navigationToggle()}{skip()}</Show>;
  const [dismissedMention,setDismissedMention]=createSignal<string>();
  function openSearchResult(row:Pick<SearchMatch,"conversation_id"|"message_id">) {
    if(!view().accessible_conversation_ids?.includes(row.conversation_id))return;
    clearPending();setProfileId(undefined);closeDrawer();
    void actions.command({type:"locate_message",conversation_id:row.conversation_id,message_id:row.message_id});
  }
  const headerEnd = () => <Show when={!threadOnly()}><Search view={view} actions={actions} open={openSearchResult}/><Show when={view().active_conversation?.id} keyed>{id=><Pins view={view} actions={actions} id={id} open={openSearchResult}/>}</Show>{settings()}<Show when={view().community && view().active_conversation?.kind === "channel"}><button type="button" class="header-members" aria-label="Members" onClick={() => openAdmin("members")}><Icon name="group" /><span>Members</span></button></Show></Show>;
  const threadHeaderStart = () => <Show when={threadOnly()}>{navigationToggle()}{skip()}</Show>;
  const threadHeaderEnd = () => <><Show when={view().active_thread?.id} keyed>{id=><Pins id={id} view={view} actions={actions} open={openSearchResult}/>}</Show><Show when={threadOnly()}>{settings()}</Show></>;

  return <div class="workspace-frame">
    <Show when={view().mention_notice?.message_id!==dismissedMention() && view().mention_notice}>{mention=><div class="action-feedback" role="status">You were mentioned. <button onClick={()=>{openSearchResult(mention());setDismissedMention(mention().message_id);}}>View message</button><button aria-label="Dismiss mention" onClick={()=>setDismissedMention(mention().message_id)}>×</button></div>}</Show>
    <Show when={view().active_conversation && view().state !== "member"}>
      <p role="status" class="action-feedback">{view().state === "pending" ? "Waiting for approval" : view().state === "rejected" ? "Join request rejected" : "Community lobby"}</p>
    </Show>
    <div class={`chat-workspace${showSidebar() ? "" : " sidebar-hidden"}${(view().active_thread || pendingReply() || profilePerson()) ? " has-thread" : ""}${threadOnly() ? " thread-only" : ""}`}>
      <Show when={showSidebar()}>{navigator()}</Show>
      <Show when={compact() && drawer()}>
        <dialog class="navigation-drawer" aria-label="Conversation navigation"
          ref={element => { navigationDialog = element; queueMicrotask(() => {
            if (element.isConnected && drawer()) { element.showModal(); element.querySelector<HTMLButtonElement>("button")?.focus(); }
          }); }}
          onCancel={event => { event.preventDefault(); closeDrawer(); }}
          onClick={event => { if (event.target === event.currentTarget) closeDrawer(); }}
          onKeyDown={event => {
            if (event.key !== "Tab" || (event.target as HTMLElement).closest("dialog")!==event.currentTarget) return;
            const controls = Array.from(event.currentTarget.querySelectorAll<HTMLElement>("button:not(:disabled),input:not(:disabled),select:not(:disabled),textarea:not(:disabled),[tabindex='0']"))
              .filter(control=>control.closest("dialog")===event.currentTarget && control.getClientRects().length && !control.closest("[hidden],[inert]"));
            if (!controls.length) return;
            const index = controls.indexOf(document.activeElement as HTMLElement);
            event.preventDefault();
            controls[(index + (event.shiftKey ? controls.length - 1 : 1)) % controls.length]?.focus();
          }}>
          <div class="drawer-header"><strong>Conversations</strong><button type="button" onClick={() => closeDrawer()}>Close navigation</button></div>
          {navigator(true)}
        </dialog>
      </Show>
      <div class="conversation-slot" hidden={threadOnly()} inert={threadOnly() || drawer()}>
        <Show when={view().active_conversation?.id} keyed fallback={<><header class="pane-header">{headerStart()}<div class="pane-heading"><h2 tabindex={-1}>Conversations</h2></div>{headerEnd()}</header><div class="empty-pane">
          <h2 tabindex={-1}>{view().state === "pending" ? "Waiting for approval" : view().state === "rejected" ? "Join request rejected" : view().state === "lobby" ? "Community lobby" : props.previouslySelected() ? "Conversation unavailable" : "No conversation selected"}</h2>
          <p>{view().state === "pending" ? "Your request to join is with the moderators. Channels will appear here after approval." : view().state === "rejected" ? "The moderators declined your request. Ask the person who invited you for help." : view().state === "lobby" ? "Paste an invitation from someone on this instance to request access. You can also start a direct message." : channels().length || view().dms.length || view().group_dms.length ? "Choose a channel or direct message, or start a new DM." : "No conversations are available. Use navigation to start a direct message."}</p>
          <Show when={view().state === "lobby" || view().state === "rejected"}>
            <button class="primary-action" type="button" onClick={() => openAdmin("incoming")}>{view().state === "rejected" ? "Use another invitation" : "Join a community"}</button>
            <button class="icon-button membership-incoming" aria-label="Incoming invitations" type="button" onClick={() => openAdmin("incoming")}><Icon name="group" /></button>
          </Show>
        </div></>}>
          {id => <MessagePane pane={() => view().active_conversation!} memory={props.memory} groupLimit={view().group_dm_max_participants} id={id} actions={actions} busy={busy} sessionKey={sessionKey} edit={edit} headerStart={headerStart} headerEnd={headerEnd} />}
        </Show>
      </div>
      <Show when={!profilePerson() && !pendingReply() && view().active_thread?.id} keyed>
        {id => <MessagePane pane={() => view().active_thread!} memory={props.memory} groupLimit={view().group_dm_max_participants} id={id} actions={actions} busy={busy} sessionKey={sessionKey} edit={edit} thread={() => view().active_thread!} parent={() => view().active_conversation?.messages.find(message => message.message_id === view().active_thread?.parent_message_id || message.thread?.id === id)} compact={compact()} covered={drawer} headerStart={threadHeaderStart} headerEnd={threadHeaderEnd} />}
      </Show>
      <Show when={!profilePerson() && pendingReply() && pendingMessage()}><PendingThread headerStart={threadHeaderStart} headerEnd={threadHeaderEnd} message={()=>pendingMessage()!} memory={props.memory.replyDraft(pendingReply()!.parent,pendingReply()!.message)} actions={actions} send={sendFirstReply} waiting={replyWaiting()} error={replyError()} busy={busy()} covered={drawer()} close={closePending}/></Show>
      <Show when={profilePerson()}>{person=><ProfilePane person={person()} member={view().roster?.find(member=>member.account_id===person().account_id)} self={person().account_id===view().account_id} busy={busy()} covered={drawer()} close={closeProfile} headerStart={threadHeaderStart} headerEnd={threadHeaderEnd} message={()=>{const id=person().account_id;closeProfile();void actions.command({type:"create_dm",target_account_id:id});}}/>}</Show>
    </div>
    <Show when={adminOpen()}><CommunityAdmin page={props.settingsPage()!} select={props.selectSettings} view={view} action={props.action} instance={props.instance} sessionLost={props.sessionLost} nativeInvitation={props.nativeInvitation} edit={edit} close={()=>props.selectSettings(undefined)}/></Show>
    <Show when={editor()} keyed>{item => {
      const category = () => view().categories.find(category => category.id === item.id);
      const channel = () => channels().find(channel => channel.id === item.id);
      const group = () => view().group_dms.find(group => group.id === item.id);
      const allowed = () => item.kind === "dm" || ((item.kind === "rename" || item.kind === "add") ? !!group() :
        (!item.id ? view().can_manage_channels : !!(item.scopeType === "category" || item.kind === "category" ? category()?.can_manage : channel()?.can_manage)));
      createEffect(allowed, permitted => { if (!permitted) closeEditor(item); });
      return <Show when={allowed()}>
        <Show when={item.kind === "dm" || item.kind === "add" || item.kind === "rename"} fallback={<ConversationEditor editor={item} view={view} category={category()} channel={channel()} command={actions.command} close={() => closeEditor(item)} />}>
          <PrivateConversationEditor editor={item} view={view} group={group} command={actions.command} close={() => closeEditor(item)} />
        </Show>
      </Show>;
    }}</Show>
  </div>;
}
