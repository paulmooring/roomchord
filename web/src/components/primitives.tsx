import { createSignal, onCleanup, Show } from "solid-js";
import type { JSX } from "@solidjs/web";
import styles from "./primitives.module.css";
import wordmark from "../assets/branding/horizontal-signal.svg";

type ButtonProps = JSX.IntrinsicElements["button"] & { variant?: "primary" | "danger" | "icon" };

export function Button(props: ButtonProps) {
  return <button ref={props.ref} aria-label={props["aria-label"]} aria-pressed={props["aria-pressed"]} onClick={props.onClick} disabled={props.disabled} autofocus={props.autofocus}
    type={props.type ?? "button"} class={`${styles.button} ${props.variant ? styles[props.variant] : ""} ${props.class ?? ""}`}>{props.children}</button>;
}

export function Notice(props: { children: JSX.Element }) {
  return <p class={styles.notice} role="status">{props.children}</p>;
}

export function TextField(props: { id: string; label: string; children: JSX.Element }) {
  return <label class={styles.field} for={props.id}>{props.label}{props.children}</label>;
}

export function Brand() {
  return <h1 class={styles.brand}><img src={wordmark} alt="Squelch" /></h1>;
}

export function ConfirmAction(props: {
  title: string;
  description: string;
  label: string;
  disabled: boolean;
  confirm: () => boolean | Promise<boolean>;
  fallbackFocus?: () => HTMLElement | undefined;
  triggerContent?: JSX.Element;
  triggerClass?: string;
}) {
  const [open, setOpen] = createSignal(false);
  const [pending, setPending] = createSignal(false);
  let submitting = false;
  let trigger!: HTMLButtonElement;
  let dialog!: HTMLDialogElement;
  let alive = true;
  onCleanup(() => {
    alive = false;
    if (props.fallbackFocus && (document.activeElement === document.body || document.activeElement === trigger || dialog?.contains(document.activeElement))) {
      requestAnimationFrame(() => {
        const fallback = props.fallbackFocus?.();
        if (fallback?.isConnected && (document.activeElement === document.body || !document.activeElement?.isConnected)) fallback.focus({preventScroll:true});
      });
    }
  });
  function close() {
    dialog?.close();
    setOpen(false);
    if (trigger?.isConnected && !trigger.disabled) trigger.focus();
    else props.fallbackFocus?.()?.focus({preventScroll:true});
  }
  async function confirm() {
    if (submitting || props.disabled || !alive) return;
    submitting = true;
    setPending(true);
    try { await props.confirm(); }
    finally {
      if (alive) {
        setPending(false);
        submitting = false;
        close();
      }
    }
  }
  return <>
    <Button ref={trigger} class={props.triggerClass} aria-label={props.label} disabled={props.disabled} onClick={() => setOpen(true)}>{props.triggerContent ?? props.label}</Button>
    <Show when={open()}>
      <dialog class={styles.dialog} aria-label={props.title} aria-busy={pending() ? "true" : "false"}
        ref={element => { dialog = element; queueMicrotask(() => { if (element.isConnected && alive) { element.showModal(); element.querySelector<HTMLButtonElement>("button")?.focus(); } }); }}
        onCancel={event => { event.preventDefault(); if (!submitting) close(); }}
        onKeyDown={event => {
          if (event.key !== "Tab") return;
          const buttons = Array.from(dialog.querySelectorAll<HTMLButtonElement>("button:not(:disabled)"));
          event.preventDefault();
          if (!buttons.length) return;
          const index = buttons.indexOf(document.activeElement as HTMLButtonElement);
          buttons[(index + (event.shiftKey ? buttons.length - 1 : 1)) % buttons.length]?.focus();
        }}>
        <h2>{props.title}</h2>
        <p>{props.description}</p>
        <div class={styles.actions}>
          <Button autofocus disabled={pending()} onClick={close}>Cancel</Button>
          <Button variant="danger" disabled={props.disabled || pending()} onClick={() => void confirm()}>
            {pending() ? "Submitting…" : props.label}
          </Button>
        </div>
      </dialog>
    </Show>
  </>;
}
