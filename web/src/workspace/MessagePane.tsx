import { Show } from "solid-js";
import type { Pane, ThreadPane } from "../bridge/types";
import { Timeline } from "./Timeline";
import { Composer } from "./Composer";
import type { ConversationMemory } from "./ConversationMemory";
import type { ChatActions, Editor } from "./types";
import { ConversationHeader } from "./ConversationHeader";

export function MessagePane(props: { pane: () => Pane; id: string; actions: ChatActions; busy: () => boolean; sessionKey: () => string; edit: (kind: Editor["kind"], id?: string) => void; thread?: () => ThreadPane; covered?: () => boolean; compact?: boolean; groupLimit?: number; memory: ConversationMemory }) {
  const pane = props.pane;
  const memory = props.memory.get(props.id);
  const blocked = () => pane().archived || props.thread?.().parent_archived || !pane().can_send;
  const reason = () => props.thread?.().parent_archived ? "Parent conversation is archived." : pane().archived ? "This conversation is archived." : "You do not have permission to send messages.";
  return <div role="region" aria-label={props.thread ? "Thread conversation" : "Current conversation"} class={props.thread ? "message-pane thread-pane" : "message-pane"} inert={props.covered?.() ?? false}>
    <ConversationHeader pane={pane} id={props.id} actions={props.actions} busy={props.busy} edit={props.edit} thread={props.thread} compact={props.compact} groupLimit={props.groupLimit} />
    <Show when={props.thread}>
      <div class="parent-preview"><strong>Parent message</strong>
        <p class={!props.thread?.().parent_message_preview || props.thread?.().parent_message_preview?.deleted_at ? "muted" : ""}>
          {(props.thread?.().parent_message_preview?.deleted_at || props.thread?.().parent_message_preview?.deleted) ? "Message deleted" : props.thread?.().parent_message_preview?.body ?? "Parent message unavailable"}
        </p>
      </div>
    </Show>
    <Timeline pane={pane} id={props.id} actions={props.actions} busy={props.busy} sessionKey={props.sessionKey} memory={memory} blocked={blocked()} thread={!!props.thread}/>
    <Composer id={props.id} memory={memory} actions={props.actions} blocked={blocked()} reason={reason()} thread={!!props.thread}/>
  </div>;
}
