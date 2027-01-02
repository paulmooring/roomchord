import { createEffect, createSignal, onCleanup, Show } from "solid-js";
import { Icon } from "./Icon";

export function FeedbackBanner(props: { text: string; identity?: string; temporary?: boolean; class?: string }) {
  const [visible, setVisible] = createSignal(false);
  const [closing, setClosing] = createSignal(false);
  let expire: ReturnType<typeof setTimeout> | undefined;
  let closeTimer: ReturnType<typeof setTimeout> | undefined;
  let previous = "";
  function cancelTimers() {
    clearTimeout(expire);
    clearTimeout(closeTimer);
  }
  function dismiss() {
    cancelTimers();
    setClosing(true);
    closeTimer = setTimeout(() => { setVisible(false); setClosing(false); }, 140);
  }
  createEffect(() => JSON.stringify([props.text, props.identity, props.temporary]), identity => {
    if (identity === previous) return;
    previous = identity;
    cancelTimers();
    setClosing(false);
    setVisible(!!props.text);
    if (props.text && props.temporary) expire = setTimeout(dismiss, 4500);
  });
  onCleanup(cancelTimers);
  return <Show when={visible() && props.text}>
    <div class={`feedback-banner ${props.temporary ? "success" : "notice"} ${closing() ? "closing" : ""} ${props.class ?? ""}`}>
      <p role="status">{props.text}</p>
      <button type="button" class="icon-button" aria-label="Dismiss notification" title="Dismiss notification" onClick={dismiss}><Icon name="close" /></button>
    </div>
  </Show>;
}
