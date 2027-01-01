import { createEffect, createSignal, onCleanup, Show } from "solid-js";
import type { JSX } from "@solidjs/web";
import type { ActionKind, ViewState } from "../bridge/types";
import type { ChatActions, Editor } from "./types";
import { Navigator } from "./Navigator";
import { MessagePane } from "./MessagePane";
import type { ConversationMemory } from "./ConversationMemory";
import { PrivateConversationEditor } from "./PrivateConversationEditor";
import { CommunityAdmin } from "../community/CommunityAdmin";
import { ConversationEditor } from "./ConversationEditor";

export function Workspace(props: { view: () => ViewState; actions: ChatActions; previouslySelected: () => boolean; memory: ConversationMemory; action: (kind: ActionKind, target?: string, enabled?: boolean) => void; sessionLost:()=>void; instance:string; nativeInvitation?:()=>JSX.Element }) {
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
      else if (opener?.isConnected) opener.focus({preventScroll:true});
    });
  }
  const [adminOpen,setAdminOpen]=createSignal(false);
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
  let opener!: HTMLButtonElement;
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
    if (wasOpen && restoreFocus && opener?.isConnected) opener.focus();
  }
  function resize(event: MediaQueryListEvent) {
    const restoreFocus = drawer() || (event.matches && !!document.activeElement?.closest(".sidebar"));
    closeDrawer(false);
    setCompact(event.matches);
    if (restoreFocus && opener?.isConnected) opener.focus({ preventScroll: true });
  }
  query.addEventListener("change", resize);
  onCleanup(() => {
    query.removeEventListener("change", resize);
    navigationDialog?.close();
  });
  function edit(kind: Editor["kind"], id?: string, scopeType?: Editor["scopeType"]) {
    editorTrigger = adminOpen() ? adminTrigger : drawer() ? opener : document.activeElement as HTMLElement;
    closeDrawer(false);
    setAdminOpen(false);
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
    else setCollapsed(value => !value);
  }
  const navigator = () => <Navigator view={view} select={select} edit={edit} collapsed={sections} toggle={toggleSection} />;
  const showSidebar = () => !compact() && !collapsed();
  const threadOnly = () => compact() && !!view().active_thread;

  return <div class="workspace-frame">
    <Show when={view().active_conversation && view().state !== "member"}>
      <p role="status" class="action-feedback">{view().state === "pending" ? "Waiting for approval" : view().state === "rejected" ? "Join request rejected" : "Community lobby"}</p>
    </Show>
    <div class="workspace-tools">
      <button type="button" id="navigation-toggle" ref={opener} aria-expanded={(compact() ? drawer() : showSidebar()) ? "true" : "false"} onClick={toggle}>
        {compact() ? "Open navigation" : showSidebar() ? "Hide navigation" : "Show navigation"}
      </button>
      <button ref={adminTrigger} type="button" onClick={() => setAdminOpen(true)}>Community settings</button>
      <button class="skip-conversation" type="button" onClick={() => document.querySelector<HTMLElement>(threadOnly() ? ".thread-pane .pane-header h2" : ".conversation-slot .pane-header h2, .conversation-slot .empty-pane h2")?.focus({preventScroll:true})}>Go to conversation</button>
    </div>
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
          {navigator()}
        </dialog>
      </Show>
      <div class="conversation-slot" hidden={threadOnly()} inert={threadOnly() || drawer()}>
        <Show when={view().active_conversation?.id} keyed fallback={<div class="empty-pane">
          <h2 tabindex={-1}>{view().state === "pending" ? "Waiting for approval" : view().state === "rejected" ? "Join request rejected" : view().state === "lobby" ? "Community lobby" : props.previouslySelected() ? "Conversation unavailable" : "No conversation selected"}</h2>
          <p>{view().state === "lobby" ? "Accept an invitation to join a community. You can also start a direct message." : channels().length || view().dms.length || view().group_dms.length ? "Choose a channel or direct message, or start a new DM." : "No conversations are available. Use navigation to start a direct message."}</p>
        </div>}>
          {id => <MessagePane pane={() => view().active_conversation!} memory={props.memory} groupLimit={view().group_dm_max_participants} id={id} actions={actions} busy={busy} sessionKey={sessionKey} edit={edit} />}
        </Show>
      </div>
      <Show when={view().active_thread?.id} keyed>
        {id => <MessagePane pane={() => view().active_thread!} memory={props.memory} groupLimit={view().group_dm_max_participants} id={id} actions={actions} busy={busy} sessionKey={sessionKey} edit={edit} thread={() => view().active_thread!} compact={compact()} covered={drawer} />}
      </Show>
    </div>
    <Show when={adminOpen()}><CommunityAdmin view={view} action={props.action} instance={props.instance} sessionLost={props.sessionLost} nativeInvitation={props.nativeInvitation} edit={edit} close={()=>setAdminOpen(false)}/></Show>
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
