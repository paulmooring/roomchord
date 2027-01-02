import type { JSX } from "@solidjs/web";
import { Brand } from "../components/primitives";
import { Icon, Avatar } from "../components/Icon";
import { For, Show } from "solid-js";
import type { Conversation, ViewState } from "../bridge/types";
import type { Editor } from "./types";
import { UnreadCount, UnreadThreads } from "./Unread";

export function Navigator(props: {
  header?: JSX.Element; skip?: JSX.Element; instance: string; openCommunity: () => void;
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
      <span class={expanded(section.id) ? "section-chevron expanded" : "section-chevron"}><Icon name="chevron" /></span> {section.label}
    </button>;
  }
  function row(conversation: () => Conversation) {
    const isChannel = () => conversation().kind === "channel";
    return <div class="nav-row">
      <button class={conversation().has_unread ? "nav-item unread" : "nav-item"}
        type="button" title={isChannel() ? "# " + conversation().name : conversation().label} aria-current={active()?.id === conversation().id ? "page" : undefined}
        onClick={() => props.select(conversation().id)}>
        <Show when={isChannel()} fallback={<Show when={conversation().kind === "group_dm"} fallback={<Avatar name={conversation().participants.find(person => person.account_id !== view().account_id)?.account_id || conversation().label} />}><Icon name="group" /></Show>}><Icon name="hash" /></Show><span class="nav-label"><Show when={isChannel()}><span class="visually-hidden"># </span></Show>{isChannel() ? conversation().name : conversation().label}</span>
        <UnreadCount count={conversation().unread_count} hasUnread={conversation().has_unread} />
        <UnreadThreads unread={conversation().has_unread_threads} />
        <Show when={conversation().archived}><span class="badge">Archived</span></Show>
      </button>
      <Show when={isChannel() && conversation().can_manage}>
        <button class="icon-button row-action" aria-label="Edit" title="Edit channel" disabled={busy()} onClick={() => props.edit("channel", conversation().id)}><Icon name="edit" /></button>
        <button class="icon-button row-action" aria-label="Roles" title="Channel roles" disabled={busy()} onClick={() => props.edit("scope", conversation().id, "channel")}><Icon name="shield" /></button>
      </Show>
    </div>;
  }
  return <aside class="sidebar" aria-label="Conversations">
    <div class="sidebar-brand"><Brand />{props.header}{props.skip}</div>
    <div class="sidebar-navigation">
    <Show when={view().community} fallback={<h2>Communities</h2>}>
      <button class="community-topic" type="button" onClick={props.openCommunity}>
        <span><strong>{view().community?.name}</strong><small>{props.instance.replace(/^https?:\/\//, "")}</small></span><Icon name="chevron" />
      </button>
      <Show when={view().can_manage_channels}>
        <div class="channel-tools"><span>Channels</span>
          <button class="icon-button" aria-label="New category" title="New category" disabled={busy()} onClick={() => props.edit("category")}><Icon name="folder" /></button>
          <button class="icon-button" aria-label="New channel" title="New channel" disabled={busy()} onClick={() => props.edit("channel")}><Icon name="plus" /></button>
        </div>
      </Show>
      <nav aria-label="Channels">
        <For each={view().categories} keyed={category => category.id}>{category => <div class="category">
          <div class="category-heading">
            <SectionButton id={`category:${category().id}`} label={category().name} />
            <Show when={category().can_manage}>
              <button class="icon-button row-action" aria-label="Edit" title="Edit category" disabled={busy()} onClick={() => props.edit("category", category().id)}><Icon name="edit" /></button>
              <button class="icon-button row-action" aria-label="Roles" title="Category roles" disabled={busy()} onClick={() => props.edit("scope", category().id, "category")}><Icon name="shield" /></button>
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
      <div class="category-heading"><SectionButton id="direct" label="Direct Messages" /><button class="icon-button" aria-label="New DM / Group DM" title="New DM / Group DM" disabled={busy()} onClick={() => props.edit("dm")}><Icon name="plus" /></button></div>
      <Show when={expanded("direct")}>
        <For each={[...view().dms, ...view().group_dms]} keyed={dm => dm.id}>{row}</For>
        <Show when={!view().dms.length && !view().group_dms.length}><p class="muted">No direct messages.</p></Show>
      </Show>
    </nav>
    </div><div class="sidebar-wave" aria-hidden="true" />
  </aside>;
}
