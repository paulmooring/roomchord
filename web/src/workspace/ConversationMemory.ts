import { createSignal } from "solid-js";
import type { ViewState } from "../bridge/types";

export type ScrollAnchor = { id: string; seq: number; offset: number };
export type ScrollPosition = { anchor?: ScrollAnchor; following: boolean; unreadBoundary?: number };
function createConversationDraft() {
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

export function createConversationMemory() {
  const entries = new Map<string, ReturnType<typeof createConversationDraft>>();
  const replyDrafts = new Map<string, { parent: string; value: ReturnType<typeof createConversationDraft> }>();
  let account: string | undefined;
  function clear() {
    for (const value of entries.values()) value.purge();
    entries.clear();
    for (const entry of replyDrafts.values()) entry.value.purge();
    replyDrafts.clear();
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
      for (const [key, entry] of replyDrafts) if (!visible.has(entry.parent)) { entry.value.purge(); replyDrafts.delete(key); }
      for (const [id, value] of entries) {
        if (!visible.has(id)) { value.purge(); entries.delete(id); }
      }
    },
    get(id: string) {
      // Each memory instance belongs to one configured instance and current account.
      let value = entries.get(id);
      if (!value) { value = createConversationDraft(); entries.set(id, value); }
      return value;
    },
    replyDraft(parent: string, message: string) {
      const key = JSON.stringify([parent,message]);
      let entry = replyDrafts.get(key);
      if (!entry) { entry = {parent,value:createConversationDraft()}; replyDrafts.set(key,entry); }
      return entry.value;
    },
    discardEmptyReply(parent: string, message: string) {
      const key = JSON.stringify([parent,message]);
      const entry = replyDrafts.get(key);
      if (entry && !entry.value.draft()) { entry.value.purge(); replyDrafts.delete(key); }
    },
    forgetReply(parent: string, message: string) {
      const key = JSON.stringify([parent,message]);
      replyDrafts.get(key)?.value.purge(); replyDrafts.delete(key);
    },
    clear,
  };
}
export type ConversationMemory = ReturnType<typeof createConversationMemory>;
