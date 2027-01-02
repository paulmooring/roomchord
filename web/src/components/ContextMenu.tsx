import { For, onCleanup } from "solid-js";

export type MenuAction = { key?: string; label: string; run: () => void; disabled?: boolean };
export type MenuLocation = { x: number; y: number; trigger: HTMLElement };

export function menuLocation(event: MouseEvent, trigger: HTMLElement): MenuLocation {
  const bounds = trigger.getBoundingClientRect();
  return { trigger, x: event.clientX || bounds.left, y: event.clientY || bounds.bottom };
}
export function keyboardMenuLocation(trigger: HTMLElement): MenuLocation {
  const bounds = trigger.getBoundingClientRect();
  return { trigger, x: bounds.left + 8, y: bounds.bottom };
}

export function ContextMenu(props: {
  location: MenuLocation;
  label: string;
  items: MenuAction[];
  close: (restore?: boolean) => void;
}) {
  let menu!: HTMLDivElement;
  const controls = () => Array.from(menu?.querySelectorAll<HTMLButtonElement>("button:not(:disabled)") ?? []);
  function outside(event: PointerEvent) {
    if (!(event.target instanceof Node) || !menu?.contains(event.target)) props.close(false);
  }
  function resize(event: Event) { if (!(event.target instanceof Node) || !menu?.contains(event.target)) props.close(false); }
  document.addEventListener("pointerdown", outside, true);
  window.addEventListener("resize", resize);
  window.addEventListener("scroll", resize, true);
  onCleanup(() => {
    document.removeEventListener("pointerdown", outside, true);
    window.removeEventListener("resize", resize);
    window.removeEventListener("scroll", resize, true);
  });
  return <div role="menu" tabindex={-1} aria-label={props.label} class="context-menu" ref={element => {
    menu = element;
    queueMicrotask(() => {
      if (!element.isConnected) return;
      const bounds = element.getBoundingClientRect();
      element.style.left = Math.max(8, Math.min(props.location.x, innerWidth - bounds.width - 8)) + "px";
      element.style.top = Math.max(8, Math.min(props.location.y, innerHeight - bounds.height - 8)) + "px";
      (controls()[0] ?? element).focus({preventScroll:true});
    });
  }} onKeyDown={event => {
    const buttons = controls();
    const index = buttons.indexOf(document.activeElement as HTMLButtonElement);
    if (event.key === "Escape" || event.key === "Tab") { event.preventDefault(); event.stopPropagation(); props.close(); }
    else if (["ArrowDown","ArrowUp","Home","End"].includes(event.key)) {
      event.preventDefault(); event.stopPropagation();
      const next = event.key === "Home" ? 0 : event.key === "End" ? buttons.length - 1 :
        (index + (event.key === "ArrowDown" ? 1 : buttons.length - 1)) % buttons.length;
      buttons[next]?.focus({preventScroll:true});
    }
  }}>
    <For each={props.items} keyed={item=>item.key??item.label}>{item => <button type="button" role="menuitem" disabled={item().disabled} onClick={() => {
      props.close();
      item().run();
    }}>{item().label}</button>}</For>
  </div>;
}
