import { createEffect, createSignal, onCleanup, Show } from "solid-js";
import type { JSX } from "@solidjs/web";
import type { ActionKind, ViewState } from "../bridge/types";
import type { ChatActions, Editor } from "./types";
import { type SettingsPage, personalPage } from "../settings/SettingsRail";
import { Icon } from "../components/Icon";
import { Navigator } from "./Navigator";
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
  const threadOnly = () => compact() && !!view().active_thread;
  const navigationToggle = () => <button class="icon-button" type="button" id="navigation-toggle"
    aria-label={compact() ? "Open navigation" : showSidebar() ? "Hide navigation" : "Show navigation"}
    title={compact() ? "Open navigation" : showSidebar() ? "Hide navigation" : "Show navigation"}
    aria-expanded={(compact() ? drawer() : showSidebar()) ? "true" : "false"} onClick={toggle}><Icon name="panel" /></button>;
  const skip = () => <button class="skip-conversation" type="button" onClick={() => document.querySelector<HTMLElement>(threadOnly() ? ".thread-pane .pane-header h2" : ".conversation-slot .pane-header h2, .conversation-slot .empty-pane h2")?.focus({preventScroll:true})}>Go to conversation</button>;
  const settings = () => <button class="icon-button" ref={adminTrigger} type="button" aria-label="Community settings" title="Community settings" onClick={() => openAdmin()}><Icon name="settings" /></button>;
  const navigator = (isDrawer = false) => <Navigator view={view} select={select} edit={edit} collapsed={sections} toggle={toggleSection}
    header={isDrawer ? undefined : navigationToggle()} instance={props.instance}
    openCommunity={() => { closeDrawer(false); openAdmin(); }} skip={isDrawer ? undefined : skip()} />;
  const headerStart = () => <Show when={!showSidebar() && !threadOnly()}>{navigationToggle()}{skip()}</Show>;
  const headerEnd = () => <Show when={!threadOnly()}>{settings()}<Show when={view().community && view().active_conversation?.kind === "channel"}><button type="button" class="header-members" aria-label="Members" onClick={() => openAdmin("members")}><Icon name="group" /><span>Members</span></button></Show></Show>;
  const threadHeaderStart = () => <Show when={threadOnly()}>{navigationToggle()}{skip()}</Show>;
  const threadHeaderEnd = () => <Show when={threadOnly()}>{settings()}</Show>;

  return <div class="workspace-frame">
    <Show when={view().active_conversation && view().state !== "member"}>
      <p role="status" class="action-feedback">{view().state === "pending" ? "Waiting for approval" : view().state === "rejected" ? "Join request rejected" : "Community lobby"}</p>
    </Show>
    <div class={`chat-workspace${showSidebar() ? "" : " sidebar-hidden"}${view().active_thread ? " has-thread" : ""}${threadOnly() ? " thread-only" : ""}`}>
      <Show when={showSidebar()}>{navigator()}</Show>
      <Show when={compact() && drawer()}>
        <dialog class="navigation-drawer" aria-label="Conversation navigation"
          ref={element => { navigationDialog = element; queueMicrotask(() => {
            if (element.isConnected && drawer()) { element.showModal(); element.querySelector<HTMLButtonElement>("button")?.focus(); }
          }); }}
          onCancel={event => { event.preventDefault(); closeDrawer(); }}
          onClick={event => { if (event.target === event.currentTarget) closeDrawer(); }}
          onKeyDown={event => {
            if (event.key !== "Tab") return;
            const controls = Array.from(event.currentTarget.querySelectorAll<HTMLButtonElement>("button:not(:disabled)"));
            if (!controls.length) return;
            const index = controls.indexOf(document.activeElement as HTMLButtonElement);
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
      <Show when={view().active_thread?.id} keyed>
        {id => <MessagePane pane={() => view().active_thread!} memory={props.memory} groupLimit={view().group_dm_max_participants} id={id} actions={actions} busy={busy} sessionKey={sessionKey} edit={edit} thread={() => view().active_thread!} parent={() => view().active_conversation?.messages.find(message => message.message_id === view().active_thread?.parent_message_id || message.thread?.id === id)} compact={compact()} covered={drawer} headerStart={threadHeaderStart} headerEnd={threadHeaderEnd} />}
      </Show>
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
