import { Show } from "solid-js";
import { Button, Notice, TextField } from "../components/primitives";
import type { ChatActions } from "./types";
import type { ConversationMemory } from "./ConversationMemory";

export function Composer(props: {
  id: string; memory: ReturnType<ConversationMemory["get"]>; actions: ChatActions;
  blocked: boolean; reason: string; thread: boolean;
}) {
  const memory = props.memory;
  const fieldId = props.thread ? "thread-message" : "message";
  let composing = false;
  const valid = () => !!memory.draft().trim() && !memory.draft().includes("\0") && new TextEncoder().encode(memory.draft()).length <= 4096;
  async function submit() {
    if (props.blocked || memory.submitting() || !valid() || composing || !memory.active()) return;
    const body = memory.draft();
    const revision = memory.revision();
    memory.setSubmitting(true);
    try {
      const accepted = await props.actions.send(props.id, body);
      if (accepted && memory.active() && memory.revision() === revision) memory.change("");
    } finally {
      if (memory.active()) memory.setSubmitting(false);
    }
  }
  return <form class="composer" onSubmit={event => { event.preventDefault(); void submit(); }}>
    <Show when={props.blocked}><Notice>{props.reason}</Notice></Show>
    <TextField id={fieldId} label={props.thread ? "Thread message" : "Message"}>
      <textarea id={fieldId} value={memory.draft()} disabled={props.blocked}
        onInput={event => memory.change(event.currentTarget.value)}
        onCompositionStart={() => { composing = true; }} onCompositionEnd={() => { composing = false; }}
        onKeyDown={event => {
          if (event.key !== "Enter" || event.shiftKey || event.isComposing || composing || event.keyCode === 229) return;
          event.preventDefault(); void submit();
        }} />
    </TextField>
    <div class="composer-actions">
      <small class="muted">{new TextEncoder().encode(memory.draft()).length > 4096 ? "Message exceeds 4096 bytes." : "Enter to send · Shift+Enter for a new line"}</small>
      <Button variant="primary" type="submit" disabled={props.blocked || memory.submitting() || !valid()}>Send</Button>
    </div>
  </form>;
}
