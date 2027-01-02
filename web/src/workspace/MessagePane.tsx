import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";
import { Avatar, avatarColor } from "../components/Icon";
import type { Message, Pane, ThreadPane } from "../bridge/types";
import { MessageContent } from "./MessageContent";
import { Timeline } from "./Timeline";
import { Composer } from "./Composer";
import type { ConversationMemory } from "./ConversationMemory";
import type { ChatActions, Editor } from "./types";
import { ConversationHeader } from "./ConversationHeader";

export function MessagePane(props: { headerStart?: () => JSX.Element; headerEnd?: () => JSX.Element; pane: () => Pane; id: string; actions: ChatActions; busy: () => boolean; sessionKey: () => string; edit: (kind: Editor["kind"], id?: string) => void; thread?: () => ThreadPane; parent?: () => Message | undefined; covered?: () => boolean; compact?: boolean; groupLimit?: number; memory: ConversationMemory }) {
  const pane = props.pane;
  const memory = props.memory.get(props.id);
  const blocked = () => pane().archived || props.thread?.().parent_archived || !pane().can_send;
  const reason = () => props.thread?.().parent_archived ? "Parent conversation is archived." : pane().archived ? "This conversation is archived." : "You do not have permission to send messages.";
  return <div role="region" aria-label={props.thread ? "Thread conversation" : "Current conversation"} class={props.thread ? "message-pane thread-pane" : "message-pane"} inert={props.covered?.() ?? false}>
    <ConversationHeader headerStart={props.headerStart} headerEnd={props.headerEnd} pane={pane} id={props.id} actions={props.actions} busy={props.busy} edit={props.edit} thread={props.thread} compact={props.compact} groupLimit={props.groupLimit} />
    <Show when={props.thread}>
      <div class="parent-preview"><h3>Replies</h3><Show when={props.parent?.()} fallback={<strong class="muted">Parent message</strong>}>{parent => <div class="parent-author"><Avatar name={parent().author_account_id || parent().author_display_name} /><strong style={{color:avatarColor(parent().author_account_id || parent().author_display_name)}}>{parent().author_display_name}</strong><Show when={parent().created_at && Number.isFinite(Date.parse(parent().created_at!))}><time datetime={parent().created_at}>{new Date(parent().created_at!).toLocaleTimeString([], {hour:"numeric",minute:"2-digit"})}</time></Show></div>}</Show>
        <Show when={props.thread?.().parent_message_preview && !props.thread?.().parent_message_preview?.deleted_at && !props.thread?.().parent_message_preview?.deleted} fallback={<p class="muted">{props.thread?.().parent_message_preview ? "Message deleted" : "Parent message unavailable"}</p>}>
          <MessageContent text={props.thread!().parent_message_preview!.body} />
        </Show>
        <Show when={props.parent?.()?.thread}><div class="thread-reply-count">{props.parent?.()?.thread?.reply_count} replies</div></Show>
      </div>
    </Show>
    <Timeline pane={pane} id={props.id} actions={props.actions} busy={props.busy} sessionKey={props.sessionKey} memory={memory} blocked={blocked()} thread={!!props.thread}/>
    <Composer id={props.id} memory={memory} actions={props.actions} blocked={blocked()} reason={reason()} thread={!!props.thread} placeholder={props.thread ? "Reply in thread" : pane().kind === "channel" ? "Message #" + pane().name : "Message " + pane().label}/>
  </div>;
}
