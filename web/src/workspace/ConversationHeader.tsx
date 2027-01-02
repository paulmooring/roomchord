import type { JSX } from "@solidjs/web";
import { Icon } from "../components/Icon";
import { Show } from "solid-js";
import { ConfirmAction } from "../components/primitives";
import type { Pane, ThreadPane } from "../bridge/types";
import type { ChatActions, Editor } from "./types";

export function ConversationHeader(props: { headerStart?: () => JSX.Element; headerEnd?: () => JSX.Element; pane: () => Pane; id: string; actions: ChatActions; busy: () => boolean; edit: (kind: Editor["kind"], id?: string) => void; thread?: () => ThreadPane; compact?: boolean; groupLimit?: number }) {
  const pane = props.pane;
  const command = props.actions.command;
  return <header class="pane-header">
      {props.headerStart?.()}
      <div class="pane-heading"><h2 tabindex={-1}><Icon name={props.thread ? "thread" : pane().kind === "channel" ? "hash" : "group"} /><Show when={!props.thread && pane().kind === "channel"}><span class="visually-hidden"># </span></Show>{props.thread ? "Thread" : pane().kind === "channel" ? pane().name : pane().label}</h2>
        <Show when={pane().description}><p class="muted channel-description" title={pane().description}>{pane().description}</p></Show>
        <Show when={pane().archived}><span class="badge">Archived</span></Show>
        <Show when={pane().kind === "dm" || pane().kind === "group_dm"}>
          <p class="muted members">{pane().participants.length}{pane().kind === "group_dm" ? " / " + (props.groupLimit ?? 16) : ""} participants · {pane().participants.map(member => member.display_name).join(", ")}</p>
        </Show>
      </div>
      <Show when={pane().kind === "group_dm"}>
        <div class="toolbar">
          <button disabled={props.busy()} onClick={() => props.edit("rename", props.id)}>Rename</button>
          <button disabled={props.busy() || pane().participants.length >= (props.groupLimit ?? 16)} onClick={() => props.edit("add", props.id)}>Add member</button>
          <ConfirmAction title="Leave this group DM?" description={`Leave ${pane().label}. You will lose access to its messages and threads until another participant adds you again.`} label="Leave" disabled={props.busy()} confirm={() => command({ type: "leave_group_dm", conversation_id: props.id })}/>
        </div>
      </Show>
      <Show when={props.thread}>
        <div class="toolbar">
          <Show when={props.thread?.().can_archive}>
            <button disabled={props.busy()} onClick={() => command({ type: "archive_thread", conversation_id: props.id, archived: !pane().archived })}>{pane().archived ? "Unarchive" : "Archive"}</button>
          </Show>
          <button class="thread-back icon-button" aria-label="Close thread" title="Close thread" onClick={props.actions.closeThread}><Icon name="close" /></button>
        </div>
      </Show>
      {props.headerEnd?.()}
    </header>;
}
