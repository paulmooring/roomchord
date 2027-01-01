import { createSignal } from "solid-js";
import type { ViewState } from "../bridge/types";

export type ScrollAnchor = { id: string; seq: number; offset: number };
export type ScrollPosition = { anchor?: ScrollAnchor; following: boolean; unreadBoundary?: number };
export function createConversationMemory() {
  const entries = new Map<string, ReturnType<typeof entry>>();
  let account: string | undefined;
  function entry() {
    const [draft, setDraft] = createSignal("");
    const [submitting, setSubmitting] = createSignal(false);
    let revision = 0;
    let active = true;
    return {
      draft, submitting, setSubmitting,
      change(value: string) { if (active) { revision++; setDraft(value); } },
      revision: () => revision,
      active: () => active,
      purge() { active = false; revision++; setDraft(""); setSubmitting(false); },
      position: undefined as ScrollPosition | undefined,
    };
  }
  function clear() {
    for (const value of entries.values()) value.purge();
    entries.clear();
  }
  return {
    reconcile(view: ViewState) {
      if (!view.synchronized) return;
      if (account !== view.account_id) { clear(); account = view.account_id; }
      const visible = new Set(view.accessible_conversation_ids ?? [
        ...view.categories.flatMap(category => category.channels.map(channel => channel.id)),
        ...view.uncategorized_channels.map(channel => channel.id),
        ...view.dms.map(dm => dm.id), ...view.group_dms.map(dm => dm.id),
        view.active_conversation?.id, view.active_thread?.id,
      ]);
      for (const [id, value] of entries) {
        if (!visible.has(id)) { value.purge(); entries.delete(id); }
      }
    },
    get(id: string) {
      // Each memory instance belongs to one configured instance and current account.
      let value = entries.get(id);
      if (!value) { value = entry(); entries.set(id, value); }
      return value;
    },
    clear,
  };
}
export type ConversationMemory = ReturnType<typeof createConversationMemory>;
