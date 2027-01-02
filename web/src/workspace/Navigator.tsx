import type { JSX } from "@solidjs/web";
import { createEffect, createSignal, For, onCleanup, Show, untrack } from "solid-js";
import { Brand } from "../components/primitives";
import { Icon, Avatar } from "../components/Icon";
import { ContextMenu, keyboardMenuLocation, menuLocation, type MenuAction, type MenuLocation } from "../components/ContextMenu";
import type { Category, Conversation, Command, ViewState } from "../bridge/types";
import type { Editor } from "./types";
import { UnreadCount, UnreadThreads } from "./Unread";
import { awaitMutation, canMoveChannel, categoryById, channelSiblings, prepareFirstPosition, planPosition, visibleChannel } from "./ordering";

type Target = { kind: "channel"; id: string } | { kind: "category"; id: string } | { kind: "direct"; id: string } | { kind: "community" } | { kind: "direct-list" } | { kind: "uncategorized" };
type Drag = { kind: "channel" | "category"; id: string };
type Move = { kind: "channel" | "category"; id: string; destination: string | null; index: number };
type Creation = { kind: "category" | "channel"; category: string | null };

export function Navigator(props: {
  header?: JSX.Element; skip?: JSX.Element; instance: string; openCommunity: () => void;
  view: () => ViewState;
  select: (id: string) => void;
  command: Command;
  profile?: (accountId: string) => void;
  edit: (kind: Editor["kind"], id?: string, scopeType?: Editor["scopeType"]) => void;
  collapsed: () => ReadonlySet<string>;
  toggle: (key: string, expanded?: boolean) => void;
}) {
  const view = props.view;
  const [menu, setMenu] = createSignal<{target: Target; location: MenuLocation; destinations?: boolean}>();
  const [drag, setDrag] = createSignal<Drag>();
  const [drop, setDrop] = createSignal("");
  const [creating, setCreating] = createSignal<Creation>();
  const [submitting, setSubmitting] = createSignal(false);
  const [notice, setNotice] = createSignal("");
  const [confirmation, setConfirmation] = createSignal<{move:Move; signature:string}>();
  const [leaving, setLeaving] = createSignal<string>();
  const busy = () => view().action_busy || submitting();
  const expanded = (key: string) => !props.collapsed().has(key);
  const active = () => view().active_conversation;
  let alive = true;
  let creationTrigger: HTMLElement | undefined;
  const session = untrack(() => JSON.stringify([view().account_id, view().generation]));
  const current = () => alive && view().synchronized && JSON.stringify([view().account_id, view().generation]) === session;
  onCleanup(() => { alive = false; });

  function closeMenu(restore = true) {
    const trigger = menu()?.location.trigger;
    setMenu(undefined);
    if (restore && trigger?.isConnected) trigger.focus({preventScroll:true});
  }
  function showMenu(event: MouseEvent, target: Target, trigger: HTMLElement) {
    event.preventDefault(); event.stopPropagation();
    setMenu({target, location: menuLocation(event, trigger)});
  }
  function menuKey(event: KeyboardEvent, target: Target, trigger: HTMLElement) {
    if (event.key !== "ContextMenu" && !(event.shiftKey && event.key === "F10")) return;
    event.preventDefault(); event.stopPropagation();
    setMenu({target, location: keyboardMenuLocation(trigger)});
  }
  const canCreate = (category: string | null) => view().can_manage_channels && (!category || !!categoryById(view(),category));
  function startCreate(kind: Creation["kind"], category: string | null) {
    if (busy() || !(kind === "category" ? view().can_manage_channels : canCreate(category))) return;
    setNotice("");
    creationTrigger=document.activeElement as HTMLElement;
    setCreating({kind, category});
    if (kind === "channel") props.toggle(category ? "category:" + category : "uncategorized", true);
  }

  function cancelCreation() {
    setCreating(undefined);
    queueMicrotask(()=>{if(creationTrigger?.isConnected)creationTrigger.focus({preventScroll:true});});
  }
  function InlineCreate(item: { kind: Creation["kind"]; category: string | null }) {
    const visible = () => creating()?.kind === item.kind && creating()?.category === item.category;
    return <Show when={visible()}>
      <form class="inline-create" aria-label={item.kind === "category" ? "New category" : "New channel"} onSubmit={async event => {
        event.preventDefault();
        if (busy() || !(item.kind === "category" ? view().can_manage_channels : canCreate(item.category))) return;
        const name = String(new FormData(event.currentTarget).get("name")).trim();
        if (!name || name.length > 64) return;
        const community = view().community?.id;
        if (!community) return;
        const siblings = item.kind === "category" ? view().categories : channelSiblings(view(), item.category);
        const known = new Set(siblings.map(row => row.id));
        setSubmitting(true); setNotice("");
        try {
          const position = await prepareFirstPosition(view,props.command,item.kind,item.category,current);
          if (position === undefined || !current() || !(item.kind === "category" ? view().can_manage_channels : canCreate(item.category))) {
            if(alive)setNotice("No safe position is available at the top with your current permissions."); return;
          }
          const payload = item.kind === "category" ? {type:"create_category",community_id:community,name,position,access_mode:"community"}
            : {type:"create_channel",community_id:community,category_id:item.category,name,position,access_mode:"community"};
          const accepted = await awaitMutation(view, props.command, payload, current,
            state => (item.kind === "category" ? state.categories : channelSiblings(state, item.category)).some(row => !known.has(row.id) && row.name === name),
            item.kind + "_created");
          if (!current()) return;
          if (accepted) {
            const created=(item.kind==="category"?view().categories:channelSiblings(view(),item.category)).find(row=>!known.has(row.id)&&row.name===name);
            setCreating(undefined);
            queueMicrotask(()=>{if(created)document.querySelector<HTMLElement>(`[data-nav-id="${CSS.escape(created.id)}"]`)?.focus({preventScroll:true});});
          }
          else setNotice("Creation could not be confirmed. Check permissions and try again.");
        } finally { if (alive) setSubmitting(false); }
      }} onKeyDown={event => { if (event.key === "Escape" && !submitting()) { event.stopPropagation(); cancelCreation(); } }}>
        <input aria-label={item.kind === "category" ? "Category name" : "Channel name"} name="name" placeholder={item.kind === "category" ? "Category name" : "Channel name"} required maxlength="64" disabled={submitting()} ref={element => queueMicrotask(() => element.isConnected && element.focus())}/>
        <button type="submit" class="primary-action" disabled={busy()}>Create</button><button type="button" disabled={submitting()} onClick={cancelCreation}>Cancel</button>
      </form>
    </Show>;
  }

  function targetChannel(id: string) { return visibleChannel(view(), id); }
  function targetDirect(id: string) { return [...view().dms, ...view().group_dms].find(row => row.id === id); }
  function targetExists(target: Target) {
    if (target.kind === "channel") return !!targetChannel(target.id);
    if (target.kind === "category") return !!categoryById(view(), target.id);
    if (target.kind === "direct") return !!targetDirect(target.id);
    return target.kind !== "community" || !!view().community;
  }
  createEffect(() => ({ state: view(), menu: menu(), creation: creating() }), snapshot => {
    if (snapshot.menu && !targetExists(snapshot.menu.target)) closeMenu(false);
    const item = snapshot.creation;
    if (item && !(item.kind === "category" ? snapshot.state.can_manage_channels : canCreate(item.category))) setCreating(undefined);
  });

  function moveSignature(move: Move) {
    const state=view(), channel=targetChannel(move.id), source=channel?.category_id ?? null;
    const categories=[source,move.destination].map(id=>id?categoryById(state,id):undefined);
    const scopes=state.role_scopes.filter(scope=>scope.scope_id===move.id || categories.some(category=>category?.id===scope.scope_id))
      .map(scope=>[scope.role_id,scope.scope_id,[...scope.permissions].sort()]).sort((a,b)=>JSON.stringify(a).localeCompare(JSON.stringify(b)));
    return JSON.stringify([channel?.category_id,channel?.access_mode,channel?.can_manage,state.can_manage_channels,categories.map(c=>c&&[c.id,c.access_mode,c.can_manage]),scopes,
      channelSiblings(state,move.destination).map(c=>[c.id,c.position])]);
  }
  async function performMove(move: Move) {
    if (busy() || !current()) return;
    const item = move.kind === "category" ? categoryById(view(), move.id) : targetChannel(move.id);
    if (!item?.can_manage || move.kind === "channel" && !canMoveChannel(view(), item as Conversation, move.destination)) {
      setNotice("You do not have permission to move this item."); return;
    }
    const siblings = move.kind === "category" ? view().categories : channelSiblings(view(), move.destination);
    const plan = planPosition(siblings, item, move.index);
    if (!plan) { setNotice("No safe position is available with your current permissions."); return; }
    const expected = new Map(siblings.map(row=>[row.id,row.position]));
    setSubmitting(true); setNotice("");
    try {
      for (const change of plan) {
        const live = move.kind === "category" ? categoryById(view(), change.id) : targetChannel(change.id);
        const latest=move.kind==="category"?view().categories:channelSiblings(view(),move.destination);
        if (latest.length!==expected.size || latest.some(row=>!expected.has(row.id)||expected.get(row.id)!==row.position)) {
          if(alive)setNotice("The destination order changed. Review the current list before retrying."); return;
        }
        if (!current() || !live?.can_manage || move.kind === "channel" && change.id === move.id && !canMoveChannel(view(), live as Conversation, move.destination)) {
          if (alive) setNotice("Ordering changed or permission was lost. Review the current list."); return;
        }
        const movedChannel = move.kind === "channel" && change.id === move.id;
        if (live.position === change.position && (!movedChannel || (live as Conversation).category_id === move.destination)) continue;
        const payload = move.kind === "category" ? {type:"update_category",category_id:change.id,position:change.position}
          : {type:"update_channel",conversation_id:change.id,position:change.position,...(movedChannel ? {category_id:move.destination} : {})};
        const accepted = await awaitMutation(view, props.command, payload, current,
          state => {
            const updated = move.kind === "category" ? categoryById(state, change.id) : visibleChannel(state, change.id);
            return updated?.position === change.position && (!movedChannel || ((updated as Conversation).category_id ?? null) === move.destination);
          }, move.kind + "_updated");
        if (!accepted) { if (alive) setNotice("Could not confirm ordering. Review the current list before retrying."); return; }
        expected.set(change.id,change.position);
      }
      if (move.kind === "channel") props.toggle(move.destination ? "category:" + move.destination : "uncategorized", true);
    } finally { if (alive) setSubmitting(false); }
  }
  function requestMove(move: Move) {
    if (busy()) return;
    const channel = move.kind === "channel" ? targetChannel(move.id) : undefined;
    if (move.kind === "channel" && (!channel || !canMoveChannel(view(), channel, move.destination))) return;
    if (channel && (channel.category_id ?? null) !== move.destination) setConfirmation({move,signature:moveSignature(move)});
    else void performMove(move);
  }
  function moveAdjacent(kind: Drag["kind"], id: string, delta: number) {
    const channel = kind === "channel" ? targetChannel(id) : undefined;
    const destination = channel?.category_id ?? null;
    const items = kind === "category" ? view().categories : channelSiblings(view(), destination);
    const index = items.findIndex(item => item.id === id);
    if (index < 0 || index + delta < 0 || index + delta >= items.length) return;
    requestMove({kind, id, destination, index:index + delta});
  }
  function moveItems(kind: Drag["kind"], id: string): MenuAction[] {
    const item = kind === "channel" ? targetChannel(id) : categoryById(view(), id);
    const siblings = kind === "category" ? view().categories : channelSiblings(view(), (item as Conversation | undefined)?.category_id ?? null);
    const index = siblings.findIndex(row => row.id === id);
    return [
      {label:"Move up", disabled:busy() || index <= 0, run:() => moveAdjacent(kind,id,-1)},
      {label:"Move down", disabled:busy() || index < 0 || index >= siblings.length-1, run:() => moveAdjacent(kind,id,1)},
    ];
  }
  function menuItems(target: Target): MenuAction[] {
    if (target.kind === "community") return [{label:"Community settings",run:props.openCommunity}];
    if (target.kind === "direct-list") return [{label:"New DM / Group DM",disabled:busy(),run:()=>props.edit("dm")}];
    if (target.kind === "uncategorized") return canCreate(null) ? [{label:"New channel",disabled:busy(),run:()=>startCreate("channel",null)}] : [];
    if (target.kind === "category") {
      const category = categoryById(view(),target.id);
      if (!category?.can_manage) return [{label:expanded("category:"+target.id)?"Collapse category":"Expand category",run:()=>props.toggle("category:"+target.id)}];
      return [
        {label:"New channel",disabled:busy() || !canCreate(target.id),run:()=>startCreate("channel",target.id)},
        {label:"Edit",disabled:busy(),run:()=>props.edit("category",target.id)},
        {label:"Roles",disabled:busy(),run:()=>props.edit("scope",target.id,"category")},
        ...moveItems("category",target.id),
      ];
    }
    if (target.kind === "direct") {
      const direct = targetDirect(target.id);
      const participant=direct?.kind==="dm"?direct.participants.find(person=>person.account_id!==view().account_id):undefined;
      return [{label:"Open conversation",run:()=>props.select(target.id)}, ...(participant && props.profile ? [{label:"View profile",run:()=>props.profile?.(participant.account_id)}] : []), ...(direct?.kind === "group_dm" ? [
        {label:"Rename",disabled:busy(),run:()=>props.edit("rename",target.id)},
        {label:"Add member",disabled:busy() || direct.participants.length >= (view().group_dm_max_participants ?? 16),run:()=>props.edit("add",target.id)},
        {label:"Leave group",disabled:busy(),run:()=>setLeaving(target.id)},
      ] : [])];
    }
    const channel = targetChannel(target.id);
    if (!channel?.can_manage) return [{label:"Open channel",run:()=>props.select(target.id)}];
    const destination = menu()?.destinations;
    if (destination) return [
      {label:"Uncategorized",disabled:busy() || !canMoveChannel(view(),channel,null) || (channel.category_id ?? null) === null,run:()=>requestMove({kind:"channel",id:channel.id,destination:null,index:0})},
      ...view().categories.filter(category => category.id !== channel.category_id && canMoveChannel(view(),channel,category.id)).map(category => ({key:category.id,label:category.name,disabled:busy(),run:()=>requestMove({kind:"channel",id:channel.id,destination:category.id,index:0})})),
    ];
    const location = menu()?.location;
    return [
      {label:"Open channel",run:()=>props.select(target.id)},
      {label:"Edit",disabled:busy(),run:()=>props.edit("channel",target.id)},
      {label:"Roles",disabled:busy(),run:()=>props.edit("scope",target.id,"channel")},
      ...moveItems("channel",target.id),
      {label:"Move to category…",disabled:busy() || !location || ![null,...view().categories.map(category=>category.id)].some(id=>id!==(channel.category_id??null)&&canMoveChannel(view(),channel,id)),run:()=>{if(location)setMenu({target,location,destinations:true});}},
    ];
  }
  function menuOpener(target: Target, label: string) {
    return <button type="button" class="icon-button menu-opener" aria-label={label} title={label} onClick={event=>showMenu(event,target,event.currentTarget)}><Icon name="more"/></button>;
  }
  function startDrag(event: DragEvent, kind: Drag["kind"], id: string) {
    if (busy()) { event.preventDefault(); return; }
    setDrag({kind,id});
    if (event.dataTransfer) { event.dataTransfer.effectAllowed="move"; event.dataTransfer.setData("text/plain",id); }
  }
  function endDrag() { setDrag(undefined); setDrop(""); }
  function rowDrop(event: DragEvent, destination: string | null, id: string, kind: Drag["kind"], commit: boolean) {
    const source = drag();
    if (!source || source.id === id || source.kind !== kind || busy()) return;
    if (kind === "channel") {
      const moving = targetChannel(source.id);
      if (!moving || !canMoveChannel(view(), moving, destination)) return;
    }
    event.preventDefault(); event.stopPropagation();
    const rect = (event.currentTarget as HTMLElement).getBoundingClientRect();
    const after = event.clientY > rect.top + rect.height / 2;
    setDrop(id + (after ? ":after" : ":before"));
    if (!commit) return;
    const siblings = (kind === "category" ? view().categories : channelSiblings(view(),destination)).filter(item=>item.id!==source.id);
    const index = siblings.findIndex(item=>item.id===id);
    endDrag();
    if (index >= 0) requestMove({kind,id:source.id,destination,index:index+(after?1:0)});
  }
  function sectionDrop(event: DragEvent, destination: string | null, commit: boolean) {
    const source = drag();
    const moving = source?.kind === "channel" ? targetChannel(source.id) : undefined;
    if (!source || !moving || busy() || !canMoveChannel(view(),moving,destination)) return;
    event.preventDefault(); event.stopPropagation();
    setDrop((destination ?? "uncategorized")+":into");
    if (commit) { endDrag(); requestMove({kind:"channel",id:source.id,destination,index:0}); }
  }
  function SectionButton(section: { id: string; label: string; target: Target; draggable?: boolean; dragId?: string }) {
    return <button class="section-toggle" type="button" aria-expanded={expanded(section.id) ? "true" : "false"} data-nav-id={section.dragId} draggable={section.draggable ? "true" : "false"}
      onDragStart={event=>{if(section.dragId)startDrag(event,"category",section.dragId);}} onDragEnd={endDrag}
      onContextMenu={event=>showMenu(event,section.target,event.currentTarget)} onKeyDown={event=>menuKey(event,section.target,event.currentTarget)}
      onClick={() => props.toggle(section.id)}>
      <span class={expanded(section.id) ? "section-chevron expanded" : "section-chevron"}><Icon name="chevron" /></span> {section.label}
    </button>;
  }
  function row(conversation: () => Conversation) {
    const isChannel = () => conversation().kind === "channel";
    const target = (): Target => ({kind:isChannel()?"channel":"direct",id:conversation().id});
    let trigger!: HTMLButtonElement;
    return <div class={"nav-row"+(drop()===conversation().id+":before"?" drop-before":drop()===conversation().id+":after"?" drop-after":"")}
      onContextMenu={event=>showMenu(event,target(),trigger)}
      onDragOver={event=>{if(isChannel())rowDrop(event,conversation().category_id??null,conversation().id,"channel",false);}}
      onDrop={event=>{if(isChannel())rowDrop(event,conversation().category_id??null,conversation().id,"channel",true);}}>
      <button ref={trigger} class={conversation().has_unread ? "nav-item unread" : "nav-item"}
        type="button" data-nav-id={conversation().id} title={isChannel() ? "# " + conversation().name : conversation().label} aria-current={active()?.id === conversation().id ? "page" : undefined}
        draggable={isChannel() && conversation().can_manage && !busy() ? "true" : "false"} onDragStart={event=>startDrag(event,"channel",conversation().id)} onDragEnd={endDrag}
        onKeyDown={event=>menuKey(event,target(),event.currentTarget)} onClick={() => props.select(conversation().id)}>
        <Show when={isChannel()} fallback={<Show when={conversation().kind === "group_dm"} fallback={<Avatar name={conversation().participants.find(person => person.account_id !== view().account_id)?.account_id || conversation().label} />}><Icon name="group" /></Show>}><Icon name="hash" /></Show><span class="nav-label"><Show when={isChannel()}><span class="visually-hidden"># </span></Show>{isChannel() ? conversation().name : conversation().label}</span>
        <UnreadCount count={conversation().unread_count} hasUnread={conversation().has_unread} />
        <UnreadThreads unread={conversation().has_unread_threads} />
        <Show when={conversation().archived}><span class="badge">Archived</span></Show>
      </button>
      <Show when={!isChannel() || conversation().can_manage}>{menuOpener(target(), "Conversation menu")}</Show>
    </div>;
  }
  return <aside class="sidebar" aria-label="Conversations">
    <div class="sidebar-brand"><Brand />{props.header}{props.skip}</div>
    <div class="sidebar-navigation">
    <Show when={view().community} fallback={<h2>Communities</h2>}>
      <button class="community-topic" type="button" onClick={props.openCommunity} onContextMenu={event=>showMenu(event,{kind:"community"},event.currentTarget)} onKeyDown={event=>menuKey(event,{kind:"community"},event.currentTarget)}>
        <span><strong>{view().community?.name}</strong><small>{props.instance.replace(/^https?:\/\//, "")}</small></span><Icon name="chevron" />
      </button>
      <Show when={view().can_manage_channels}>
        <div class="channel-tools"><span>Channels</span>
          <button class="icon-button" aria-label="New category" title="New category" disabled={busy()} onClick={()=>startCreate("category",null)}><Icon name="folder"/></button>
        </div>
        <InlineCreate kind="category" category={null}/>
      </Show>
      <nav aria-label="Channels">
        <For each={view().categories} keyed={category => category.id}>{category => <div class="category">
          <div class={"category-heading"+(drop()===category().id+":before"?" drop-before":drop()===category().id+":after"?" drop-after":drop()===category().id+":into"?" drop-into":"")}
            onDragOver={event=>drag()?.kind==="category"?rowDrop(event,null,category().id,"category",false):sectionDrop(event,category().id,false)}
            onDrop={event=>drag()?.kind==="category"?rowDrop(event,null,category().id,"category",true):sectionDrop(event,category().id,true)}>
            <SectionButton id={`category:${category().id}`} target={{kind:"category",id:category().id}} label={category().name} draggable={category().can_manage && !busy()} dragId={category().id}/>
            <Show when={canCreate(category().id)}><button class="icon-button" aria-label={"New channel in "+category().name} title="New channel" disabled={busy()} onClick={()=>startCreate("channel",category().id)}><Icon name="plus"/></button></Show>
            <Show when={category().can_manage}>{menuOpener({kind:"category",id:category().id},"Category menu")}</Show>
          </div>
          <Show when={expanded(`category:${category().id}`)}>
            <InlineCreate kind="channel" category={category().id}/>
            <For each={category().channels} keyed={channel => channel.id}>{row}</For>
          </Show>
        </div>}</For>
        <Show when={view().uncategorized_channels.length || canCreate(null)}>
          <div class="category">
            <div class={"category-heading"+(drop()==="uncategorized:into"?" drop-into":"")} onDragOver={event=>sectionDrop(event,null,false)} onDrop={event=>sectionDrop(event,null,true)}>
              <SectionButton id="uncategorized" target={{kind:"uncategorized"}} label="Uncategorized" />
              <Show when={canCreate(null)}><button class="icon-button" aria-label="New channel" title="New uncategorized channel" disabled={busy()} onClick={()=>startCreate("channel",null)}><Icon name="plus"/></button></Show>
            </div>
            <Show when={expanded("uncategorized")}>
              <InlineCreate kind="channel" category={null}/>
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
      <div class="category-heading"><SectionButton id="direct" target={{kind:"direct-list"}} label="Direct Messages" /><button class="icon-button" aria-label="New DM / Group DM" title="New DM / Group DM" disabled={busy()} onClick={() => props.edit("dm")}><Icon name="plus" /></button></div>
      <Show when={expanded("direct")}>
        <For each={[...view().dms, ...view().group_dms]} keyed={dm => dm.id}>{row}</For>
        <Show when={!view().dms.length && !view().group_dms.length}><p class="muted">No direct messages.</p></Show>
      </Show>
    </nav>
    <Show when={notice()}><p class="muted" role="alert">{notice()}</p></Show>
    </div><div class="sidebar-wave" aria-hidden="true" />
    <Show when={menu()} keyed>{value => <ContextMenu location={value.location} label="Conversation options" items={menuItems(value.target)} close={closeMenu}/>}</Show>
    <Show when={confirmation()} keyed>{pending=><dialog class="modal" aria-label="Move channel?" ref={element=>queueMicrotask(()=>{if(element.isConnected)element.showModal();})} onCancel={event=>{event.preventDefault();setConfirmation(undefined);}}>
      <h2>Move channel?</h2><p>Move {targetChannel(pending.move.id)?.name} to {pending.move.destination ? categoryById(view(),pending.move.destination)?.name : "Uncategorized"}? Inherited permissions may change who can see or send messages in this channel and its threads.</p>
      <div class="toolbar"><button type="button" autofocus onClick={()=>setConfirmation(undefined)}>Cancel</button><button type="button" class="primary-action" disabled={busy()} onClick={()=>{setConfirmation(undefined);if(moveSignature(pending.move)!==pending.signature){setNotice("Channel access or order changed. Review and confirm the move again.");return;}void performMove(pending.move);}}>Move channel</button></div>
    </dialog>}</Show>
    <Show when={leaving()} keyed>{id=><dialog class="modal" aria-label="Leave this group DM?" ref={element=>queueMicrotask(()=>{if(element.isConnected)element.showModal();})} onCancel={event=>{event.preventDefault();setLeaving(undefined);}}>
      <h2>Leave this group DM?</h2><p>You will lose access to its messages and threads until another participant adds you again.</p>
      <div class="toolbar"><button type="button" autofocus onClick={()=>setLeaving(undefined)}>Cancel</button><button type="button" disabled={busy() || !targetDirect(id)} onClick={()=>{setLeaving(undefined);void props.command({type:"leave_group_dm",conversation_id:id});}}>Leave</button></div>
    </dialog>}</Show>
  </aside>;
}
