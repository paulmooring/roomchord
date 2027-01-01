import { Show } from "solid-js";

export function UnreadCount(props: { count: number; hasUnread: boolean }) {
  return <Show when={props.hasUnread}>
    <span class="unread-badge unread-count" aria-label={`${props.count} unread messages`}>{props.count}</span>
  </Show>;
}

export function UnreadThreads(props: { unread: boolean }) {
  return <Show when={props.unread}>
    <span class="unread-thread-dot" title="Unread threads" aria-label="Unread threads" />
  </Show>;
}
