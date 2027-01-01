import { createSignal, For, Show } from "solid-js";
import type { Category, Command, Conversation, ViewState } from "../bridge/types";
import type { Editor } from "./types";

const CHANNEL_PERMISSIONS = ["view_channel", "send_messages", "moderate_messages", "manage_channels"] as const;

export function ConversationEditor(props: {
  editor: Editor; view: () => ViewState; category?: Category; channel?: Conversation;
  command: Command; close: () => void;
}) {
  const item = props.editor;
  const view = props.view;
  const initialChannel = props.channel;
  const initial = item.kind === "category" ? props.category : initialChannel;
  const [error, setError] = createSignal("");
  const [roleId, setRoleId] = createSignal("");
  const roles = () => view().roles.filter(role => role.system_kind !== "owner" && role.community_id === view().community?.id);
  const busy = () => view().action_busy;
  const isChannel = item.kind === "channel";
  const title = item.kind === "scope" ? "Role permissions" : `${item.id ? "Edit" : "New"} ${item.kind}`;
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
      <Show when={error()}><p role="alert">{error()}</p></Show>
  </dialog>;
}
