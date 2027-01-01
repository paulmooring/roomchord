import { createSignal, For, Show } from "solid-js";
import type { Category, Command, Conversation, ViewState } from "../bridge/types";
import type { Editor } from "./types";

const CHANNEL_PERMISSIONS = ["view_channel", "send_messages", "moderate_messages", "manage_channels"] as const;

export function ConversationEditor(props: {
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
