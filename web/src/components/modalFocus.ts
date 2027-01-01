// Native dialogs establish the modal boundary. Keep keyboard focus inside the
// topmost dialog even in webviews that would otherwise tab into window chrome.
export function installModalFocus() {
  function trap(event: KeyboardEvent) {
    if (event.key !== "Tab" || event.defaultPrevented) return;
    const dialog = Array.from(document.querySelectorAll<HTMLDialogElement>("dialog[open]")).at(-1);
    if (!dialog) return;
    const controls = Array.from(dialog.querySelectorAll<HTMLElement>(
      'button, input, select, textarea, a[href], [tabindex], [contenteditable="true"]'
    )).filter(control => control.closest("dialog") === dialog && control.tabIndex >= 0 &&
      !control.matches(":disabled, input[type=hidden]") && !control.closest("[hidden], [inert]") &&
      control.getClientRects().length > 0);
    if (!controls.length) {
      event.preventDefault();
      dialog.focus();
      return;
    }
    const first = controls[0], last = controls.at(-1)!;
    const focused = document.activeElement;
    if (!dialog.contains(focused) || focused === dialog || (event.shiftKey ? focused === first : focused === last)) {
      event.preventDefault();
      (event.shiftKey ? last : first).focus();
    }
  }
  document.addEventListener("keydown", trap);
  return () => document.removeEventListener("keydown", trap);
}
