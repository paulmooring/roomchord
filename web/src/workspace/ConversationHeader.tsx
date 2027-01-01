import { Show } from "solid-js";
import type { Pane, ThreadPane } from "../bridge/types";
import type { ChatActions, Editor } from "./types";

export function ConversationHeader(props: { pane: () => Pane; id: string; actions: ChatActions; busy: () => boolean; edit: (kind: Editor["kind"], id?: string) => void; thread?: () => ThreadPane }) {
  const pane = props.pane;
  const command = props.actions.command;
  return <header class="pane-header">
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
    </header>;
}
