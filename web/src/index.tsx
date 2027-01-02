import { render } from "@solidjs/web";
import { createSignal, createEffect, onCleanup, Show } from "solid-js";
import { createWasmBridge } from "./bridge/wasm";
import { createTauriBridge } from "./bridge/tauri";

import type { CoreBridge, ViewState } from "./bridge/types";
import "./style.css";
import "./workspace/graphite.css";
import "./workspace/refinement.css";
import { FeedbackBanner } from "./components/FeedbackBanner";

import type { ChatActions } from "./workspace/types";
import { type SettingsPage, personalPage } from "./settings/SettingsRail";
import { AccountStrip } from "./workspace/AccountStrip";
import { createConversationMemory } from "./workspace/ConversationMemory";
import { Workspace } from "./workspace/Workspace";

const isTauri = "__TAURI_INTERNALS__" in window;
const createBridge = isTauri ? createTauriBridge : createWasmBridge;

import type { ChatProps } from "./onboarding/types";
import { NativeApp } from "./onboarding/NativeApp";
import { BrowserApp } from "./onboarding/BrowserApp";
import { InviteEntry } from "./onboarding/InviteEntry";
import { installModalFocus } from "./components/modalFocus";

function Chat(props: ChatProps & { createBridge: () => CoreBridge }) {
  const bridge = props.createBridge();
  const [view, setView] = createSignal<ViewState>();
  const [loadFailed, setLoadFailed] = createSignal(false);
  const unsubscribe = bridge.subscribe(setView);
  let active = true;
  let loading = false;
  function connect(ticket: string) {
    if (loading || !active) return;
    loading = true;
    setLoadFailed(false);
    void bridge.connect(ticket, props.sessionLost).catch(() => {
      if (active) setLoadFailed(true);
    }).finally(() => { loading = false; });
  }
  connect(props.initialTicket);
  onCleanup(() => {
    active = false;
    unsubscribe();
    bridge.disconnect();
  });
  return <Show when={!loadFailed() && view()} fallback={<section>
    <p role="status">{loadFailed() ? "Could not load the chat client." : "Connecting…"}</p>
    <Show when={loadFailed()}><button type="button" onClick={() => connect("")}>Retry connection</button></Show>
    <button type="button" onClick={props.signOut}>Sign out</button>
    <Show when={props.changeInstance}><button type="button" onClick={props.changeInstance}>Change instance</button></Show>
  </section>}>
    {view => <ChatView {...props} bridge={bridge} view={view} />}
  </Show>;
}

function ChatView(props: ChatProps & { bridge: CoreBridge; view: () => ViewState }) {
  const view = props.view;
  const bridge = props.bridge;
  const memory = createConversationMemory();
  createEffect(view, state => memory.reconcile(state));
  onCleanup(memory.clear);
  const [linkFeedback, setLinkFeedback] = createSignal("");
  const [localFeedback, setLocalFeedback] = createSignal("");
  const feedback = () => localFeedback() || view().feedback || linkFeedback();
  const [reconnecting, setReconnecting] = createSignal(false);
  const [settingsPage, setSettingsPage] = createSignal<SettingsPage>();
  const sessionKey = () => JSON.stringify([view().account_id, view().generation]);
  const [lastSelectedAccount, setLastSelectedAccount] = createSignal<string>();
  createEffect(() => ({ synchronized: view().synchronized, account: view().account_id, selected: !!view().active_conversation }), state => {
    if (state.synchronized) {
      if (state.selected) setLastSelectedAccount(state.account);
      else if (lastSelectedAccount() !== state.account) setLastSelectedAccount(undefined);
    }
  });
  let settingsSession = sessionKey();
  createEffect(sessionKey, key => {
    if (key !== settingsSession) { settingsSession = key; setSettingsPage(undefined); setLocalFeedback(""); setLinkFeedback(""); }
  });
  createEffect(() => view().synchronized, synchronized => { if (!synchronized && !personalPage(settingsPage())) setSettingsPage(undefined); });
  async function reconnect() {
    setReconnecting(true);
    try { await bridge.reconnect(); }
    catch { setLocalFeedback("Could not reconnect. Try again."); }
    finally { setReconnecting(false); }
  }
  const actions: ChatActions = {
    command: async payload => {
      const session = sessionKey();
      const submitted = await bridge.command(payload);
      if (view().synchronized && session === sessionKey()) setLocalFeedback(submitted ? "" : "Action could not be submitted. Check your input and permissions.");
      return submitted;
    },
    select: bridge.selectConversation,
    openThread: bridge.openThread,
    closeThread: bridge.closeThread,
    setSeenSeq: bridge.setSeenSeq,
    loadOlder: bridge.loadOlder,
    send: async (id, body) => {
      const session = sessionKey();
      const submitted = await bridge.sendMessage(id, body);
      if (view().synchronized && session === sessionKey()) setLocalFeedback(submitted ? "" : "Message could not be submitted. Check your input and permissions.");
      return submitted;
    },
    sendAgain: id => bridge.sendAgain(id, () => true),
  };

  return <div class="chat-app">
    <AccountStrip settingsPage={settingsPage} selectSettings={setSettingsPage} view={view} instance={props.instance} reconnecting={reconnecting} reconnect={reconnect} signOut={props.signOut} changeInstance={props.changeInstance} sessionLost={props.sessionLost} />
    <InviteEntry token={props.invite} dismiss={props.dismiss} authenticated={view().synchronized} sessionLost={props.sessionLost} accepted={status => setLinkFeedback(status === "pending" ? "Invitation accepted; join request submitted." : "Invitation accepted.")} />
    <FeedbackBanner text={feedback()} identity={view().command_outcome?.request_id} temporary={feedback() === "Action completed" || feedback().startsWith("Invitation accepted")} />
    <Show when={view().synchronized}>
      {props.invitationPrompt}
      <Show when={sessionKey()} keyed>
        {_session => <Workspace settingsPage={settingsPage} selectSettings={setSettingsPage} view={view} memory={memory} actions={actions} action={bridge.action} sessionLost={props.sessionLost} instance={props.instance} nativeInvitation={props.nativeInvitation} previouslySelected={() => !!view().account_id && view().account_id === lastSelectedAccount()} />}
      </Show>
    </Show>
  </div>;
}

const root = document.getElementById("app");
if (root) {
  try {
    const renderChat = (props: ChatProps) => <Chat {...props} createBridge={createBridge} />;
    render(() => {
      onCleanup(installModalFocus());
      return isTauri ? <NativeApp chat={renderChat} /> : <BrowserApp chat={renderChat} />;
    }, root);
  } catch {
    root.textContent = "Could not load the chat client.";
  }
}
