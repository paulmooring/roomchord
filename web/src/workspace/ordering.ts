import type { Category, Conversation, ViewState, Command, CommandPayload } from "../bridge/types";

type OrderedItem = { id: string; position?: number; can_manage: boolean };
export type PositionChange = { id: string; position: number };
const MIN = -2147483648;
const MAX = 2147483647;
const STEP = 1024;

export function firstPosition(items: OrderedItem[]): number | undefined {
  if (!items.length) return 0;
  const first = Math.min(...items.map(item => item.position ?? 0));
  return first > MIN ? Math.max(MIN, first - STEP) : undefined;
}
export function channelSiblings(view: ViewState, categoryId: string | null): Conversation[] {
  return categoryId === null ? view.uncategorized_channels
    : view.categories.find(category => category.id === categoryId)?.channels ?? [];
}
export function visibleChannel(view: ViewState, id: string) {
  return [...view.uncategorized_channels, ...view.categories.flatMap(category => category.channels)].find(item => item.id === id);
}
export function canMoveChannel(view: ViewState, channel: Conversation, destination: string | null) {
  if (!channel.can_manage) return false;
  const source = channel.category_id ?? null;
  if (source === destination) return true;
  const sourceCategory = view.categories.find(category => category.id === source);
  const destinationCategory = view.categories.find(category => category.id === destination);
  if (destination && !destinationCategory) return false;
  if (view.can_manage_channels) return true;
  return !!sourceCategory?.can_manage && !!destinationCategory?.can_manage;
}

// Prefer a single sparse position patch. When ranks collide, find the
// smallest authorized window with room to re-space the visible order.
export function planPosition(items: OrderedItem[], moved: OrderedItem, insert: number): PositionChange[] | undefined {
  const remaining = items.filter(item => item.id !== moved.id);
  const at = Math.max(0, Math.min(insert, remaining.length));
  const ordered = [...remaining.slice(0, at), moved, ...remaining.slice(at)];
  for (let width = 1; width <= ordered.length; width++) {
    for (let start = Math.max(0, at - width + 1); start <= Math.min(at, ordered.length - width); start++) {
      const end = start + width;
      const lower = start === 0 ? MIN - 1 : ordered[start - 1].position ?? 0;
      const upper = end === ordered.length ? MAX + 1 : ordered[end].position ?? 0;
      if (upper - lower <= width) continue;
      const window = ordered.slice(start, end);
      const step = Math.min(STEP, Math.floor((upper - lower) / (width + 1)));
      // An open lower edge uses the upper neighbor as its anchor.
      const base = start === 0 && end < ordered.length ? upper - step * (width + 1)
        : start === 0 && end === ordered.length ? -step : lower;
      const changes = window.map((item, index) => ({id: item.id, position: base + step * (index + 1)}))
        .filter((change, index) => change.id === moved.id || change.position !== window[index].position);
      if (changes.every(change => window.find(item => item.id === change.id)?.can_manage && change.position >= MIN && change.position <= MAX)) {
        // Move across categories last, after any required destination rank updates.
        return [...changes.filter(change => change.id !== moved.id), ...changes.filter(change => change.id === moved.id)];
      }
    }
  }
  return undefined;
}

// Core serializes management commands. Wait for its acknowledgement and the
// authoritative projection before sending the next patch.
export async function awaitMutation(view: () => ViewState, command: Command, payload: CommandPayload,
  current: () => boolean, applied: (state: ViewState) => boolean, kind: string): Promise<boolean> {
  if (!current() || view().action_busy) return false;
  const previous = view().command_outcome?.request_id;
  try { if (!await command(payload)) return false; } catch { return false; }
  let confirmed = false;
  const deadline = Date.now() + 12000;
  while (current() && Date.now() < deadline) {
    const state = view();
    const outcome = state.command_outcome;
    if (outcome?.request_id !== previous && outcome?.kind === kind) {
      if (!outcome.ok) return false;
      confirmed = true;
    }
    if (confirmed && !state.action_busy && applied(state)) return true;
    await new Promise(resolve => setTimeout(resolve, 40));
  }
  return false;
}

export function categoryById(view: ViewState, id: string): Category | undefined {
  return view.categories.find(category => category.id === id);
}

// The integer lower bound can already be occupied by an existing category or
// channel. Re-space the smallest manageable visible window before creation.
export async function prepareFirstPosition(view: () => ViewState, command: Command, kind: "category" | "channel",
  category: string | null, current: () => boolean): Promise<number | undefined> {
  const siblings = (state: ViewState) => kind === "category" ? state.categories : channelSiblings(state,category);
  const original = siblings(view());
  const direct = firstPosition(original);
  if (direct !== undefined) return direct;
  const placeholder = {id:"new-item",position:0,can_manage:true};
  const plan = planPosition(original,placeholder,0);
  if (!plan) return undefined;
  const expected = new Map(original.map(row=>[row.id,row.position]));
  for (const change of plan) {
    if (change.id === placeholder.id) continue;
    if (!current() || !view().can_manage_channels || siblings(view()).length !== expected.size ||
        siblings(view()).some(row=>!expected.has(row.id) || expected.get(row.id)!==row.position || row.id===change.id&&!row.can_manage)) return undefined;
    const payload=kind==="category" ? {type:"update_category",category_id:change.id,position:change.position}
      : {type:"update_channel",conversation_id:change.id,position:change.position};
    if (!await awaitMutation(view,command,payload,current,state=>siblings(state).some(row=>row.id===change.id&&row.position===change.position),kind+"_updated")) return undefined;
    expected.set(change.id,change.position);
  }
  return plan.find(change=>change.id===placeholder.id)?.position;
}
