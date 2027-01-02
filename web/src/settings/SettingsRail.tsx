import { For, Show } from "solid-js";
import type { ViewState } from "../bridge/types";

export type SettingsPage = "overview" | "members" | "invitations" | "incoming" | "review" | "channels" | "account" | "devices";
export const personalPage = (page?: SettingsPage) => page === "account" || page === "devices";

export function canManageChannels(view: ViewState) {
  return view.can_manage_channels || view.categories.some(category => category.can_manage || category.channels.some(channel => channel.can_manage)) || view.uncategorized_channels.some(channel => channel.can_manage);
}

export function communityPages(view: ViewState): { id: SettingsPage; label: string }[] {
  if (!view.synchronized) return [];
  const pages: { id: SettingsPage; label: string }[] = [];
  if (view.community) pages.push({ id: "overview", label: "Community" }, { id: "members", label: "Members" });
  if (view.community && view.invite) pages.push({ id: "invitations", label: "Invitations" });
  pages.push({ id: "incoming", label: "Incoming invitations" });
  if (view.community && view.review) pages.push({ id: "review", label: "Join requests" });
  if (canManageChannels(view)) pages.push({ id: "channels", label: "Channels & access" });
  return pages;
}

export function SettingsRail(props: { view: () => ViewState; page: SettingsPage; select: (page: SettingsPage) => void }) {
  const items = () => communityPages(props.view());
  return <nav class="settings-rail" aria-label="Settings">
    <Show when={items().length}>
      <h2>{props.view().community?.name ?? "Community access"}</h2>
      <For each={items()} keyed={item => item.id}>{item => <button type="button" aria-current={props.page === item().id ? "page" : undefined} onClick={() => props.select(item().id)}>{item().label}</button>}</For>
    </Show>
    <h2>Personal</h2>
    <button type="button" aria-current={props.page === "account" ? "page" : undefined} onClick={() => props.select("account")}>My account</button>
    <button type="button" aria-current={props.page === "devices" ? "page" : undefined} onClick={() => props.select("devices")}>Devices</button>
  </nav>;
}
