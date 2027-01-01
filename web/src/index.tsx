import { render } from "@solidjs/web";
import { createSignal, For, onCleanup, Show } from "solid-js";
import { api as browserApi, createWasmBridge, HttpError } from "./bridge/wasm";
import { createTauriBridge, getBootstrapState, setInstance, clearInstance, login, register, logout, nativeApi } from "./bridge/tauri";

import type { ActionKind, AuthResult, BootstrapState, Category, Command, Conversation, CoreBridge, Message, Pane, ThreadPane, ViewState } from "./bridge/types";
import "./style.css";
import { Brand, Button, ConfirmAction, Notice, TextField } from "./components/primitives";

const isTauri = "__TAURI_INTERNALS__" in window;
const createBridge = isTauri ? createTauriBridge : createWasmBridge;
const api = isTauri ? nativeApi : browserApi;

type ChatActions = {
  command: Command;
  select: (id: string) => void;
  openThread: (id: string) => void;
  closeThread: () => void;
  setSeenSeq: (id: string, seq: number) => void;
  loadOlder: (id: string) => void;
  send: (id: string, body: string) => boolean | Promise<boolean>;
  sendAgain: (id: string) => void;
};
type Editor = { kind: "category" | "channel" | "scope" | "dm" | "rename" | "add"; id?: string; scopeType?: "category" | "channel" };

type ChatProps = { changeInstance?: () => void; signOut: () => void; sessionLost: () => void; initialTicket: string; invite: () => string | null; dismiss: () => void };

function Chat(props: ChatProps & { createBridge: () => CoreBridge }) {
  const bridge = props.createBridge();
  const [view, setView] = createSignal<ViewState>();
  const [loadFailed, setLoadFailed] = createSignal(false);
  const unsubscribe = bridge.subscribe(setView);
  void bridge.connect(props.initialTicket, props.sessionLost).catch(() => setLoadFailed(true));
  onCleanup(() => {
    unsubscribe();
    bridge.disconnect();
  });
  return <Show when={props.changeInstance && loadFailed() ? undefined : view()} fallback={loadFailed() ? (props.changeInstance ? <section>
    <p role="status">Could not load the chat client.</p>
    <button type="button" onClick={props.signOut}>Sign out</button>
    <button type="button" onClick={props.changeInstance}>Change instance</button>
  </section> : "Could not load the chat client.") : undefined}>
    {view => <ChatView {...props} bridge={bridge} view={view} />}
  </Show>;
}

function ChatView(props: ChatProps & { bridge: CoreBridge; view: () => ViewState }) {
  const view = props.view;
  const bridge = props.bridge;
  const [linkFeedback, setLinkFeedback] = createSignal("");
  const [localFeedback, setLocalFeedback] = createSignal("");
  const [reconnecting, setReconnecting] = createSignal(false);
  async function reconnect() {
    setReconnecting(true);
    try { await bridge.reconnect(); }
    catch { setLocalFeedback("Could not reconnect. Try again."); }
    finally { setReconnecting(false); }
  }
  const actions: ChatActions = {
    command: async payload => {
      const submitted = await bridge.command(payload);
      setLocalFeedback(submitted ? "" : "Action could not be submitted. Check your input and permissions.");
      return submitted;
    },
    select: bridge.selectConversation,
    openThread: bridge.openThread,
    closeThread: bridge.closeThread,
    setSeenSeq: bridge.setSeenSeq,
    loadOlder: bridge.loadOlder,
    send: async (id, body) => {
      const submitted = await bridge.sendMessage(id, body);
      setLocalFeedback(submitted ? "" : "Message could not be submitted. Check your input and permissions.");
      return submitted;
    },
    sendAgain: id => bridge.sendAgain(id, () => window.confirm("Sending again may create a duplicate message. Continue?")),
  };

  return <div class="chat-app">
    <header class="app-header">
      <Brand />
      <p role="status">{view().error || (view().synchronized ? "Connected" : "Connecting…")}</p>
      <Button variant="icon" disabled={reconnecting()} onClick={reconnect}><svg aria-hidden="true" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M20 11a8 8 0 1 0-2 6M20 4v7h-7" /></svg>Reconnect</Button>
      <button type="button" onClick={props.signOut}>Sign out</button>
    </header>
    <InviteEntry token={props.invite} dismiss={props.dismiss} authenticated={view().synchronized} sessionLost={props.sessionLost} accepted={status => setLinkFeedback(status === "pending" ? "Invitation accepted; join request submitted." : "Invitation accepted.")} />
    <Show when={linkFeedback()}><p role="status">{linkFeedback()}</p></Show>
    <Show when={localFeedback() || view().feedback}><p class="action-feedback" role="status">{localFeedback() || view().feedback}</p></Show>
    <Show when={view().synchronized}>
      <Workspace view={view} actions={actions} />
      <details class="community-details" open>
        <summary>Community membership and invitations</summary>
        <Incoming sessionLost={props.sessionLost} />
        <Show when={view().state === "pending"}><h2>Waiting for approval</h2></Show>
        <Show when={view().state === "rejected"}><h2>Join request rejected</h2></Show>
        <Show when={view().state === "lobby"}><h2>Community lobby</h2><p>Accept an invitation to join a community.</p></Show>
        <Show when={view().community && view().generation + 1} keyed>
          {generation => <Management generation={generation - 1} view={view} action={bridge.action} sessionLost={props.sessionLost} />}
        </Show>
      </details>
    </Show>
  </div>;
}

function UnreadCount(props: { count: number; hasUnread: boolean }) {
  return <Show when={props.hasUnread}>
    <span class="unread-badge unread-count" aria-label={`${props.count} unread messages`}>{props.count}</span>
  </Show>;
}

function UnreadThreads(props: { unread: boolean }) {
  return <Show when={props.unread}>
    <span class="unread-thread-dot" title="Unread threads" aria-label="Unread threads" />
  </Show>;
}

function Workspace(props: { view: () => ViewState; actions: ChatActions }) {
  const [editor, setEditor] = createSignal<Editor>();
  const view = props.view;
  const actions = props.actions;
  const channels = () => [...view().uncategorized_channels, ...view().categories.flatMap(category => category.channels)];
  const busy = () => view().action_busy;
  const edit = (kind: Editor["kind"], id?: string, scopeType?: Editor["scopeType"]) => setEditor({ kind, id, scopeType });
  function select(id: string) { setEditor(undefined); actions.select(id); }
  function channelRow(channel: () => Conversation) {
    return <div class="nav-row">
      <button class={channel().has_unread ? "nav-item unread" : "nav-item"} aria-current={view().active_conversation?.id === channel().id ? "page" : undefined} onClick={() => select(channel().id)}>
        # {channel().name} <UnreadCount count={channel().unread_count} hasUnread={channel().has_unread} />
        <UnreadThreads unread={channel().has_unread_threads} />
        <Show when={channel().archived}><span class="badge">Archived</span></Show>
      </button>
      <Show when={channel().can_manage}>
        <button class="compact" disabled={busy()} onClick={() => edit("channel", channel().id)}>Edit</button>
        <button class="compact" disabled={busy()} onClick={() => edit("scope", channel().id, "channel")}>Roles</button>
      </Show>
    </div>;
  }
  return <div class={view().active_thread ? "chat-workspace has-thread" : "chat-workspace"}>
    <aside class="sidebar" aria-label="Conversations">
      <Show when={view().community} fallback={<h2>Communities</h2>}>
        <h2>{view().community?.name}</h2>
        <Show when={view().can_manage_channels}>
          <div class="toolbar">
            <button disabled={busy()} onClick={() => edit("category")}>New category</button>
            <button disabled={busy()} onClick={() => edit("channel")}>New channel</button>
          </div>
        </Show>
        <nav aria-label="Channels">
          <For each={view().categories} keyed={category => category.id}>{category => <div class="category">
            <div class="category-heading"><h3>{category().name}</h3>
              <Show when={category().can_manage}>
                <button class="compact" disabled={busy()} onClick={() => edit("category", category().id)}>Edit</button>
                <button class="compact" disabled={busy()} onClick={() => edit("scope", category().id, "category")}>Roles</button>
              </Show>
            </div>
            <For each={category().channels} keyed={channel => channel.id}>{channelRow}</For>
          </div>}</For>
          <Show when={view().uncategorized_channels.length}>
            <h3>Uncategorized</h3>
            <For each={view().uncategorized_channels} keyed={channel => channel.id}>{channelRow}</For>
          </Show>
          <Show when={!channels().length}><p class="muted">No visible channels.</p></Show>
        </nav>
      </Show>
      <nav class="direct-messages" aria-label="Direct Messages">
        <h2>Direct Messages</h2>
        <button disabled={busy()} onClick={() => edit("dm")}>New DM / Group DM</button>
        <For each={[...view().dms, ...view().group_dms]} keyed={dm => dm.id}>{dm =>
          <button class={dm().has_unread ? "nav-item unread" : "nav-item"} aria-current={view().active_conversation?.id === dm().id ? "page" : undefined} onClick={() => select(dm().id)}>{dm().label} <UnreadCount count={dm().unread_count} hasUnread={dm().has_unread} />
            <UnreadThreads unread={dm().has_unread_threads} />
          </button>
        }</For>
      </nav>
    </aside>
    <Show when={view().active_conversation?.id} keyed fallback={<div class="empty-pane"><h2>No conversation selected</h2><p>Choose a channel or direct message, or start a new DM.</p></div>}>
      {id => <MessagePane pane={() => view().active_conversation!} id={id} actions={actions} busy={busy} sessionKey={() => JSON.stringify([view().account_id, view().generation])} edit={edit} />}
    </Show>
    <Show when={view().active_thread?.id} keyed>
      {id => <MessagePane pane={() => view().active_thread!} id={id} actions={actions} busy={busy} sessionKey={() => JSON.stringify([view().account_id, view().generation])} edit={edit} thread={() => view().active_thread!} />}
    </Show>
    <Show when={editor()} keyed>{item => {
      const category = () => view().categories.find(category => category.id === item.id);
      const channel = () => channels().find(channel => channel.id === item.id);
      const group = () => view().group_dms.find(group => group.id === item.id);
      const allowed = () => item.kind === "dm" || ((item.kind === "rename" || item.kind === "add") ? !!group() :
        (!item.id ? view().can_manage_channels : !!(item.scopeType === "category" || item.kind === "category" ? category()?.can_manage : channel()?.can_manage)));
      return <Show when={allowed()}>
        <ConversationEditor editor={item} view={view} category={category()} channel={channel()} group={group()} command={actions.command} close={() => setEditor(undefined)} />
      </Show>;
    }}</Show>
  </div>;
}

function MessagePane(props: { pane: () => Pane; id: string; actions: ChatActions; busy: () => boolean; sessionKey: () => string; edit: (kind: Editor["kind"], id?: string) => void; thread?: () => ThreadPane }) {
  const pane = props.pane;
  const [draft, setDraft] = createSignal("");
  const [submitting, setSubmitting] = createSignal(false);
  let timeline: HTMLDivElement;
  function reportSeen() {
    if (!timeline?.isConnected || timeline.clientHeight === 0) return;
    const row = timeline.querySelector("ol > .message-row:last-child");
    if (!row) return;
    const rect = row.getBoundingClientRect();
    const clip = timeline.getBoundingClientRect();
    const viewport = window.visualViewport;
    const top = viewport?.offsetTop ?? 0;
    const left = viewport?.offsetLeft ?? 0;
    const visibleTop = Math.max(top, clip.top);
    const visibleBottom = Math.min(top + (viewport?.height ?? document.documentElement.clientHeight), clip.bottom);
    const visibleLeft = Math.max(left, clip.left);
    const visibleRight = Math.min(left + (viewport?.width ?? document.documentElement.clientWidth), clip.right);
    if (visibleTop >= visibleBottom || visibleLeft >= visibleRight ||
        rect.right <= visibleLeft || rect.left >= visibleRight ||
        rect.top >= visibleBottom || rect.bottom <= visibleTop ||
        rect.bottom > visibleBottom + 1) return;
    if (document.querySelector("dialog[open]")) {
      const x = (Math.max(rect.left, visibleLeft) + Math.min(rect.right, visibleRight)) / 2;
      const y = (Math.max(rect.top, visibleTop) + Math.min(rect.bottom, visibleBottom)) / 2;
      if (document.elementFromPoint(x, y)?.closest(".message-row") !== row) return;
    }
    const latest = pane().messages.at(-1)?.seq;
    if (latest !== undefined && latest > pane().read_seq) props.actions.setSeenSeq(props.id, latest);
  }
  const observer = new ResizeObserver(reportSeen);
  // The editor removes its dialog from the DOM when dismissed, which need not
  // dispatch a close or focusin event on the document.
  let dialogOpen = !!document.querySelector("dialog[open]");
  const dialogObserver = new MutationObserver(() => {
    const open = !!document.querySelector("dialog[open]");
    if (dialogOpen && !open) reportSeen();
    dialogOpen = open;
  });
  dialogObserver.observe(document.body, { subtree: true, childList: true, attributes: true, attributeFilter: ["open"] });
  window.addEventListener("scroll", reportSeen, true);
  window.addEventListener("resize", reportSeen);
  const viewport = window.visualViewport;
  viewport?.addEventListener("scroll", reportSeen);
  viewport?.addEventListener("resize", reportSeen);
  onCleanup(() => {
    observer.disconnect();
    dialogObserver.disconnect();
    window.removeEventListener("scroll", reportSeen, true);
    window.removeEventListener("resize", reportSeen);
    viewport?.removeEventListener("scroll", reportSeen);
    viewport?.removeEventListener("resize", reportSeen);
  });
  const blocked = () => pane().archived || props.thread?.().parent_archived || !pane().can_send;
  const reason = () => props.thread?.().parent_archived ? "Parent conversation is archived." : pane().archived ? "This conversation is archived." : "You do not have permission to send messages.";
  const command = props.actions.command;
  return <div class={props.thread ? "message-pane thread-pane" : "message-pane"}>
    <header class="pane-header">
      <div><h2>{pane().kind === "channel" ? `# ${pane().name}` : pane().label}</h2>
        <Show when={pane().archived}><span class="badge">Archived</span></Show>
        <Show when={pane().kind === "dm" || pane().kind === "group_dm"}>
          <p class="muted members">Members: {pane().participants.map(member => member.display_name).join(", ")}</p>
        </Show>
      </div>
      <Show when={pane().kind === "group_dm"}>
        <div class="toolbar">
          <button disabled={props.busy()} onClick={() => props.edit("rename", props.id)}>Rename</button>
          <button disabled={props.busy()} onClick={() => props.edit("add", props.id)}>Add member</button>
          <button disabled={props.busy()} onClick={() => { if (confirm("Leave this group DM?")) command({ type: "leave_group_dm", conversation_id: props.id }); }}>Leave</button>
        </div>
      </Show>
      <Show when={props.thread}>
        <div class="toolbar">
          <Show when={props.thread?.().can_archive}>
            <button disabled={props.busy()} onClick={() => command({ type: "archive_thread", conversation_id: props.id, archived: !pane().archived })}>{pane().archived ? "Unarchive" : "Archive"}</button>
          </Show>
          <button onClick={props.actions.closeThread}>Close thread</button>
        </div>
      </Show>
    </header>
    <Show when={props.thread}>
      <div class="parent-preview"><strong>Parent message</strong>
        <p class={!props.thread?.().parent_message_preview || props.thread?.().parent_message_preview?.deleted_at ? "muted" : ""}>
          {props.thread?.().parent_message_preview?.deleted_at ? "Message deleted" : props.thread?.().parent_message_preview?.body ?? "Parent message unavailable"}
        </p>
      </div>
    </Show>
    <div class="timeline" ref={element => { timeline = element; observer.observe(element); }} onScroll={reportSeen}>
      <button class="compact" onClick={() => props.actions.loadOlder(props.id)}>Load older messages</button>
      <ol ref={element => observer.observe(element)} aria-label={props.thread ? "Thread message history" : "Message history"} role="log">
        <For each={pane().messages} keyed={message => message.message_id}>{message => <MessageRow message={message} conversationId={props.id} actions={props.actions} busy={props.busy} sessionKey={props.sessionKey} />}</For>
      </ol>
      <Show when={!pane().messages.length}><p class="muted">No messages yet.</p></Show>
      <ul class="deliveries" aria-label="Delivery status">
        <For each={pane().pending}>{delivery => <li>{delivery.body} — {delivery.status}
          <Show when={delivery.status === "Delivery unknown"}><button disabled={blocked()} onClick={() => props.actions.sendAgain(delivery.id)}>Send again</button></Show>
        </li>}</For>
      </ul>
    </div>
    <form class="composer" onSubmit={async event => {
      event.preventDefault();
      if (submitting()) return;
      const submittedDraft = draft();
      setSubmitting(true);
      try {
        if (await props.actions.send(props.id, submittedDraft) && draft() === submittedDraft) setDraft("");
      } finally { setSubmitting(false); }
    }}>
      <Show when={blocked()}><Notice>{reason()}</Notice></Show>
      <TextField id={props.thread ? "thread-message" : "message"} label={props.thread ? "Thread message" : "Message"}>
      <textarea id={props.thread ? "thread-message" : "message"} value={draft()} disabled={blocked()} onInput={event => setDraft(event.currentTarget.value)} /></TextField>
      <Button variant="primary" type="submit" disabled={blocked() || submitting() || !draft().trim()}>Send</Button>
    </form>
  </div>;
}

function MessageRow(props: { message: () => Message; conversationId: string; actions: ChatActions; busy: () => boolean; sessionKey: () => string }) {
  const message = props.message;
  const [editing, setEditing] = createSignal(false);
  const [body, setBody] = createSignal("");
  const command = props.actions.command;
  const target = () => ({ conversation_id: props.conversationId, message_id: message().message_id });
  return <li class="message-row">
    <strong>{message().author_display_name}</strong> <Show when={message().edited}><small class="muted">(edited)</small></Show>
    <Show when={editing() && message().can_edit} fallback={<p class={message().deleted_at ? "tombstone" : ""}>{message().deleted_at ? "Message deleted" : message().body}</p>}>
      <form onSubmit={async event => {
        event.preventDefault();
        if (await command({ type: "edit_message", ...target(), body: body() })) setEditing(false);
      }}>
        <textarea aria-label="Edit message" value={body()} onInput={event => setBody(event.currentTarget.value)} />
        <div class="toolbar"><button disabled={props.busy() || !body().trim()}>Save edit</button><button type="button" onClick={() => setEditing(false)}>Cancel</button></div>
      </form>
    </Show>
    <div class="toolbar message-actions">
      <Show when={message().can_edit && !editing()}><button disabled={props.busy()} onClick={() => { setBody(message().body ?? ""); setEditing(true); }}>Edit</button></Show>
      <Show when={message().can_delete && props.sessionKey()} keyed>{session =>
        <ConfirmAction title="Delete this message?" description="Everyone in this conversation will see a deleted message in its place." label="Delete"
          disabled={props.busy() || !message().can_delete || session !== props.sessionKey()}
          confirm={() => session === props.sessionKey() && message().can_delete && !props.busy() && command({ type: "delete_message", ...target() })} />
      }</Show>
      <Show when={message().thread}>
        <button class={message().thread?.has_unread ? "thread-chip unread" : "thread-chip"} title={message().thread?.name} onClick={() => props.actions.openThread(message().thread!.id)}>{message().thread?.reply_count} replies <UnreadCount count={message().thread?.unread_count ?? 0} hasUnread={message().thread?.has_unread ?? false} /> <Show when={message().thread?.archived}><span class="badge">Archived</span></Show></button>
      </Show>
      <Show when={message().can_start_thread}><button disabled={props.busy()} onClick={() => {
        const name = prompt("Thread name");
        if (name?.trim()) command({ type: "create_thread", parent_conversation_id: props.conversationId, parent_message_id: message().message_id, name: name.trim() });
      }}>Start thread</button></Show>
    </div>
  </li>;
}


const CHANNEL_PERMISSIONS = ["view_channel", "send_messages", "moderate_messages", "manage_channels"] as const;

function ConversationEditor(props: {
  editor: Editor; view: () => ViewState; category?: Category; channel?: Conversation; group?: Conversation;
  command: Command; close: () => void;
}) {
  const item = props.editor;
  const view = props.view;
  const initialChannel = props.channel;
  const initialGroup = props.group;
  const initial = item.kind === "category" ? props.category : initialChannel;
  const [error, setError] = createSignal("");
  const [groupMode, setGroupMode] = createSignal(false);
  const [roleId, setRoleId] = createSignal("");
  const roles = () => view().roles.filter(role => role.system_kind !== "owner" && role.community_id === view().community?.id);
  const busy = () => view().action_busy;
  const isChannel = item.kind === "channel";
  const title = item.kind === "dm" ? "New DM / Group DM" : item.kind === "scope" ? "Role permissions" : item.kind === "rename" ? "Rename group DM" : item.kind === "add" ? "Add member" : `${item.id ? "Edit" : "New"} ${item.kind}`;
  async function submit(payload: Parameters<Command>[0]) {
    if (await props.command(payload)) props.close();
    else setError("Action could not be submitted. Check your input and permissions.");
  }
  function save(event: SubmitEvent) {
    event.preventDefault();
    const data = new FormData(event.currentTarget as HTMLFormElement);
    const fields = { name: String(data.get("name")).trim(), position: Number(data.get("position")), access_mode: data.get("access_mode") };
    if (isChannel) {
      const channel = { ...fields, category_id: data.get("category_id") || null };
      submit(item.id ? { type: "update_channel", conversation_id: item.id, ...channel, archived: data.has("archived") } : { type: "create_channel", community_id: view().community?.id, ...channel });
    } else {
      submit(item.id ? { type: "update_category", category_id: item.id, ...fields } : { type: "create_category", community_id: view().community?.id, ...fields });
    }
  }
  function saveMembers(event: SubmitEvent) {
    event.preventDefault();
    const data = new FormData(event.currentTarget as HTMLFormElement);
    const accounts = data.getAll("account_id").map(String).filter(Boolean);
    const usernames = String(data.get("usernames") ?? "").split(/\r?\n/).map(name => name.trim()).filter(Boolean);
    const members = [...accounts.map(account_id => ({ account_id })), ...usernames.map(username => ({ username }))];
    if (!members.length || (item.kind === "add" && members.length !== 1)) {
      setError(item.kind === "add" ? "Choose one account or enter one exact username." : "Choose at least one recipient.");
      return;
    }
    if (item.kind === "add") submit({ type: "add_group_dm_member", conversation_id: item.id, ...members[0] });
    else if (members.length > 1 || groupMode() || String(data.get("name") ?? "").trim()) submit({ type: "create_group_dm", name: String(data.get("name") ?? "").trim() || null, members });
    else submit({ type: "create_dm", ...(accounts.length ? { target_account_id: accounts[0] } : { username: usernames[0] }) });
  }
  return <dialog class="modal" aria-label={title} ref={element => queueMicrotask(() => { if (element.isConnected) element.showModal(); })} onCancel={event => { event.preventDefault(); props.close(); }}>
      <header><h2>{title}</h2><button type="button" onClick={props.close}>Close</button></header>
      <Show when={item.kind === "category" || item.kind === "channel"}>
        <form onSubmit={save}>
          <label>Name<input name="name" required value={initial?.name ?? ""} /></label>
          <label>Position<input name="position" type="number" step="1" required value={initial?.position ?? 0} /></label>
          <label>Access mode<select name="access_mode" value={initial?.access_mode ?? "community"}><option value="community">Community</option><option value="scoped">Scoped</option></select></label>
          <Show when={isChannel}>
            <label>Category<select name="category_id" value={initialChannel?.category_id ?? ""}>
              <option value="">Uncategorized</option>
              <For each={view().categories} keyed={category => category.id}>{category => <option value={category().id}>{category().name}</option>}</For>
            </select></label>
            <Show when={item.id}><label><input name="archived" type="checkbox" checked={initialChannel?.archived} /> Archived</label></Show>
          </Show>
          <div class="toolbar"><button disabled={busy()}>Save {item.kind}</button>
            <Show when={item.id && view().can_manage_channels}><button type="button" class="danger" disabled={busy()} onClick={() => {
              if (confirm(isChannel ? "Delete this channel and its threads?" : "Delete this category? Its channels will become uncategorized.")) {
                submit(isChannel ? { type: "delete_channel", conversation_id: item.id } : { type: "delete_category", category_id: item.id });
              }
            }}>Delete {item.kind}</button></Show>
          </div>
        </form>
      </Show>
      <Show when={item.kind === "scope"}>
        <label>Role<select value={roleId()} onChange={event => setRoleId(event.currentTarget.value)}>
          <option value="">Select a role</option><For each={roles()} keyed={role => role.id}>{role => <option value={role().id}>{role().name}</option>}</For>
        </select></label>
        <Show when={roles().find(role => role.id === roleId())?.id} keyed>{id => {
          const permissions = view().role_scopes.find(scope => scope.role_id === id && scope.scope_type === item.scopeType && scope.scope_id === item.id)?.permissions ?? [];
          return <form onSubmit={event => {
            event.preventDefault();
            submit({ type: "set_role_scope", community_id: view().community?.id, role_id: id, scope_type: item.scopeType, scope_id: item.id, permissions: new FormData(event.currentTarget).getAll("permissions") });
          }}>
            <p class="muted">Additional permissions for this scope.</p>
            <For each={CHANNEL_PERMISSIONS}>{permission => <label><input type="checkbox" name="permissions" value={permission} checked={permissions.includes(permission)} /> {permission.replaceAll("_", " ")}</label>}</For>
            <button disabled={busy()}>Save role permissions</button>
          </form>;
        }}</Show>
      </Show>
      <Show when={item.kind === "dm" || item.kind === "add"}>
        <form onSubmit={saveMembers}>
          <label>Known accounts<select name="account_id" multiple={item.kind === "dm"}>
            <Show when={item.kind === "add"}><option value="">Choose an account</option></Show>
            <For each={view().users.filter(user => user.account_id !== view().account_id)} keyed={user => user.account_id}>{user => <option value={user().account_id}>{user().display_name}</option>}</For>
          </select></label>
          <label>{item.kind === "add" ? "Exact username" : "Exact usernames (one per line)"}<textarea name="usernames" rows={item.kind === "add" ? 1 : 3} /></label>
          <Show when={item.kind === "dm"}>
            <label><input type="checkbox" checked={groupMode()} onChange={event => setGroupMode(event.currentTarget.checked)} /> Create group DM</label>
            <label>Group name (optional)<input name="name" /></label>
          </Show>
          <button disabled={busy()}>{item.kind === "add" ? "Add member" : "Create conversation"}</button>
        </form>
      </Show>
      <Show when={item.kind === "rename"}>
        <form onSubmit={event => {
          event.preventDefault();
          submit({ type: "update_group_dm", conversation_id: item.id, name: String(new FormData(event.currentTarget).get("name")).trim() || null });
        }}><label>Group name (leave empty to use member names)<input name="name" value={initialGroup?.name ?? ""} /></label><button disabled={busy()}>Save name</button></form>
      </Show>
      <Show when={error()}><p role="alert">{error()}</p></Show>
  </dialog>;
}

function errorText(error: unknown) {
  if (error instanceof HttpError) {
    if (error.code === "invalid_invite") return "Invalid invitation";
    if (error.status === 429) return "Too many requests. Try again later.";
    if (error.status === 403) return "Permission denied. Refresh and try again.";
    if (error.status < 500) return "Request rejected. Check the information and try again.";
  }
  return "Request outcome uncertain. Check the current state before trying again.";
}

type Preview = { community_name: string; approval_required: boolean };
type Invite = { id: string; kind: string; community_id: string; community_name?: string; created_by_account_id: string; target_account_id: string | null; created_at: string; expires_at: string | null; max_uses: number | null; uses_count: number };

function InviteEntry(props: { token: () => string | null; dismiss: () => void; authenticated?: boolean; sessionLost?: () => void; previewChanged?: (valid: boolean) => void; invalidated?: boolean; accepted?: (status: string) => void }) {
  const [preview, setPreview] = createSignal<Preview>();
  const currentPreview = () => props.invalidated ? undefined : preview();
  const [error, setError] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  let active = true;
  const controller = new AbortController();
  onCleanup(() => { active = false; controller.abort(); });
  async function load() {
    const token = props.token();
    if (token === null) return;
    setPreview(undefined);
    props.previewChanged?.(false);
    setError("");
    if (!token) { setError("Invalid invitation"); return; }
    setBusy(true);
    try {
      const result = await api<Preview>("/api/v1/invites/" + encodeURIComponent(token), "GET", undefined, controller.signal);
      if (active && token === props.token()) { setPreview(result); props.previewChanged?.(true); }
    } catch (error) {
      if (active && token === props.token()) {
        setError(error instanceof HttpError && (error.code === "invalid_invite" || error.status === 429)
          ? errorText(error) : "Invitation temporarily unavailable. Try again.");
      }
    }
    finally { if (active) setBusy(false); }
  }
  void load();
  async function accept() {
    const token = props.token();
    if (!token || busy()) return;
    setBusy(true);
    try {
      const result = await api<{status: string}>("/api/v1/invites/" + encodeURIComponent(token) + "/accept", "POST", undefined, controller.signal);
      if (active && token === props.token()) { props.accepted?.(result.status); props.dismiss(); }
    } catch (error) {
      if (!active) return;
      if (error instanceof HttpError && error.status === 401) props.sessionLost?.();
      else { setError(errorText(error)); if (error instanceof HttpError && error.code === "invalid_invite") setPreview(undefined); }
    } finally { if (active) setBusy(false); }
  }
  return <Show when={props.token() !== null}>
    <section><h2>Community invitation</h2>
      <Show when={currentPreview()}>{(item) => <p>{item().community_name} — {item().approval_required ? "Approval required" : "Immediate membership"}</p>}</Show>
      <p role="status">{props.invalidated ? "Invalid invitation" : error() || (busy() ? "Checking invitation…" : "")}</p>
      <Show when={props.authenticated && currentPreview()}><button disabled={busy()} onClick={accept}>Accept invitation</button></Show>
      <Show when={!currentPreview()}><button disabled={busy()} onClick={load}>Refresh invitation</button></Show>
      <button disabled={busy()} onClick={props.dismiss}>Dismiss invitation</button>
    </section>
  </Show>;
}

function Incoming(props: { sessionLost: () => void }) {
  const [items, setItems] = createSignal<Invite[]>([]);
  const [busy, setBusy] = createSignal(false);
  const [feedback, setFeedback] = createSignal("");
  let active = true;
  const controller = new AbortController();
  onCleanup(() => { active = false; controller.abort(); });
  async function run(id?: string, operation?: string) {
    if (busy()) return;
    setBusy(true); setFeedback("");
    try {
      if (id && operation) {
        const result = await api<{status: string} | undefined>(`/api/v1/invites/incoming/${id}/${operation}`, "POST", undefined, controller.signal);
        if (active) setFeedback(result?.status === "pending" ? "Invitation accepted; join request submitted." : operation === "decline" ? "Invitation declined" : "Invitation accepted");
      }
      const rows = await api<Invite[]>("/api/v1/invites/incoming", "GET", undefined, controller.signal);
      if (active) setItems(rows);
    } catch (error) {
      if (active) {
        if (error instanceof HttpError && error.status === 401) props.sessionLost();
        else setFeedback(errorText(error));
      }
    } finally { if (active) setBusy(false); }
  }
  void run();
  return <section><h2>Incoming invitations</h2><button disabled={busy()} onClick={() => run()}>Refresh incoming invitations</button>
    <p role="status">{feedback()}</p>
    <ul><For each={items()}>{item => <li>{item.community_name}
      <button disabled={busy()} onClick={() => run(item.id, "accept")}>Accept</button>
      <button disabled={busy()} onClick={() => run(item.id, "decline")}>Decline</button>
    </li>}</For></ul>
  </section>;
}

function Management(props: { generation: number; view: () => ViewState; action: (kind: ActionKind, target?: string, enabled?: boolean) => void; sessionLost: () => void }) {
  const [open, setOpen] = createSignal(false);
  const [items, setItems] = createSignal<Invite[]>([]);
  const [link, setLink] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  const [reviews, setReviews] = createSignal<Record<string, string>>({});
  const generation = props.generation;
  let active = true;
  const controller = new AbortController();
  const current = () => active && props.view().synchronized && props.view().generation === generation;
  const path = () => `/api/v1/communities/${props.view().community?.id}`;
  onCleanup(() => { active = false; controller.abort(); });
  function fail(error: unknown) {
    if (error instanceof HttpError && error.status === 401) props.sessionLost();
    else {
      if (error instanceof HttpError && error.status === 403) { setItems([]); setLink(""); }
      setError(errorText(error));
    }
  }
  async function invites(method = "GET", body?: unknown, id?: string) {
    if (!current() || busy()) return;
    setBusy(true); setError("");
    try {
      if (method !== "GET") {
        setLink("");
        const result = await api<{share_url?: string} | undefined>(path() + "/invites" + (id ? "/" + id : ""), method, body, controller.signal);
        if (!current()) return;
        if (result?.share_url) setLink(result.share_url);
      }
      const rows = await api<Invite[]>(path() + "/invites", "GET", undefined, controller.signal);
      if (current()) setItems(rows);
    } catch (error) { if (current()) fail(error); }
    finally { if (current()) setBusy(false); }
  }
  async function review(id: string, operation: string) {
    if (!current() || reviews()[id] === "Working…") return;
    setReviews(old => ({...old, [id]: "Working…"}));
    try {
      await api(path() + "/join-requests/" + id + "/" + operation, "POST", undefined, controller.signal);
      if (current()) setReviews(old => ({...old, [id]: "Submitted"}));
    } catch (error) {
      if (current()) {
        if (error instanceof HttpError && error.status === 401) props.sessionLost();
        else setReviews(old => ({...old, [id]: errorText(error)}));
      }
    }
  }
  return <section>
    <h2>{props.view().community?.name}</h2>
    <Show when={props.view().settings && props.view().community?.settings.approval_required !== undefined}>
      <label><input type="checkbox" checked={props.view().community?.settings.approval_required} disabled={props.view().action_busy} onChange={e => {
        const value = e.currentTarget.checked;
        e.currentTarget.checked = !!props.view().community?.settings.approval_required;
        props.action("settings", "", value);
      }} /> Approval required</label>
    </Show>
    <Show when={props.view().invite}>
      <button disabled={busy()} onClick={() => { if (open()) { setOpen(false); setLink(""); setItems([]); } else { setOpen(true); void invites(); } }}> {open() ? "Close invitations" : "Manage invitations"}</button>
      <Show when={open()}>
        <form onSubmit={event => {
          event.preventDefault();
          const data = new FormData(event.currentTarget);
          const expiry = String(data.get("expiry"));
          const limit = String(data.get("limit"));
          const never = data.get("never") === "on";
          const body: { kind: string; expires_in?: number; max_uses?: number } = { kind: "link" };
          if (never) body.expires_in = 0;
          else if (expiry) body.expires_in = Number(expiry);
          if (limit) body.max_uses = Number(limit);
          void invites("POST", body);
        }}>
          <label>Expiry in seconds (optional)<input name="expiry" type="number" min="1" max="2147483647" /></label>
          <label><input type="checkbox" name="never" /> Never expires</label>
          <label>Use limit (optional)<input name="limit" type="number" min="1" max="2147483647" /></label>
          <button disabled={busy()}>Create link</button>
        </form>
        <form onSubmit={event => { event.preventDefault(); void invites("POST", {kind: "direct", username: new FormData(event.currentTarget).get("username")}); }}>
          <label>Exact local username<input name="username" required /></label><button disabled={busy()}>Send direct invitation</button>
        </form>
        <Show when={link()}><div><label>New invitation link<input readonly value={link()} /></label>
          <button onClick={() => void navigator.clipboard.writeText(link()).catch(() => { if (current()) setError("Copy failed"); })}>Copy link</button>
          <button onClick={() => setLink("")}>Dismiss link</button></div></Show>
        <button disabled={busy()} onClick={() => invites()}>Refresh invitations</button>
        <p role="status">{error()}</p>
        <ul><For each={items()}>{item => <li><strong>{item.kind === "direct" ? "Direct invitation" : "Link invitation"}</strong>
          <p>{item.uses_count}/{item.max_uses ?? "unlimited"} uses · {item.expires_at ? new Date(item.expires_at).toLocaleString() : "No expiry"}</p>
          <p>Created {new Date(item.created_at).toLocaleString()} by {props.view().roster?.find(member => member.account_id === item.created_by_account_id)?.name ?? item.created_by_account_id}</p>
          <Show when={item.target_account_id}><p>Recipient {props.view().roster?.find(member => member.account_id === item.target_account_id)?.name ?? item.target_account_id}</p></Show>
          <small>{item.id}</small>
          <button disabled={busy()} onClick={() => { if (confirm("Revoke invitation?")) void invites("DELETE", undefined, item.id); }}>Revoke</button>
        </li>}</For></ul>
      </Show>
    </Show>
    <Show when={props.view().review}>
      <h3>Pending join requests</h3>
      <ul><For each={props.view().queue ?? []}>{row => <li>{row.display_name} ({row.username})
        <button disabled={reviews()[row.id] === "Working…" || reviews()[row.id] === "Submitted"} onClick={() => review(row.id, "approve")}>Approve</button>
        <button disabled={reviews()[row.id] === "Working…" || reviews()[row.id] === "Submitted"} onClick={() => review(row.id, "reject")}>Reject</button>
        <span role="status">{reviews()[row.id]}</span>
      </li>}</For></ul>
    </Show>
    <h3>Members</h3>
    <ul><For each={props.view().roster ?? []}>{row => <li>{row.name} — {row.owner ? "Owner" : row.moderator ? "Mod" : "User"}
      <Show when={row.toggle_mod}><button disabled={props.view().action_busy} onClick={() => props.action("mod", row.account_id, !row.moderator)}>{row.moderator ? "Demote Mod" : "Promote to Mod"}</button></Show>
      <Show when={row.remove}><button disabled={props.view().action_busy} onClick={() => { if (confirm("Remove " + row.name + "?")) props.action("remove", row.account_id); }}>Remove</button></Show>
      <Show when={row.transfer}><button disabled={props.view().action_busy} onClick={() => { if (confirm("Transfer ownership to " + row.name + "? You will become Mod + User.")) props.action("transfer", row.account_id); }}>Transfer ownership</button></Show>
    </li>}</For></ul>
    <Show when={props.view().leave}><button disabled={props.view().action_busy} onClick={() => { if (confirm("Leave community?")) props.action("leave"); }}>Leave community</button></Show>
  </section>;
}

function invitePath(): string | null {
  if (location.pathname === "/invite") return "";
  if (!location.pathname.startsWith("/invite/")) return null;
  const segment = location.pathname.slice("/invite/".length);
  try { const decoded = decodeURIComponent(segment); return /^[A-Za-z0-9_-]+$/.test(decoded) ? decoded : ""; }
  catch { return ""; }
}

function App() {
  const [signedIn, setSignedIn] = createSignal(false);
  let ticket = "";
  const [checking, setChecking] = createSignal(true);
  const [error, setError] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const [mode, setMode] = createSignal<"login" | "signup" | "invite">("login");
  const [token, setToken] = createSignal(invitePath());
  const [valid, setValid] = createSignal(false);
  const [invalidated, setInvalidated] = createSignal(false);
  function takeTicket() { const initial = ticket; ticket = ""; return initial; }
  function dismiss() { setToken(null); setValid(false); setInvalidated(false); setMode("login"); history.replaceState(null, "", "/"); }
  function sessionLost() { ticket = ""; setSignedIn(false); setChecking(false); setError("Sign in to continue"); }
  async function bootstrap() {
    setChecking(true); setError("");
    try { ticket = (await api<{ticket: string}>("/api/v1/auth/connect-ticket", "POST")).ticket; setSignedIn(true); }
    catch (error) {
      if (!(error instanceof HttpError && error.status === 401)) { setError(errorText(error)); return; }
    }
    setChecking(false);
  }
  void bootstrap();
  async function signOut() {
    ticket = ""; setSignedIn(false); dismiss(); setChecking(true);
    try { await api("/api/v1/auth/logout", "POST"); setChecking(false); }
    catch (error) { setError(errorText(error)); }
  }
  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (busy()) return;
    const data = new FormData(event.currentTarget as HTMLFormElement);
    const intent = mode();
    if (intent === "invite" && (!valid() || !token())) return;
    const body = {username: data.get("username"), password: data.get("password"), device_label: "Browser",
      ...(intent === "invite" ? {invite_token: token()} : intent === "signup" ? {signup_code: data.get("signup_code")} : {})};
    setBusy(true); setError("");
    try {
      await api("/api/v1/auth/" + (intent === "login" ? "login" : "register"), "POST", body);
      if (intent === "invite") dismiss();
      await bootstrap();
    } catch (error) {
      if (intent === "invite" && error instanceof HttpError && error.code === "invalid_invite") {
        setInvalidated(true);
        setValid(false);
        setError("");
      } else setError(errorText(error));
    } finally { setBusy(false); }
  }
  return <Show when={signedIn()} fallback={
    <Show when={!checking()} fallback={<><p role="status">{error() || "Checking session…"}</p><Show when={error()}><button onClick={bootstrap}>Retry session check</button></Show></>}>
      <InviteEntry token={token} dismiss={dismiss} invalidated={invalidated()} previewChanged={valid => { setValid(valid); setInvalidated(false); }} />
      <h1>Squelch</h1>
      <button disabled={busy()} onClick={() => setMode("login")}>Sign in</button>
      <button disabled={busy()} onClick={() => setMode("signup")}>Register with signup code</button>
      <Show when={valid()}><button disabled={busy()} onClick={() => setMode("invite")}>Register with invitation</button></Show>
      <h2>{mode() === "login" ? "Sign in" : mode() === "invite" ? "Register with invitation" : "Register with signup code"}</h2>
      <form onSubmit={submit}>
        <label for="username">Username</label><input id="username" name="username" required autocomplete="username" />
        <label for="password">Password</label><input id="password" name="password" type="password" required autocomplete={mode() === "login" ? "current-password" : "new-password"} />
        <Show when={mode() === "signup"}><label>Signup code<input name="signup_code" required /></label></Show>
        <button type="submit" disabled={busy() || (mode() === "invite" && !valid())}>{mode() === "login" ? "Connect" : "Register"}</button>
        <p role="status">{error()}</p>
      </form>
    </Show>
  }>
    <Chat createBridge={createBridge} initialTicket={takeTicket()} signOut={signOut} sessionLost={sessionLost} invite={token} dismiss={dismiss} />
  </Show>;
}

function pastedInviteToken(input: string, instance: string): string {
  const value = input.trim();
  if (/^[A-Za-z0-9_-]+$/.test(value)) return value;
  const url = new URL(value, instance);
  if (url.origin !== instance || !url.pathname.startsWith("/invite/")) throw new Error("Invalid invitation for this instance.");
  const token = decodeURIComponent(url.pathname.slice("/invite/".length));
  if (!/^[A-Za-z0-9_-]+$/.test(token)) throw new Error("Invalid invitation.");
  return token;
}

function nativeAuthError(result: AuthResult): string {
  if (result.code === "missing_token") return "The server did not return a session. Try signing in again.";
  if (result.code === "invalid_credentials") return "Invalid username or password.";
  if (result.code && result.code !== "request_failed") return result.code.replaceAll("_", " ");
  return "Authentication failed. Try again.";
}

function NativeApp() {
  const [state, setState] = createSignal<BootstrapState>();
  const [status, setStatus] = createSignal("Checking session…");
  const [busy, setBusy] = createSignal(false);
  const [mode, setMode] = createSignal<"login" | "signup" | "invite">("login");
  const [ready, setReady] = createSignal(false);
  async function bootstrap() {
    setBusy(true);
    try {
      const next = await getBootstrapState();
      setState(next);
      setReady(next.has_token);
      setStatus("");
    } catch { setStatus("Could not load the desktop client."); }
    finally { setBusy(false); }
  }
  void bootstrap();

  async function sessionLost() {
    setReady(false);
    setMode("login");
    setStatus("Sign in to continue");
    setBusy(true);
    try { setState(await getBootstrapState()); }
    catch { setStatus("Sign in to continue. Could not refresh session state."); }
    finally { setBusy(false); }
  }

  async function signOut() {
    if (busy()) return;
    setBusy(true);
    try { await logout(); await sessionLost(); }
    catch {
      await sessionLost();
      setStatus("Could not confirm sign out with the server.");
    } finally { setBusy(false); }
  }

  async function connectInstance(event: SubmitEvent) {
    event.preventDefault();
    if (busy()) return;
    const url = String(new FormData(event.currentTarget as HTMLFormElement).get("instance_url")).trim();
    setBusy(true);
    setStatus("");
    try {
      const next = await setInstance(url);
      setState(next);
      setReady(next.has_token);
      setMode("login");
    } catch { setStatus("Invalid instance URL or instance unreachable. Check the address and try again."); }
    finally { setBusy(false); }
  }

  async function changeInstance() {
    if (busy()) return;
    setBusy(true);
    setStatus("");
    try {
      setState(await clearInstance());
      setReady(false);
      setMode("login");
    } catch { setStatus("Could not clear the instance configuration."); }
    finally { setBusy(false); }
  }

  async function acceptInvite(event: SubmitEvent) {
    event.preventDefault();
    if (busy()) return;
    const form = event.currentTarget as HTMLFormElement;
    let token: string;
    try { token = pastedInviteToken(String(new FormData(form).get("invite_token")), state()!.instance_url!); }
    catch { setStatus("Invalid invitation for this instance."); return; }
    setBusy(true);
    setStatus("");
    try {
      const result = await api<{status: string}>("/api/v1/invites/" + encodeURIComponent(token) + "/accept", "POST");
      form.reset();
      setStatus(result.status === "pending" ? "Invitation accepted; join request submitted." : "Invitation accepted.");
      setReady(true);
    } catch (error) {
      if (error instanceof HttpError && error.status === 401) await sessionLost();
      else setStatus(errorText(error));
    } finally { setBusy(false); }
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (busy()) return;
    const data = new FormData(event.currentTarget as HTMLFormElement);
    const credentials = { username: String(data.get("username")), password: String(data.get("password")) };
    setBusy(true);
    setStatus("");
    try {
      let result: AuthResult;
      if (mode() === "login") result = await login(credentials);
      else if (mode() === "signup") result = await register({ ...credentials, signup_code: String(data.get("signup_code")).trim() });
      else {
        let invite_token: string;
        try { invite_token = pastedInviteToken(String(data.get("invite_token")), state()!.instance_url!); }
        catch { setStatus("Invalid invitation for this instance."); return; }
        result = await register({ ...credentials, invite_token });
      }
      if (!result.ok) { setStatus(nativeAuthError(result)); return; }
      const next = await getBootstrapState();
      setState(next);
      setReady(next.has_token);
      if (!next.has_token) setStatus("Could not load the session. Sign in again.");
    } catch { setStatus("Authentication could not be completed. Try again."); }
    finally { setBusy(false); }
  }

  return <>
    <Show when={state()?.instance_url?.startsWith("http://")}><p role="status">Loopback HTTP allows saving the instance and signing in, but realtime chat requires HTTPS. Change to an HTTPS instance to use chat.</p></Show>
    <Show when={state()?.ephemeral}><p role="status">System keyring unavailable. Credentials are kept in memory only for this session.</p></Show>
    <Show when={ready()} fallback={
      <Show when={state()} fallback={<><p role="status">{status()}</p><button disabled={busy()} onClick={bootstrap}>Retry session check</button></>}>
        <Show when={state()?.instance_url} fallback={
          <section>
            <h1>Connect to an instance</h1>
            <form onSubmit={connectInstance}>
              <label>Instance URL<input name="instance_url" type="url" placeholder="https://chat.example.com" required /></label>
              <button disabled={busy()} type="submit">Connect</button>
            </form>
          </section>
        }>
          <section>
            <h1>{mode() === "login" ? "Sign in" : "Register"}</h1>
            <p>{state()?.instance_url}</p>
            <button disabled={busy()} onClick={changeInstance}>Change instance</button>
            <button disabled={busy()} onClick={() => { setMode("login"); setStatus(""); }}>Sign in</button>
            <button disabled={busy()} onClick={() => { setMode("signup"); setStatus(""); }}>Register with signup code</button>
            <button disabled={busy()} onClick={() => { setMode("invite"); setStatus(""); }}>Register with invitation</button>
            <form onSubmit={submit}>
              <label>Username<input name="username" required autocomplete="username" /></label>
              <label>Password<input name="password" type="password" required autocomplete={mode() === "login" ? "current-password" : "new-password"} /></label>
              <Show when={mode() === "signup"}><label>Signup code<input name="signup_code" required /></label></Show>
              <Show when={mode() === "invite"}><label>Invitation URL or token<input name="invite_token" required /></label></Show>
              <button disabled={busy()} type="submit">{mode() === "login" ? "Sign in" : "Register"}{state()?.ephemeral ? " (memory only)" : ""}</button>
            </form>
          </section>
        </Show>
        <p role="status">{status()}</p>
      </Show>
    }>
      <section>
        <form onSubmit={acceptInvite}>
          <label>Invitation URL or token<input name="invite_token" required /></label>
          <button disabled={busy()} type="submit">Accept invitation</button>
        </form>
        <p role="status">{status()}</p>
      </section>
      <Chat createBridge={createBridge} initialTicket="" changeInstance={changeInstance} signOut={signOut} sessionLost={sessionLost} invite={() => null} dismiss={() => {}} />
    </Show>
  </>;
}

const root = document.getElementById("app");
if (root) {
  try {
    render(isTauri ? NativeApp : App, root);
  } catch {
    root.textContent = "Could not load the chat client.";
  }
}
