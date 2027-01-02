import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";
import type { Message } from "../bridge/types";
import { Avatar, avatarColor, Icon } from "../components/Icon";
import { MessageContent } from "./MessageContent";
import { Composer } from "./Composer";
import type { ConversationMemory } from "./ConversationMemory";
import type { ChatActions } from "./types";

export function PendingThread(props: {
  headerStart?: () => JSX.Element; headerEnd?: () => JSX.Element;
  message: () => Message;
  memory: ReturnType<ConversationMemory["get"]>;
  actions: ChatActions;
  send: (body: string) => Promise<boolean>;
  waiting: boolean;
  error: string;
  busy: boolean;
  covered: boolean;
  close: () => void;
}) {
  return <div role="region" aria-label="Thread conversation" class="message-pane thread-pane" inert={props.covered}>
    <header class="pane-header">{props.headerStart?.()}<div class="pane-heading"><h2 tabindex={-1}><Icon name="thread"/>Thread</h2></div><button class="icon-button thread-back" aria-label="Close thread" title="Close thread" onClick={props.close}><Icon name="close"/></button>{props.headerEnd?.()}</header>
    <div class="parent-preview"><h3>Replies</h3><div class="parent-author"><Avatar name={props.message().author_account_id || props.message().author_display_name}/><strong style={{color:avatarColor(props.message().author_account_id || props.message().author_display_name)}}>{props.message().author_display_name}</strong></div><MessageContent text={props.message().body}/></div>
    <div class="empty-pane"><p>{props.waiting ? "Opening thread…" : "Start the conversation here."}</p><Show when={props.error}><p role="alert">{props.error}</p></Show></div>
    <Composer id="pending-thread" memory={props.memory} actions={{...props.actions,send:(_id,body)=>props.send(body)}} blocked={props.waiting || props.busy} reason={props.waiting ? "Opening thread…" : "Another action is in progress."} thread={true} placeholder="Reply in thread"/>
  </div>;
}
