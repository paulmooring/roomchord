import { createSignal, For, onCleanup, Show } from "solid-js";
import type { Category, Command, Conversation, ViewState } from "../bridge/types";
import { prepareFirstPosition } from "./ordering";
import { ConfirmAction } from "../components/primitives";
import type { Editor } from "./types";

const CHANNEL_PERMISSIONS = ["view_channel", "send_messages", "moderate_messages", "manage_channels"] as const;

export function ConversationEditor(props: {
  editor: Editor; view: () => ViewState; category?: Category; channel?: Conversation;
  command: Command; close: () => void;
}) {
  const item = props.editor;
  let alive=true;
  onCleanup(()=>{alive=false;});
  const view = props.view;
  const initialChannel = props.channel;
  const initial = item.kind === "category" ? props.category : initialChannel;
  const [error, setError] = createSignal("");
  const [roleId, setRoleId] = createSignal("");
  const roles = () => view().roles.filter(role => (role.system_kind === "user" || role.system_kind === "mod") && role.community_id === view().community?.id);
  const [submitting, setSubmitting] = createSignal(false);
  const [move, setMove] = createSignal<Parameters<Command>[0]>();
  const busy = () => view().action_busy || submitting();
  const liveCategory = () => view().categories.find(category => category.id === item.id);
  const liveChannel = () => [...view().uncategorized_channels, ...view().categories.flatMap(category => category.channels)].find(channel => channel.id === item.id);
  const scope = () => item.scopeType === "category" ? liveCategory() : liveChannel();
  const permitted = () => item.id ? (item.kind === "category" ? liveCategory()?.can_manage : item.kind === "channel" ? liveChannel()?.can_manage : scope()?.can_manage) : view().can_manage_channels;
  const isChannel = item.kind === "channel";
  const title = item.kind === "scope" ? "Role permissions" : `${item.id ? "Edit" : "New"} ${item.kind}`;
  type Payload = Parameters<Command>[0];
  async function submit(payload: Payload | (() => Promise<Payload | undefined>)) {
    if (busy() || !permitted()) return false;
    setSubmitting(true);
    try {
      const prepared=typeof payload==="function" ? await payload() : payload;
      if(!prepared || !alive || view().action_busy || !permitted())return false;
      if (await props.command(prepared)) { if(alive)props.close(); return true; }
      if(alive)setError("Action could not be submitted. Check your input and permissions.");
      return false;
    } finally { if(alive)setSubmitting(false); }
  }
  function save(event: SubmitEvent) {
    event.preventDefault();
    const data = new FormData(event.currentTarget as HTMLFormElement);
    const fields = { name: String(data.get("name")).trim(), access_mode: data.get("access_mode") };
    if (!fields.name || fields.name.length > 64) { setError("Enter a name of up to 64 characters."); return; }
    const category_id = isChannel ? String(data.get("category_id") || "") || null : null;
    if (!item.id) {
      void submit(async()=>{
        const position=await prepareFirstPosition(view,props.command,isChannel?"channel":"category",category_id,()=>alive&&view().synchronized&&!!permitted());
        if(position===undefined){if(alive)setError("No safe position is available at the top with your current permissions.");return;}
        return isChannel ? {type:"create_channel",community_id:view().community?.id,...fields,category_id,position}
          : {type:"create_category",community_id:view().community?.id,...fields,position};
      });
    } else if (isChannel) {
      const payload = {type:"update_channel",conversation_id:item.id,...fields,category_id,description:String(data.get("description")??""),archived:data.has("archived")};
      if ((liveChannel()?.category_id ?? null) !== category_id) setMove(payload);
      else void submit(payload);
    } else void submit({type:"update_category",category_id:item.id,...fields});
  }
  return <dialog class="modal" aria-label={title} ref={element => queueMicrotask(() => { if (element.isConnected) element.showModal(); })} onCancel={event => { event.preventDefault(); props.close(); }}>
      <header><h2>{title}</h2><button type="button" onClick={props.close}>Close</button></header>
      <Show when={item.kind === "category" || item.kind === "channel"}>
        <form onSubmit={save}>
          <label>Name<input name="name" required maxlength="64" value={initial?.name ?? ""} /></label>
          <label>Access mode<select name="access_mode" value={initial?.access_mode ?? "community"}><option value="community">Community</option><option value="scoped">Scoped</option></select></label>
          <Show when={isChannel}>
            <label>Category<select name="category_id" value={initialChannel?.category_id ?? ""}>
              <option value="">Uncategorized</option>
              <For each={view().categories} keyed={category => category.id}>{category => <option value={category().id}>{category().name}</option>}</For>
            </select></label>
            <Show when={item.id}><label>Description<input name="description" maxlength="512" value={initialChannel?.description ?? ""}/></label><label><input name="archived" type="checkbox" checked={initialChannel?.archived} /> Archived</label></Show>
          </Show>
          <div class="toolbar"><button disabled={busy()}>Save {item.kind}</button>
            <Show when={item.id && permitted()}><ConfirmAction title={isChannel ? "Delete channel?" : "Delete category?"} description={isChannel ? `Delete ${initial?.name} and its message history and threads permanently.` : `Delete ${initial?.name}. Its channels will become uncategorized.`} label={`Delete ${item.kind}`} disabled={busy()} confirm={() => submit(isChannel ? { type: "delete_channel", conversation_id: item.id } : { type: "delete_category", category_id: item.id })}/></Show>
          </div>
        </form>
      </Show>
      <Show when={item.kind === "scope"}>
        <label>Role<select value={roleId()} onChange={event => setRoleId(event.currentTarget.value)}>
          <option value="">Select a role</option><For each={roles()} keyed={role => role.id}>{role => <option value={role().id}>{role().name}</option>}</For>
        </select></label>
        <Show when={roles().find(role => role.id === roleId())?.id} keyed>{id => {
          const local = () => view().role_scopes.find(grant => grant.role_id === id && grant.scope_type === item.scopeType && grant.scope_id === item.id)?.permissions ?? [];
          const baseline = () => [...local()].sort().join(",");
          let original = baseline();
          const [permissions, setPermissions] = createSignal([...local()]);
          const parent = () => view().categories.find(category => category.id === liveChannel()?.category_id);
          const inherited = (permission: string) => {
            const sources: string[] = [];
            if (scope()?.access_mode === "community" && (item.scopeType === "category" || parent()?.access_mode !== "scoped") && roles().find(role => role.id === id)?.permissions?.includes(permission)) sources.push("Community role");
            if (item.scopeType === "channel" && parent() && view().role_scopes.some(grant => grant.role_id === id && grant.scope_type === "category" && grant.scope_id === parent()?.id && grant.permissions.includes(permission))) sources.push("Category grant");
            return sources.join(", ");
          };
          return <form onSubmit={event => {
            event.preventDefault();
            if (original !== baseline()) {
              original = baseline(); setPermissions([...local()]);
              setError("Grants changed. Review the current grants before saving."); return;
            }
            void submit({ type: "set_role_scope", community_id: view().community?.id, role_id: id, scope_type: item.scopeType, scope_id: item.id, permissions: permissions() });
          }}>
            <p class="muted">Additional permissions for this scope.</p>
            <For each={CHANNEL_PERMISSIONS}>{permission => <label><input type="checkbox" name="permissions" value={permission} checked={permissions().includes(permission)} disabled={busy() || !scope()?.scope_permissions?.includes(permission)} onChange={event => setPermissions(previous => event.currentTarget.checked ? [...previous, permission] : previous.filter(value => value !== permission))} /> {permission.replaceAll("_", " ")} <Show when={inherited(permission)}><small class="muted">Inherited: {inherited(permission)}</small></Show></label>}</For>
            <button disabled={busy()}>Save role permissions</button>
          </form>;
        }}</Show>
      </Show>
      <Show when={move()} keyed>{payload=><dialog class="modal" aria-label="Move channel?" ref={element=>queueMicrotask(()=>{if(element.isConnected)element.showModal();})} onCancel={event=>{event.preventDefault();setMove(undefined);}}>
        <h2>Move channel?</h2><p>Inherited permissions may change who can see or send messages in this channel and its threads.</p>
        <div class="toolbar"><button type="button" autofocus onClick={()=>setMove(undefined)}>Cancel</button><button type="button" class="primary-action" disabled={busy()} onClick={()=>{setMove(undefined);void submit(payload);}}>Move channel</button></div>
      </dialog>}</Show>
      <Show when={error()}><p role="alert">{error()}</p></Show>
  </dialog>;
}
