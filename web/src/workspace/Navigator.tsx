import { For, Show } from "solid-js";
import type { Conversation, ViewState } from "../bridge/types";
import type { Editor } from "./types";
import { UnreadCount, UnreadThreads } from "./Unread";

export function Navigator(props: {
  view: () => ViewState;
  select: (id: string) => void;
  edit: (kind: Editor["kind"], id?: string, scopeType?: Editor["scopeType"]) => void;
  collapsed: () => ReadonlySet<string>;
  toggle: (key: string, expanded?: boolean) => void;
}) {
  const view = props.view;
  const busy = () => view().action_busy;
  const expanded = (key: string) => !props.collapsed().has(key);
  const active = () => view().active_conversation;
  function SectionButton(section: { id: string; label: string }) {
    return <button class="section-toggle" type="button" aria-expanded={expanded(section.id) ? "true" : "false"} onClick={() => props.toggle(section.id)}>
      <span aria-hidden="true">{expanded(section.id) ? "▾" : "▸"}</span> {section.label}
    </button>;
  }
  function row(conversation: () => Conversation) {
    const isChannel = () => conversation().kind === "channel";
    return <div class="nav-row">
      <button class={conversation().has_unread ? "nav-item unread" : "nav-item"}
        type="button" title={isChannel() ? "# " + conversation().name : conversation().label} aria-current={active()?.id === conversation().id ? "page" : undefined}
        onClick={() => props.select(conversation().id)}>
        <span class="nav-label">{isChannel() ? "# " : ""}{isChannel() ? conversation().name : conversation().label}</span>
        <UnreadCount count={conversation().unread_count} hasUnread={conversation().has_unread} />
        <UnreadThreads unread={conversation().has_unread_threads} />
        <Show when={conversation().archived}><span class="badge">Archived</span></Show>
      </button>
      <Show when={isChannel() && conversation().can_manage}>
        <button class="compact" disabled={busy()} onClick={() => props.edit("channel", conversation().id)}>Edit</button>
        <button class="compact" disabled={busy()} onClick={() => props.edit("scope", conversation().id, "channel")}>Roles</button>
      </Show>
    </div>;
  }
  return <aside class="sidebar" aria-label="Conversations">
    <Show when={view().community} fallback={<h2>Communities</h2>}>
      <h2 class="community-name">{view().community?.name}</h2>
      <Show when={view().can_manage_channels}>
        <div class="toolbar">
          <button disabled={busy()} onClick={() => props.edit("category")}>New category</button>
          <button disabled={busy()} onClick={() => props.edit("channel")}>New channel</button>
        </div>
      </Show>
      <nav aria-label="Channels">
        <For each={view().categories} keyed={category => category.id}>{category => <div class="category">
          <div class="category-heading">
            <SectionButton id={`category:${category().id}`} label={category().name} />
            <Show when={category().can_manage}>
              <button class="compact" disabled={busy()} onClick={() => props.edit("category", category().id)}>Edit</button>
              <button class="compact" disabled={busy()} onClick={() => props.edit("scope", category().id, "category")}>Roles</button>
            </Show>
          </div>
          <Show when={expanded(`category:${category().id}`)}>
            <For each={category().channels} keyed={channel => channel.id}>{row}</For>
          </Show>
        </div>}</For>
        <Show when={view().uncategorized_channels.length}>
          <div class="category"><SectionButton id="uncategorized" label="Uncategorized" />
            <Show when={expanded("uncategorized")}>
              <For each={view().uncategorized_channels} keyed={channel => channel.id}>{row}</For>
            </Show>
          </div>
        </Show>
        <Show when={!view().uncategorized_channels.length && !view().categories.some(category => category.channels.length)}>
          <p class="muted">No visible channels.</p>
        </Show>
      </nav>
    </Show>
    <nav class="direct-messages" aria-label="Direct Messages">
      <SectionButton id="direct" label="Direct Messages" />
      <button disabled={busy()} onClick={() => props.edit("dm")}>New DM / Group DM</button>
      <Show when={expanded("direct")}>
        <For each={[...view().dms, ...view().group_dms]} keyed={dm => dm.id}>{row}</For>
        <Show when={!view().dms.length && !view().group_dms.length}><p class="muted">No direct messages.</p></Show>
      </Show>
    </nav>
  </aside>;
}
