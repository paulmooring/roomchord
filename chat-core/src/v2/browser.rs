use super::*;
use crate::rbac;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;

#[derive(Default)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub struct BrowserClient {
    reducer: SnapshotReducer,
    pending: PendingRequests,
    pending_reads: BTreeMap<Uuid, PendingRead>,
    seen_seq: BTreeMap<Uuid, i64>,
    flushed_reads: Vec<ClientMessage>,
    in_flight_reads: BTreeMap<Uuid, (Uuid, i64)>,
    retired_read_requests: BTreeSet<Uuid>,
    active_conversation: Option<Uuid>,
    active_thread: Option<Uuid>,
    navigation_revision: u64,
    pending_navigation: Option<(NavigationTarget, u64)>,
    group_dm_limit: Option<usize>,
    command_outcome: Option<Value>,
    search_results: Option<Value>,
    pins_results: Option<Value>,
    mention_notice: Option<Value>,
    mention_candidates: Option<Value>,
    link_previews: bool,
    giphy_enabled: bool,
    previews: BTreeMap<Uuid, (Uuid, i64, Option<LinkMetadata>)>,
    gif_results: Option<Value>,
    caches: BTreeMap<Uuid, ConversationCache>,
    access: BTreeMap<Uuid, ConversationAccess>,
    threads: BTreeMap<Uuid, Uuid>,
    usage: u64,
    ready: bool,
    synchronized: bool,
    generation: u32,
    management: BTreeMap<Uuid, Mutation>,
    feedback: String,
    reconnect: bool,
    session_lost: bool,
    error: String,
}

enum NavigationTarget {
    Conversation(Uuid),
    ThreadForMessage { parent: Uuid, message: Uuid },
}

struct PendingRead {
    request_id: Uuid,
    seq: i64,
    due: Option<u64>,
    retry_not_before: Option<u64>,
}

#[derive(Default)]
struct ConversationCache {
    messages: BTreeMap<i64, Message>,
    // A deletion event may arrive before the original history row.
    deletions: BTreeMap<i64, (Uuid, i64, String)>,
    cursor: i64,
    initialized: bool,
    history: Option<(Uuid, bool)>,
    exhausted: bool,
    history_error: Option<bool>,
    last_used: u64,
    focused: Option<(Uuid, i64)>,
}

impl ConversationCache {
    fn merge(&mut self, mut message: Message) {
        if let Some((id, version, deleted_at)) = self.deletions.get(&message.seq) {
            if *id != message.message_id {
                return;
            }
            if *version >= message.version {
                message.version = *version;
                message.deleted_at = Some(deleted_at.clone());
            }
        }
        if message.deleted_at.is_some() {
            message.body.clear();
            message.reactions.clear();
            message.pinned = false;
        }
        if let Some(current) = self.messages.get(&message.seq)
            && (current.message_id != message.message_id || current.version >= message.version)
        {
            return;
        }
        self.messages.insert(message.seq, message);
    }

    fn delete(&mut self, id: Uuid, seq: i64, version: i64, deleted_at: String) {
        if let Some(current) = self.messages.get(&seq) {
            if current.message_id != id || current.version >= version {
                return;
            }
            let mut message = current.clone();
            message.version = version;
            message.deleted_at = Some(deleted_at.clone());
            self.merge(message);
        }
        if self
            .deletions
            .get(&seq)
            .is_none_or(|(known, v, _)| *known == id && *v < version)
        {
            self.deletions.insert(seq, (id, version, deleted_at));
        }
    }
}

struct ConversationAccess {
    conversation: Conversation,
    permissions: rbac::Permissions,
    parent_archived: bool,
}

impl ConversationAccess {
    fn can_send(&self) -> bool {
        rbac::can_send(self.permissions) && !self.archived()
    }

    fn archived(&self) -> bool {
        self.conversation.archived_at.is_some() || self.parent_archived
    }

    fn can_moderate(&self) -> bool {
        self.permissions & rbac::MODERATE_MESSAGES != 0
    }
}

fn encode(frame: &ClientMessage) -> String {
    serde_json::to_string(frame).unwrap()
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
impl BrowserClient {
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(constructor))]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn open(&self, ticket: String) -> String {
        encode(&ClientMessage::Hello {
            versions: vec![VERSION],
            ticket,
            client: Peer {
                name: "squelch web".into(),
                version: env!("CARGO_PKG_VERSION").into(),
            },
        })
    }

    pub fn disconnected(&mut self) {
        self.reducer.disconnected();
        self.invalidate();
        self.retired_read_requests.clear();
    }

    pub fn send(&mut self, body: String, elapsed: f64, wall: f64) -> Option<String> {
        let target = self.active_conversation?;
        self.send_to(&target.to_string(), &body, elapsed, wall)
    }

    pub fn send_to(
        &mut self,
        conversation_id: &str,
        body: &str,
        elapsed: f64,
        wall: f64,
    ) -> Option<String> {
        let target = Uuid::parse_str(conversation_id).ok()?;
        if !self.can_send_to(target) {
            return None;
        }
        let id = self.pending.queue(target, body.into())?;
        self.pending
            .frame_for(id, clock(elapsed, wall))
            .map(|frame| encode(&frame))
    }

    /// The transport may queue a write while a replacement snapshot is arriving.
    /// Revalidate just before handing the queued bytes to the browser.
    pub fn can_hand_off(&self, frame: &str, elapsed: f64, wall: f64) -> bool {
        let now = clock(elapsed, wall);
        let Ok(message) = serde_json::from_str::<ClientMessage>(frame) else {
            return false;
        };
        let id = match message {
            ClientMessage::Hello { .. } => return true,
            ClientMessage::SendMessage {
                request_id,
                conversation_id,
                ..
            } => {
                return self.can_send_to(conversation_id)
                    && self
                        .pending
                        .frame_for(request_id, now)
                        .is_some_and(|current| encode(&current) == frame);
            }
            ClientMessage::History {
                request_id,
                conversation_id,
                ..
            } => {
                return self.synchronized
                    && self.caches.get(&conversation_id).is_some_and(|cache| {
                        cache.history.is_some_and(|(id, _)| id == request_id)
                    });
            }
            ClientMessage::MarkRead {
                request_id,
                conversation_id,
                read_seq,
            } => {
                return self.synchronized
                    && self.access.contains_key(&conversation_id)
                    && self.in_flight_reads.get(&request_id) == Some(&(conversation_id, read_seq));
            }
            ClientMessage::RequestStatus { .. } => return self.synchronized,
            ClientMessage::Ping { .. } | ClientMessage::Resnapshot { .. } => return true,
            ClientMessage::LocateMessage { request_id, .. }
            | ClientMessage::LinkPreview { request_id, .. }
            | ClientMessage::SearchGifs { request_id, .. }
            | ClientMessage::MentionCandidates { request_id, .. }
            | ClientMessage::SetReaction { request_id, .. }
            | ClientMessage::SetPin { request_id, .. }
            | ClientMessage::ListPins { request_id, .. }
            | ClientMessage::SearchMessages { request_id, .. }
            | ClientMessage::UpdateCommunity { request_id, .. }
            | ClientMessage::SetMemberRoles { request_id, .. }
            | ClientMessage::RemoveMember { request_id, .. }
            | ClientMessage::LeaveCommunity { request_id, .. }
            | ClientMessage::TransferOwnership { request_id, .. }
            | ClientMessage::CreateCategory { request_id, .. }
            | ClientMessage::UpdateCategory { request_id, .. }
            | ClientMessage::DeleteCategory { request_id, .. }
            | ClientMessage::CreateChannel { request_id, .. }
            | ClientMessage::UpdateChannel { request_id, .. }
            | ClientMessage::DeleteChannel { request_id, .. }
            | ClientMessage::SetRoleScope { request_id, .. }
            | ClientMessage::CreateDm { request_id, .. }
            | ClientMessage::CreateGroupDm { request_id, .. }
            | ClientMessage::UpdateGroupDm { request_id, .. }
            | ClientMessage::AddGroupDmMember { request_id, .. }
            | ClientMessage::LeaveGroupDm { request_id, .. }
            | ClientMessage::CreateThread { request_id, .. }
            | ClientMessage::ArchiveThread { request_id, .. }
            | ClientMessage::EditMessage { request_id, .. }
            | ClientMessage::DeleteMessage { request_id, .. } => request_id,
        };
        self.management.get(&id).is_some_and(|action| {
            self.mutation_valid(id, action)
                && action.first.is_none_or(|first| !first.expired(now))
                && action.frame == frame
        })
    }

    pub fn take_session_lost(&mut self) -> bool {
        std::mem::take(&mut self.session_lost)
    }

    pub fn handed_off(&mut self, frame: &str, elapsed: f64, wall: f64) {
        if let Ok(ClientMessage::SendMessage { request_id, .. }) = serde_json::from_str(frame) {
            self.pending.handed_off(request_id, clock(elapsed, wall));
        } else if let Ok(value) = serde_json::from_str::<Value>(frame)
            && let Ok(id) = serde_json::from_value::<Uuid>(value["request_id"].clone())
            && let Some(action) = self.management.get_mut(&id)
        {
            action.first.get_or_insert(clock(elapsed, wall));
            action.attempts = action.attempts.saturating_add(1);
        }
    }

    pub fn tick(&mut self, elapsed: f64, wall: f64) -> String {
        self.tick_with_change(elapsed, wall).0
    }

    #[cfg(target_arch = "wasm32")]
    pub fn tick_presentation(&mut self, elapsed: f64, wall: f64) -> JsValue {
        let (frames, changed) = self.tick_with_change(elapsed, wall);
        parse_json(&json!({"frames": frames, "changed": changed}).to_string())
    }

    /// Report the highest sequence actually viewed in a conversation.
    pub fn set_seen_seq(&mut self, conversation_id: &str, seq: i64, elapsed: f64) {
        let Ok(id) = Uuid::parse_str(conversation_id) else {
            return;
        };
        if !self.synchronized || !self.access.contains_key(&id) {
            return;
        }
        self.record_seen_seq(id, seq);
        self.mark_caught_up(id, Some((elapsed as u64).saturating_add(500)));
    }

    /// Explicit read requests also report a viewed sequence.
    pub fn mark_read(&mut self, conversation_id: &str, read_seq: i64, elapsed: f64) {
        let Ok(id) = Uuid::parse_str(conversation_id) else {
            return;
        };
        if !self.synchronized || !self.access.contains_key(&id) {
            return;
        }
        let last = self.reducer.state.last_seq(id).unwrap_or(0);
        let clamped = read_seq.clamp(0, last);
        self.record_seen_seq(id, clamped);
        if clamped > self.effective_read_seq(id) {
            self.schedule_read(id, clamped, Some((elapsed as u64).saturating_add(500)));
        }
    }

    pub fn flush_pending_reads(&mut self) -> String {
        serde_json::to_string(&self.take_flushed_reads()).unwrap()
    }

    pub fn send_again(&mut self, id: &str, elapsed: f64, wall: f64) -> Option<String> {
        if !self.ready {
            return None;
        }
        let previous = Uuid::parse_str(id).ok()?;
        if !self
            .pending
            .target(previous)
            .is_some_and(|id| self.can_send_to(id))
        {
            return None;
        }
        let id = self.pending.send_again(previous)?;
        self.pending
            .frame_for(id, clock(elapsed, wall))
            .map(|frame| encode(&frame))
    }

    pub fn receive(&mut self, frame: &str, elapsed: f64, wall: f64) -> String {
        let mut outbound = Vec::new();
        if self
            .apply(frame, clock(elapsed, wall), &mut outbound)
            .is_err()
        {
            self.reconnect = true;
            self.disconnected();
        }
        serde_json::to_string(&outbound).unwrap()
    }

    pub fn take_reconnect(&mut self) -> bool {
        std::mem::take(&mut self.reconnect)
    }

    pub fn action(&mut self, kind: &str, target: &str, enabled: bool) -> Option<String> {
        let id = Uuid::now_v7();
        let frame = self.action_frame(id, kind, target, enabled)?;
        if self
            .management
            .values()
            .any(|action| !action.unknown && action.kind != "link_preview")
        {
            return None;
        }
        let encoded = encode(&frame);
        self.management.insert(
            id,
            Mutation {
                command: false,
                navigation_revision: self.navigation_revision,
                thread_source: None,
                kind: kind.into(),
                target: target.into(),
                enabled,
                frame: encoded.clone(),
                first: None,
                attempts: 0,
                unknown: false,
                status_requested: false,
            },
        );
        self.feedback.clear();
        self.command_outcome = None;
        Some(encoded)
    }

    pub fn command(
        &mut self,
        payload_json: &str,
        _elapsed_ms: f64,
        _wall_ms: f64,
    ) -> Option<String> {
        let mut payload: Value = serde_json::from_str(payload_json).ok()?;
        let id = Uuid::now_v7();
        payload
            .as_object_mut()?
            .insert("request_id".into(), json!(id));
        let frame: ClientMessage = serde_json::from_value(payload).ok()?;
        let kind = Self::command_reply_kind(&frame)?;
        let preview = matches!(frame, ClientMessage::LinkPreview { .. });
        if !self.command_allowed(&frame)
            || if preview {
                self.management
                    .values()
                    .any(|action| !action.unknown && action.kind == "link_preview")
            } else {
                self.management
                    .values()
                    .any(|action| !action.unknown && action.kind != "link_preview")
            }
        {
            return None;
        }
        if matches!(frame, ClientMessage::SearchGifs { .. }) {
            self.gif_results = None;
        }
        if matches!(frame, ClientMessage::MentionCandidates { .. }) {
            self.mention_candidates = None;
        }
        if matches!(frame, ClientMessage::ListPins { .. }) {
            self.pins_results = None;
        }
        if matches!(frame, ClientMessage::SearchMessages { .. }) {
            self.search_results = None;
        }
        let thread_source = match &frame {
            ClientMessage::CreateThread {
                parent_conversation_id,
                parent_message_id,
                ..
            } => Some((*parent_conversation_id, *parent_message_id)),
            _ => None,
        };
        let encoded = encode(&frame);
        self.management.insert(
            id,
            Mutation {
                kind: kind.into(),
                target: String::new(),
                enabled: false,
                frame: encoded.clone(),
                first: None,
                attempts: 0,
                unknown: false,
                status_requested: false,
                command: true,
                navigation_revision: self.navigation_revision,
                thread_source,
            },
        );
        self.feedback.clear();
        self.command_outcome = None;
        Some(encoded)
    }

    pub fn select_conversation(&mut self, id: &str) -> Option<String> {
        let id = Uuid::parse_str(id).ok()?;
        if !self.synchronized || self.access.get(&id)?.conversation.kind == "thread" {
            return None;
        }
        self.navigation_revision = self.navigation_revision.wrapping_add(1);
        self.pending_navigation = None;
        if self.active_conversation != Some(id) {
            self.flush_outgoing(
                [self.active_conversation, self.active_thread]
                    .into_iter()
                    .flatten(),
                None,
            );
            self.active_thread = None;
            self.active_conversation = Some(id);
            self.generation = self.generation.wrapping_add(1);
        }
        self.ready = true;
        if self
            .caches
            .get(&id)
            .is_some_and(|cache| cache.focused.is_some())
        {
            self.caches.remove(&id);
        }
        self.touch(id);
        self.mark_caught_up(id, None);
        self.history_request(id, false).map(|frame| encode(&frame))
    }

    pub fn open_thread(&mut self, id: &str) -> Option<String> {
        let id = Uuid::parse_str(id).ok()?;
        let thread = &self.access.get(&id)?.conversation;
        if !self.synchronized
            || thread.kind != "thread"
            || thread.parent_id != self.active_conversation
        {
            return None;
        }
        self.navigation_revision = self.navigation_revision.wrapping_add(1);
        self.pending_navigation = None;
        self.flush_outgoing(self.active_thread.into_iter(), None);
        self.active_thread = Some(id);
        if self
            .caches
            .get(&id)
            .is_some_and(|cache| cache.focused.is_some())
        {
            self.caches.remove(&id);
        }
        self.touch(id);
        self.mark_caught_up(id, None);
        self.history_request(id, false).map(|frame| encode(&frame))
    }

    pub fn close_thread(&mut self) {
        self.navigation_revision = self.navigation_revision.wrapping_add(1);
        self.pending_navigation = None;
        self.flush_outgoing(self.active_thread.into_iter(), None);
        self.active_thread = None;
    }

    pub fn load_older(&mut self, conversation_id: &str) -> Option<String> {
        let id = Uuid::parse_str(conversation_id).ok()?;
        let older = self
            .caches
            .get_mut(&id)?
            .history_error
            .take()
            .unwrap_or(true);
        self.history_request(id, older).map(|frame| encode(&frame))
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn view(&self) -> String {
        self.view_json().to_string()
    }

    #[cfg(target_arch = "wasm32")]
    pub fn view(&self) -> JsValue {
        parse_json(&self.view_json().to_string())
    }

    #[cfg(target_arch = "wasm32")]
    pub fn presentation_view(&self) -> JsValue {
        parse_json(&self.view_projection().to_string())
    }
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = JSON, js_name = parse)]
    fn parse_json(value: &str) -> JsValue;
}

fn clock(elapsed: f64, wall: f64) -> RetryClock {
    RetryClock {
        elapsed_ms: elapsed as u64,
        wall_ms: wall as u64,
    }
}

impl BrowserClient {
    /// Native timer work only changes a presentation when a pending delivery expires
    /// or a due action produces an outbound frame (including optimistic reads).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn tick_native(&mut self, elapsed: f64, wall: f64) -> (String, bool) {
        self.tick_with_change(elapsed, wall)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn is_synchronized(&self) -> bool {
        self.synchronized
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn presentation_view(&self) -> Value {
        self.view_projection()
    }

    fn tick_with_change(&mut self, elapsed: f64, wall: f64) -> (String, bool) {
        let expired = self.pending.tick(clock(elapsed, wall));
        let mut frames: Vec<_> = if self.synchronized {
            expired
                .chunks(100)
                .map(|ids| ClientMessage::RequestStatus {
                    request_id: Uuid::now_v7(),
                    request_ids: ids.to_vec(),
                })
                .collect()
        } else {
            vec![]
        };
        if self.synchronized {
            for (&id, action) in &mut self.management {
                if !action.status_requested
                    && action
                        .first
                        .is_some_and(|first| first.expired(clock(elapsed, wall)))
                {
                    action.unknown = true;
                    action.target.clear();
                    action.frame.clear();
                    action.status_requested = true;
                    self.feedback = "Action outcome unknown".into();
                    frames.push(ClientMessage::RequestStatus {
                        request_id: Uuid::now_v7(),
                        request_ids: vec![id],
                    });
                }
            }
        }
        frames.extend(self.take_flushed_reads());
        let now = clock(elapsed, wall).elapsed_ms;
        let due: Vec<_> = self
            .pending_reads
            .iter_mut()
            .filter_map(|(id, pending)| {
                let deadline = *pending.due.get_or_insert(now.saturating_add(500));
                (deadline <= now && pending.retry_not_before.is_none_or(|retry| retry <= now))
                    .then_some(*id)
            })
            .collect();
        self.flush_outgoing(due.into_iter(), Some(now));
        frames.extend(self.take_flushed_reads());
        let changed = !expired.is_empty() || !frames.is_empty();
        (serde_json::to_string(&frames).unwrap(), changed)
    }

    fn effective_read_seq(&self, conversation: Uuid) -> i64 {
        // Only outstanding requests can support an optimistic advance.
        self.in_flight_reads
            .values()
            .filter(|(id, _)| *id == conversation)
            .map(|(_, seq)| *seq)
            .chain(
                self.pending_reads
                    .get(&conversation)
                    .map(|pending| pending.seq),
            )
            .fold(self.reducer.state.read_seq(conversation), i64::max)
    }

    fn unread_count(&self, conversation: Uuid) -> i64 {
        (self.reducer.state.last_seq(conversation).unwrap_or(0)
            - self.effective_read_seq(conversation))
        .max(0)
    }

    fn has_unread(&self, conversation: Uuid) -> bool {
        self.unread_count(conversation) > 0
    }

    fn has_unread_threads(&self, parent: Uuid) -> bool {
        self.access.values().any(|a| {
            a.conversation.kind == "thread"
                && a.conversation.parent_id == Some(parent)
                && self.has_unread(a.conversation.id)
        })
    }

    fn schedule_read(&mut self, id: Uuid, seq: i64, due: Option<u64>) {
        let retry_not_before = self.pending_reads.get(&id).and_then(|p| p.retry_not_before);
        self.pending_reads.insert(
            id,
            PendingRead {
                request_id: Uuid::now_v7(),
                seq,
                due,
                retry_not_before,
            },
        );
    }

    fn record_seen_seq(&mut self, id: Uuid, seq: i64) {
        let last = self.reducer.state.last_seq(id).unwrap_or(0);
        let seen = self.seen_seq.entry(id).or_default();
        *seen = (*seen).max(seq.clamp(0, last));
    }

    fn has_seen_latest(&self, id: Uuid) -> bool {
        self.reducer
            .state
            .last_seq(id)
            .is_some_and(|last| self.seen_seq.get(&id).is_some_and(|seen| *seen >= last))
    }

    fn mark_caught_up(&mut self, id: Uuid, due: Option<u64>) {
        if Some(id) != self.active_conversation && Some(id) != self.active_thread {
            return;
        }
        let last = self.reducer.state.last_seq(id).unwrap_or(0);
        if self
            .caches
            .get(&id)
            .is_some_and(|c| c.initialized && c.focused.is_none() && c.cursor >= last)
            && self.has_seen_latest(id)
            && last > self.effective_read_seq(id)
        {
            self.schedule_read(id, last, due);
        }
    }

    fn take_flushed_reads(&mut self) -> Vec<ClientMessage> {
        std::mem::take(&mut self.flushed_reads)
    }

    fn flush_outgoing(&mut self, conversations: impl Iterator<Item = Uuid>, now: Option<u64>) {
        for id in conversations {
            if self.pending_reads.get(&id).is_some_and(|pending| {
                pending
                    .retry_not_before
                    .is_some_and(|retry| now.is_none_or(|time| time < retry))
            }) {
                continue;
            }
            if let Some(pending) = self.pending_reads.remove(&id) {
                let read_seq = pending
                    .seq
                    .min(self.seen_seq.get(&id).copied().unwrap_or(0));
                self.in_flight_reads
                    .insert(pending.request_id, (id, read_seq));
                self.flushed_reads.push(ClientMessage::MarkRead {
                    request_id: pending.request_id,
                    conversation_id: id,
                    read_seq,
                });
            }
        }
    }

    fn can_send_to(&self, id: Uuid) -> bool {
        self.synchronized
            && self
                .access
                .get(&id)
                .is_some_and(ConversationAccess::can_send)
    }

    fn touch(&mut self, id: Uuid) {
        self.usage += 1;
        let initialized = self.reducer.state.last_seq(id) == Some(0);
        // A known-empty conversation has no history to load. Live messages can
        // advance its cursor from zero even while the pane is inactive.
        self.caches
            .entry(id)
            .or_insert_with(|| ConversationCache {
                initialized,
                ..Default::default()
            })
            .last_used = self.usage;
        if self.caches.len() > 32 {
            let victim = self
                .caches
                .iter()
                .filter(|(id, _)| {
                    Some(**id) != self.active_conversation && Some(**id) != self.active_thread
                })
                .min_by_key(|(_, cache)| cache.last_used)
                .map(|(id, _)| *id)
                .unwrap();
            self.caches.remove(&victim);
        }
    }

    fn history_request(&mut self, id: Uuid, older: bool) -> Option<ClientMessage> {
        if !self.synchronized || !self.access.contains_key(&id) {
            return None;
        }
        let last = self.reducer.state.last_seq(id).unwrap_or(0);
        let cache = self.caches.get_mut(&id)?;
        if (!older && cache.focused.is_some())
            || cache.history.is_some()
            || cache.history_error.is_some()
            || (older && cache.exhausted)
        {
            return None;
        }
        let before_seq = if older {
            Some(*cache.messages.keys().next()?.max(&1))
        } else {
            if last <= cache.cursor {
                return None;
            }
            None
        };
        if before_seq == Some(1) {
            return None;
        }
        let request_id = Uuid::now_v7();
        cache.history = Some((request_id, older));
        Some(ClientMessage::History {
            request_id,
            conversation_id: id,
            before_seq,
            after_seq: (!older && cache.initialized).then_some(cache.cursor),
            limit: HISTORY_PAGE_MAX,
        })
    }

    fn roles_for(&self, membership: &Membership) -> Vec<rbac::Role> {
        self.entities::<Role>("role")
            .into_iter()
            .filter(|role| membership.role_ids.contains(&role.id))
            .filter_map(|role| {
                Some(rbac::Role {
                    id: role.id,
                    community: role.community_id,
                    kind: match role.system_kind.as_deref()? {
                        "owner" => rbac::SystemKind::Owner,
                        "mod" => rbac::SystemKind::Mod,
                        "user" => rbac::SystemKind::User,
                        _ => return None,
                    },
                    permissions: rbac::parse_permission_names(
                        &serde_json::from_value::<Vec<String>>(role.permissions).ok()?,
                    )?,
                    active: true,
                })
            })
            .collect()
    }

    fn community_policy(&self, membership: &Membership) -> rbac::Community {
        let owner_roles: BTreeSet<_> = self
            .entities::<Role>("role")
            .into_iter()
            .filter(|role| {
                role.community_id == membership.community_id
                    && role.system_kind.as_deref() == Some("owner")
            })
            .map(|role| role.id)
            .collect();
        let owner = self
            .entities::<Membership>("membership")
            .into_iter()
            .find(|m| {
                m.community_id == membership.community_id
                    && m.role_ids.iter().any(|id| owner_roles.contains(id))
            })
            .map_or(Uuid::nil(), |m| m.account_id);
        rbac::Community {
            id: membership.community_id,
            owner,
            active: self
                .entities::<Community>("community")
                .iter()
                .any(|c| c.id == membership.community_id),
        }
    }

    fn grants(&self) -> Vec<rbac::Grant> {
        self.entities::<RoleScope>("role_scope")
            .into_iter()
            .filter_map(|scope| {
                Some(rbac::Grant {
                    community: scope.community_id,
                    role: scope.role_id,
                    scope: match scope.scope_type.as_str() {
                        "category" => rbac::Scope::Category(scope.scope_id),
                        "channel" => rbac::Scope::Channel(scope.scope_id),
                        _ => return None,
                    },
                    permissions: rbac::parse_permission_names(&scope.permissions)?,
                    active: true,
                })
            })
            .collect()
    }

    fn community_permissions(&self, id: Uuid) -> rbac::Permissions {
        let Some(actor) = self
            .reducer
            .state
            .account
            .as_ref()
            .filter(|_| self.synchronized)
        else {
            return 0;
        };
        let Some(m) = self
            .entities::<Membership>("membership")
            .into_iter()
            .find(|m| m.account_id == actor.account_id && m.community_id == id)
        else {
            return 0;
        };
        self.community_policy(&m).permissions(
            rbac::Member {
                account: m.account_id,
                community: id,
                active: true,
            },
            &self.roles_for(&m),
        )
    }

    fn category_permissions(&self, id: Uuid) -> rbac::Permissions {
        let Some(category) = self
            .entities::<Category>("category")
            .into_iter()
            .find(|c| c.id == id)
        else {
            return 0;
        };
        let Some(account) = self
            .reducer
            .state
            .account
            .as_ref()
            .filter(|_| self.synchronized)
        else {
            return 0;
        };
        let Some(member) = self
            .entities::<Membership>("membership")
            .into_iter()
            .find(|m| {
                m.community_id == category.community_id && m.account_id == account.account_id
            })
        else {
            return 0;
        };
        self.community_policy(&member).category_permissions(
            rbac::Member {
                account: member.account_id,
                community: member.community_id,
                active: true,
            },
            &self.roles_for(&member),
            &rbac::Category {
                id,
                community: category.community_id,
                scoped: category.access_mode == "scoped",
                active: true,
            },
            &self.grants(),
        )
    }

    fn refresh_access(&mut self, now: RetryClock) {
        let Some(actor) = self.reducer.state.account.as_ref().map(|a| a.account_id) else {
            return;
        };
        let memberships = self.entities::<Membership>("membership");
        let categories = self.entities::<Category>("category");
        let participants = self.entities::<Participant>("participant");
        let grants = self.grants();
        // SnapshotState stores the sequence separately from conversation metadata.
        let conversations: Vec<Conversation> = self
            .reducer
            .state
            .entities()
            .filter(|(kind, _)| *kind == "conversation")
            .filter_map(|(_, value)| {
                let mut value = value.clone();
                let id = serde_json::from_value(value["id"].clone()).ok()?;
                value["last_seq"] = json!(self.reducer.state.last_seq(id).unwrap_or(0));
                serde_json::from_value(value).ok()
            })
            .collect();
        let mut access = BTreeMap::new();
        let mut threads = Vec::new();
        for conversation in conversations {
            let permissions = match conversation.kind.as_str() {
                "channel" => {
                    let Some(m) = memberships.iter().find(|m| {
                        m.account_id == actor && Some(m.community_id) == conversation.community_id
                    }) else {
                        continue;
                    };
                    let category_scoped = conversation.category_id.is_some_and(|id| {
                        categories
                            .iter()
                            .find(|c| c.id == id)
                            .is_none_or(|c| c.access_mode == "scoped")
                    });
                    self.community_policy(m).channel_permissions(
                        rbac::Member {
                            account: actor,
                            community: m.community_id,
                            active: true,
                        },
                        &self.roles_for(m),
                        &rbac::Channel {
                            id: conversation.id,
                            community: m.community_id,
                            category: conversation.category_id,
                            category_scoped,
                            scoped: conversation.access_mode == "scoped",
                            active: true,
                        },
                        &grants,
                    )
                }
                "dm" | "group_dm"
                    if participants
                        .iter()
                        .any(|p| p.conversation_id == conversation.id && p.account_id == actor) =>
                {
                    rbac::VIEW_CHANNEL | rbac::SEND_MESSAGES
                }
                "thread" => {
                    threads.push(conversation);
                    continue;
                }
                _ => continue,
            };
            if permissions & rbac::VIEW_CHANNEL != 0 {
                access.insert(
                    conversation.id,
                    ConversationAccess {
                        conversation,
                        permissions,
                        parent_archived: false,
                    },
                );
            }
        }
        self.threads.clear();
        for conversation in threads {
            if let Some(parent) = conversation.parent_id.and_then(|id| access.get(&id)) {
                if let Some(message) = conversation.parent_message_id {
                    self.threads.insert(message, conversation.id);
                }
                let permissions = parent.permissions;
                let parent_archived = parent.archived();
                access.insert(
                    conversation.id,
                    ConversationAccess {
                        conversation,
                        permissions,
                        parent_archived,
                    },
                );
            }
        }
        self.access = access;
        let targets: BTreeSet<_> = self.access.keys().copied().collect();
        self.pending_reads.retain(|id, _| targets.contains(id));
        self.seen_seq.retain(|id, _| targets.contains(id));
        self.in_flight_reads.retain(|request_id, (id, _)| {
            if targets.contains(id) {
                true
            } else {
                self.retired_read_requests.insert(*request_id);
                false
            }
        });
        self.flushed_reads.retain(|frame| {
            matches!(frame, ClientMessage::MarkRead { conversation_id, .. } if targets.contains(conversation_id))
        });
        self.caches.retain(|id, _| targets.contains(id));
        self.pending.retain_targets(&targets);
        let previous = self.active_conversation;
        if previous.is_none_or(|id| {
            self.access
                .get(&id)
                .is_none_or(|a| a.conversation.kind == "thread")
        }) {
            self.active_conversation = self
                .access
                .values()
                .filter(|a| a.conversation.kind != "thread")
                .min_by_key(|a| {
                    (
                        a.conversation.kind != "channel",
                        a.conversation.position,
                        a.conversation.id,
                    )
                })
                .map(|a| a.conversation.id);
        }
        if previous != self.active_conversation {
            self.active_thread = None;
            self.generation = self.generation.wrapping_add(1);
            if let Some(id) = self.active_conversation {
                self.mark_caught_up(id, Some(now.elapsed_ms.saturating_add(500)));
            }
        }
        if self.active_thread.is_some_and(|id| {
            self.access
                .get(&id)
                .is_none_or(|a| a.conversation.parent_id != self.active_conversation)
        }) {
            self.active_thread = None;
        }
        self.ready = self.active_conversation.is_some();
        for id in [self.active_conversation, self.active_thread]
            .into_iter()
            .flatten()
        {
            if !self.caches.contains_key(&id) {
                self.touch(id);
            }
        }
    }

    fn can_archive(&self, access: &ConversationAccess) -> bool {
        let c = &access.conversation;
        let Some(parent) = c.parent_id.and_then(|id| self.access.get(&id)) else {
            return false;
        };
        !(c.archived_at.is_some() && access.parent_archived)
            && (parent.conversation.kind != "channel"
                || access.can_moderate()
                || c.created_by_account_id.is_some_and(|id| {
                    self.reducer
                        .state
                        .account
                        .as_ref()
                        .is_some_and(|a| a.account_id == id)
                }))
    }

    fn message_view(
        &self,
        access: &ConversationAccess,
        message: &Message,
        users: &BTreeMap<Uuid, String>,
    ) -> Value {
        let author = self
            .reducer
            .state
            .account
            .as_ref()
            .is_some_and(|a| a.account_id == message.author_account_id);
        let deleted = message.deleted_at.is_some();
        let thread = self
            .threads
            .get(&message.message_id)
            .and_then(|id| self.access.get(id));
        let name = users
            .get(&message.author_account_id)
            .or(message.author_display_name.as_ref())
            .map_or("Unknown", String::as_str);
        json!({
            "id": message.message_id, "message_id": message.message_id, "seq": message.seq,
            "author_account_id": message.author_account_id, "author": name, "author_display_name": name,
            "body": message.body, "deleted_at":message.deleted_at, "created_at": message.created_at, "edited": message.edited_at.is_some(), "deleted": deleted,
            "preview_checked": self.previews.get(&message.message_id).is_some_and(|(_,version,_)|*version==message.version),
            "preview":self.previews.get(&message.message_id).filter(|(_,version,_)|*version==message.version && !deleted).and_then(|(_,_,preview)|preview.as_ref()),
            "version":message.version,
            "pinned": !deleted && message.pinned,
            "reactions": message.reactions.iter().map(|(emoji, accounts)|json!({"emoji":emoji,"count":accounts.len(),"mine":self.reducer.state.account.as_ref().is_some_and(|a|accounts.contains(&a.account_id))})).collect::<Vec<_>>(),
            "can_react": !deleted && access.can_send(),
            "can_pin": !deleted && access.can_send() && (access.conversation.community_id.is_none() || access.can_moderate()),
            "can_edit": author && !deleted && !access.archived(),
            "can_delete": !deleted && (author || access.can_moderate()),
            "can_start_thread": access.conversation.kind != "thread" && !deleted && access.can_send() && thread.is_none(),
            "thread": thread.map(|t| json!({"id":t.conversation.id,"name":t.conversation.name,
                "reply_count":self.reducer.state.last_seq(t.conversation.id).unwrap_or(0),"archived":t.conversation.archived_at.is_some(),
                "unread_count":self.unread_count(t.conversation.id),"has_unread":self.has_unread(t.conversation.id)}))
        })
    }

    fn conversation_view(
        &self,
        access: &ConversationAccess,
        users: &BTreeMap<Uuid, String>,
        participants: &[Participant],
    ) -> Value {
        let c = &access.conversation;
        let actor = self.reducer.state.account.as_ref().map(|a| a.account_id);
        let members: Vec<_> = participants.iter().filter(|p| p.conversation_id == c.id)
            .map(|p| json!({"account_id":p.account_id,"display_name":users.get(&p.account_id).map_or("Unknown", String::as_str)})).collect();
        let label = c
            .name
            .clone()
            .filter(|_| c.kind != "dm")
            .unwrap_or_else(|| {
                participants
                    .iter()
                    .filter(|p| p.conversation_id == c.id && Some(p.account_id) != actor)
                    .map(|p| users.get(&p.account_id).map_or("Unknown", String::as_str))
                    .collect::<Vec<_>>()
                    .join(", ")
            });
        let mut value = serde_json::to_value(c).unwrap();
        value.as_object_mut().unwrap().extend(json!({
            "label": label, "participants": members, "archived":c.archived_at.is_some(),
            "parent_archived": access.parent_archived, "can_send": access.can_send(),
            "can_moderate": access.can_moderate(), "can_manage": access.permissions & rbac::MANAGE_CHANNELS != 0,
            "can_archive": self.can_archive(access),
            "scope_permissions": rbac::names(access.permissions & rbac::CHANNEL_BITS),
            "read_seq": self.effective_read_seq(c.id),
            "unread_count": self.unread_count(c.id),
            "has_unread": self.has_unread(c.id),
            "has_unread_threads": self.has_unread_threads(c.id)
        }).as_object().unwrap().clone());
        value
    }

    fn pane_view(
        &self,
        id: Uuid,
        users: &BTreeMap<Uuid, String>,
        participants: &[Participant],
    ) -> Option<Value> {
        let access = self.access.get(&id)?;
        let mut value = self.conversation_view(access, users, participants);
        let messages: Vec<_> = self
            .caches
            .get(&id)
            .into_iter()
            .flat_map(|cache| {
                cache
                    .messages
                    .values()
                    .filter(|m| cache.initialized && m.seq <= cache.cursor)
            })
            .map(|message| self.message_view(access, message, users))
            .collect();
        value["messages"] = json!(messages);
        let cache = self.caches.get(&id);
        value["history_focus"] =
            json!(cache.and_then(|c| c.focused.map(|(id, seq)| json!({"id":id,"seq":seq}))));
        value["history_loading"] = json!(cache.is_some_and(|c| c.history.is_some()));
        value["history_exhausted"] = json!(
            cache.is_some_and(|c| c.exhausted || c.messages.keys().next() == Some(&1))
                || self.reducer.state.last_seq(id).unwrap_or(0) == 0
        );
        value["history_error"] = json!(cache.is_some_and(|c| c.history_error.is_some()));
        value["pending"] = json!(self.pending.delivery_view_for(id));
        value["parent_message_preview"] = access
            .conversation
            .parent_id
            .and_then(|parent| self.caches.get(&parent))
            .and_then(|cache| {
                cache
                    .messages
                    .values()
                    .find(|m| Some(m.message_id) == access.conversation.parent_message_id)
            })
            .map_or(
                Value::Null,
                |m| json!({"body":m.body,"deleted_at":m.deleted_at,"deleted":m.deleted_at.is_some()}),
            );
        Some(value)
    }

    fn view_json(&self) -> Value {
        let mut view = self.view_projection();
        // Retain the original core API for callers of view(). The shared UI uses
        // presentation_view(), which has a single copy of the active pane.
        let active = &view["active_conversation"];
        let legacy = json!({
            "channel": active["name"].as_str().unwrap_or(""),
            "messages": active["messages"].as_array().cloned().unwrap_or_default(),
            "deliveries": active["pending"].as_array().cloned().unwrap_or_default(),
            "conversation_id": active["id"],
        });
        view.as_object_mut()
            .unwrap()
            .extend(legacy.as_object().unwrap().clone());
        view
    }

    fn view_projection(&self) -> Value {
        let community = self.community_view();
        let manage = community
            .community
            .as_ref()
            .is_some_and(|c| self.community_permissions(c.id) & rbac::MANAGE_CHANNELS != 0);
        let users = if self.synchronized {
            self.entities::<User>("user")
        } else {
            vec![]
        };
        let mut names: BTreeMap<Uuid, String> = users
            .iter()
            .map(|u| (u.account_id, u.display_name.clone()))
            .collect();
        if let Some(account) = self
            .reducer
            .state
            .account
            .as_ref()
            .filter(|_| self.synchronized)
        {
            names
                .entry(account.account_id)
                .or_insert_with(|| account.display_name.clone());
        }
        let participants = self.entities::<Participant>("participant");
        let mut channels = Vec::new();
        let mut dms = Vec::new();
        let mut groups = Vec::new();
        for a in self.access.values() {
            let value = self.conversation_view(a, &names, &participants);
            match a.conversation.kind.as_str() {
                "channel" => channels.push(value),
                "dm" => dms.push(value),
                "group_dm" => groups.push(value),
                _ => {}
            }
        }
        channels.sort_by_key(|v| {
            (
                v["position"].as_i64(),
                v["id"].as_str().unwrap_or("").to_owned(),
            )
        });
        let mut categories = if self.synchronized {
            self.entities::<Category>("category")
        } else {
            vec![]
        };
        categories.sort_by_key(|c| (c.position, c.id));
        let categories: Vec<_> = categories
            .into_iter()
            .filter_map(|c| {
                let children: Vec<_> = channels
                    .iter()
                    .filter(|v| v["category_id"] == c.id.to_string())
                    .cloned()
                    .collect();
                let permissions = self.category_permissions(c.id);
                let can_manage = permissions & rbac::MANAGE_CHANNELS != 0;
                if children.is_empty() && !manage && !can_manage {
                    return None;
                }
                let mut value = json!(c);
                value["channels"] = json!(children);
                value["can_manage"] = json!(can_manage);
                value["scope_permissions"] = json!(rbac::names(permissions & rbac::CHANNEL_BITS));
                Some(value)
            })
            .collect();
        let uncategorized: Vec<_> = channels
            .into_iter()
            .filter(|v| v["category_id"].is_null())
            .collect();
        let active = self
            .active_conversation
            .and_then(|id| self.pane_view(id, &names, &participants))
            .unwrap_or(Value::Null);
        let thread = self
            .active_thread
            .and_then(|id| self.pane_view(id, &names, &participants));
        let mut view = json!(community);
        let Value::Object(projection) = json!({
            "ready":self.ready,"active_conversation":active,"active_thread":thread,
            "categories":categories,"uncategorized_channels":uncategorized,"dms":dms,"group_dms":groups,"users":users,
            "can_manage_channels":manage,"roles":if self.synchronized {self.entities::<Role>("role")} else {vec![]},
            "role_scopes":if self.synchronized { self.entities::<RoleScope>("role_scope") } else {vec![]},
            "synchronized":self.synchronized,"generation":self.generation,"error":self.error,
            "accessible_conversation_ids":self.access.keys().collect::<Vec<_>>(),
            "group_dm_max_participants":self.group_dm_limit.unwrap_or(DEFAULT_GROUP_DM_MAX_PARTICIPANTS),
            "username":if self.synchronized { self.reducer.state.account.as_ref().map(|a| &a.username) } else { None },
            "link_previews":self.link_previews,"giphy_enabled":self.giphy_enabled,"gif_results":if self.synchronized {self.gif_results.as_ref()} else {None},
            "mention_candidates":if self.synchronized {self.mention_candidates.as_ref()} else {None},
            "mention_notice":if self.synchronized {self.mention_notice.as_ref()} else {None},
            "pins_results":if self.synchronized {self.pins_results.as_ref()} else {None},
            "search_results":if self.synchronized {self.search_results.as_ref()} else {None},
            "command_outcome":if self.synchronized {self.command_outcome.as_ref()} else {None},
            "feedback":if self.synchronized { &self.feedback } else { "" },
            "action_busy":self.management.values().any(|action| !action.unknown && action.kind != "link_preview"),
            "preview_busy":self.management.values().any(|action| !action.unknown && action.kind == "link_preview")
        }) else {
            unreachable!("presentation projection is an object")
        };
        view.as_object_mut().unwrap().extend(projection);
        view
    }

    fn apply(
        &mut self,
        frame: &str,
        now: RetryClock,
        outbound: &mut Vec<ClientMessage>,
    ) -> Result<(), SnapshotError> {
        let Some(message) = decode_server(frame).map_err(|_| SnapshotError)? else {
            return Ok(());
        };
        let prior_view = self.community_view();
        let previous_account = self
            .reducer
            .state
            .account
            .as_ref()
            .map(|account| account.account_id);
        if let ServerMessage::Event {
            kind: EventKind::MessageUpdated | EventKind::MessageDeleted,
            data: Some(data),
            ..
        } = &message
        {
            if let Some(rows) = self
                .search_results
                .as_mut()
                .and_then(|page| page["matches"].as_array_mut())
            {
                rows.retain(|row| row["message_id"] != data["message_id"]);
            }
            if let Some(rows) = self
                .pins_results
                .as_mut()
                .and_then(|page| page["matches"].as_array_mut())
            {
                rows.retain(|row| row["message_id"] != data["message_id"]);
            }
            if matches!(
                &message,
                ServerMessage::Event {
                    kind: EventKind::MessageDeleted,
                    ..
                }
            ) && self
                .mention_notice
                .as_ref()
                .is_some_and(|notice| notice["message_id"] == data["message_id"])
            {
                self.mention_notice = None;
            }
            if let Some(id) = data["message_id"]
                .as_str()
                .and_then(|id| Uuid::parse_str(id).ok())
            {
                self.previews.remove(&id);
            }
        }
        self.pending.receive(&message);
        self.mutation_reply(&message);
        let completed = matches!(message, ServerMessage::SnapshotEnd { .. });
        match &message {
            ServerMessage::Welcome { limits, .. } => {
                self.group_dm_limit = Some(limits.group_dm_max_participants);
                self.link_previews = limits.link_previews;
                self.giphy_enabled = limits.giphy_enabled;
            }
            ServerMessage::SnapshotBegin { .. }
            | ServerMessage::SnapshotAborted { .. }
            | ServerMessage::Event {
                kind: EventKind::ResyncRequired,
                ..
            } => {
                self.invalidate();
            }
            ServerMessage::HistoryPage {
                request_id,
                messages,
                has_more,
                ..
            } if self.synchronized => {
                if let Some((&id, cache)) = self.caches.iter_mut().find(|(_, cache)| {
                    cache
                        .history
                        .is_some_and(|(request, _)| request == *request_id)
                }) {
                    let (_, older) = cache.history.take().unwrap();
                    let latest = !cache.initialized;
                    if older || latest {
                        cache.exhausted =
                            !*has_more || messages.first().is_some_and(|message| message.seq == 1);
                    }
                    if !older && latest {
                        cache.cursor = messages.first().map_or(0, |message| message.seq - 1);
                        cache.initialized = true;
                    }
                    for message in messages {
                        if message.conversation_id != id {
                            return Err(SnapshotError);
                        }
                        cache.merge(message.clone());
                    }
                    while cache.messages.contains_key(&(cache.cursor + 1)) {
                        cache.cursor += 1;
                    }
                    if !older {
                        self.reducer
                            .state
                            .observe_seq(id, cache.cursor + i64::from(*has_more && !latest));
                        if messages.is_empty()
                            && self
                                .reducer
                                .state
                                .last_seq(id)
                                .is_some_and(|last| last > cache.cursor)
                        {
                            return Err(SnapshotError);
                        }
                        self.mark_caught_up(id, Some(now.elapsed_ms.saturating_add(500)));
                    }
                }
            }
            ServerMessage::Event {
                kind: EventKind::MessageMentioned,
                data: Some(data),
                ..
            } if self.synchronized => {
                let conversation = data["conversation_id"]
                    .as_str()
                    .and_then(|id| Uuid::parse_str(id).ok());
                if conversation.is_some_and(|id| self.access.contains_key(&id)) {
                    self.mention_notice = Some(data.clone());
                }
            }
            ServerMessage::Event {
                kind: EventKind::MessageCreated | EventKind::MessageUpdated,
                data: Some(data),
                ..
            } if self.synchronized => {
                let message: Message =
                    serde_json::from_value(data.clone()).map_err(|_| SnapshotError)?;
                let id = message.conversation_id;
                if message.pinned
                    && message.deleted_at.is_none()
                    && self
                        .pins_results
                        .as_ref()
                        .is_some_and(|page| page["conversation_id"] == id.to_string())
                {
                    let author = self
                        .entities::<User>("user")
                        .into_iter()
                        .find(|u| u.account_id == message.author_account_id)
                        .map(|u| u.display_name)
                        .or_else(|| {
                            self.reducer
                                .state
                                .account
                                .as_ref()
                                .filter(|a| a.account_id == message.author_account_id)
                                .map(|a| a.display_name.clone())
                        })
                        .unwrap_or_else(|| "Unknown".into());
                    let parent = self.access.get(&id).and_then(|a| a.conversation.parent_id);
                    if let Some(rows) = self
                        .pins_results
                        .as_mut()
                        .and_then(|page| page["matches"].as_array_mut())
                    {
                        rows.push(json!({"message_id":message.message_id,"conversation_id":id,"parent_id":parent,"seq":message.seq,"author":author,"label":"Pinned message","created_at":message.created_at,"snippet":message.body.chars().take(500).collect::<String>()}));
                        rows.sort_by_key(|row| std::cmp::Reverse(row["seq"].as_i64().unwrap_or(0)));
                        rows.truncate(50);
                    }
                }
                // Include this event's watermark before testing whether history is caught up.
                self.reducer.state.observe_seq(id, message.seq);
                if let Some(cache) = self.caches.get_mut(&id) {
                    if cache.focused.is_none() || message.seq <= cache.cursor {
                        cache.merge(message);
                    }
                    if cache.initialized {
                        while cache.messages.contains_key(&(cache.cursor + 1)) {
                            cache.cursor += 1;
                        }
                    }
                    self.mark_caught_up(id, Some(now.elapsed_ms.saturating_add(500)));
                }
            }
            ServerMessage::Event {
                kind: EventKind::MessageDeleted,
                data: Some(data),
                ..
            } if self.synchronized => {
                let id: Uuid = serde_json::from_value(data["conversation_id"].clone())
                    .map_err(|_| SnapshotError)?;
                if let Some(cache) = self.caches.get_mut(&id) {
                    cache.delete(
                        serde_json::from_value(data["message_id"].clone())
                            .map_err(|_| SnapshotError)?,
                        data["seq"].as_i64().ok_or(SnapshotError)?,
                        data["version"].as_i64().ok_or(SnapshotError)?,
                        data["deleted_at"].as_str().ok_or(SnapshotError)?.into(),
                    );
                }
            }
            ServerMessage::ReadStateUpdated {
                request_id,
                conversation_id,
                read_seq,
                version,
            } => {
                self.retired_read_requests.remove(request_id);
                if self
                    .in_flight_reads
                    .get(request_id)
                    .is_some_and(|(id, _)| id == conversation_id)
                {
                    self.reducer.state.apply_read_state(ReadState {
                        conversation_id: *conversation_id,
                        read_seq: *read_seq,
                        version: *version,
                    });
                    self.in_flight_reads.remove(request_id);
                }
            }
            ServerMessage::Error { request_id, error }
                if !matches!(
                    error.code,
                    ErrorCode::SessionRevoked | ErrorCode::SessionExpired
                ) && request_id.is_some_and(|id| self.retired_read_requests.remove(&id)) =>
            {
                // The read was retired before its outcome arrived.
                return Ok(());
            }
            ServerMessage::Error { request_id, error }
                if request_id.is_some_and(|id| self.in_flight_reads.contains_key(&id)) =>
            {
                let id = request_id.unwrap();
                let (conversation_id, seq) = self.in_flight_reads.remove(&id).unwrap();
                if error.code == ErrorCode::RateLimited {
                    let retry = now
                        .elapsed_ms
                        .saturating_add(error.retry_after_ms.unwrap_or(500));
                    let pending =
                        self.pending_reads
                            .entry(conversation_id)
                            .or_insert(PendingRead {
                                request_id: id,
                                seq,
                                due: Some(now.elapsed_ms),
                                retry_not_before: None,
                            });
                    if pending.seq < seq {
                        pending.seq = seq;
                        pending.request_id = id;
                    }
                    pending.retry_not_before = Some(
                        pending
                            .retry_not_before
                            .map_or(retry, |previous| previous.max(retry)),
                    );
                }
            }
            ServerMessage::Error { request_id, error } => {
                let private_outcome = request_id.is_some_and(|id| {
                    self.command_outcome
                        .as_ref()
                        .is_some_and(|outcome| outcome["request_id"] == id.to_string())
                });
                if !private_outcome {
                    self.error = format!("{:?}", error.code);
                }
                if matches!(
                    error.code,
                    ErrorCode::SessionRevoked | ErrorCode::SessionExpired
                ) {
                    self.session_lost = true;
                    return Err(SnapshotError);
                }
                if let Some(cache) = self
                    .caches
                    .values_mut()
                    .find(|cache| cache.history.is_some_and(|(id, _)| Some(id) == *request_id))
                {
                    cache.history_error = cache.history.take().map(|(_, older)| older);
                    self.error.clear();
                } else if request_id.is_none() {
                    return Err(SnapshotError);
                }
            }
            _ => {}
        }
        self.reducer.receive(message)?;
        if completed {
            let current_account = self
                .reducer
                .state
                .account
                .as_ref()
                .map(|account| account.account_id);
            if previous_account.is_some() && previous_account != current_account {
                // Another tab may have replaced the browser cookie between
                // connections. Never replay the old account's private queue.
                self.session_lost = true;
                self.pending = PendingRequests::default();
                self.management.clear();
                self.pending_navigation = None;
                self.command_outcome = None;
                self.caches.clear();
                self.access.clear();
                self.active_conversation = None;
                self.active_thread = None;
                self.feedback.clear();
                return Err(SnapshotError);
            }
            self.synchronized = true;
        }
        if self.synchronized {
            let next_view = self.community_view();
            if prior_view.scope() != next_view.scope() {
                self.generation = self.generation.wrapping_add(1);
            }
            self.refresh_access(now);
            self.previews
                .retain(|_, (conversation, _, _)| self.access.contains_key(conversation));
            if self.mention_candidates.as_ref().is_some_and(|data| {
                data["conversation_id"]
                    .as_str()
                    .and_then(|id| Uuid::parse_str(id).ok())
                    .is_none_or(|id| !self.access.contains_key(&id))
            }) {
                self.mention_candidates = None;
            }
            if self.mention_notice.as_ref().is_some_and(|data| {
                data["conversation_id"]
                    .as_str()
                    .and_then(|id| Uuid::parse_str(id).ok())
                    .is_none_or(|id| !self.access.contains_key(&id))
            }) {
                self.mention_notice = None;
            }
            if self.pins_results.as_ref().is_some_and(|v| {
                v["conversation_id"]
                    .as_str()
                    .and_then(|id| Uuid::parse_str(id).ok())
                    .is_none_or(|id| !self.access.contains_key(&id))
            }) {
                self.pins_results = None;
            }
            if let Some(results) = self
                .search_results
                .as_mut()
                .and_then(|v| v["matches"].as_array_mut())
            {
                results.retain(|row| {
                    row["conversation_id"]
                        .as_str()
                        .and_then(|id| Uuid::parse_str(id).ok())
                        .is_some_and(|id| self.access.contains_key(&id))
                });
            }
            self.resolve_navigation(outbound);
            if completed {
                self.error.clear();
                let frames = self.pending.reconnect(now);
                outbound.extend(frames.into_iter().filter(|frame| match frame {
                    ClientMessage::SendMessage {
                        conversation_id, ..
                    } => self.can_send_to(*conversation_id),
                    _ => true,
                }));
            }
            self.reconcile_management(now, outbound, completed);
            self.resolve_navigation(outbound);
            for (&id, cache) in &self.caches {
                if cache.initialized {
                    self.pending.reconcile_cursor(id, cache.cursor);
                }
            }
        }
        for id in [self.active_conversation, self.active_thread]
            .into_iter()
            .flatten()
        {
            if let Some(frame) = self.history_request(id, false) {
                outbound.push(frame);
            }
        }
        Ok(())
    }
}

#[derive(Default, Serialize)]
#[serde(rename_all = "snake_case")]
enum AccountState {
    #[default]
    Connecting,
    Lobby,
    Pending,
    Rejected,
    Member,
}

#[derive(Serialize)]
struct MemberView {
    account_id: Uuid,
    name: String,
    owner: bool,
    moderator: bool,
    toggle_mod: bool,
    remove: bool,
    transfer: bool,
    #[serde(skip)]
    role_ids: Vec<Uuid>,
}

#[derive(Default, Serialize)]
struct CommunityView {
    state: AccountState,
    #[serde(skip_serializing_if = "Option::is_none")]
    account_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    community: Option<Community>,
    owner: bool,
    settings: bool,
    leave: bool,
    invite: bool,
    review: bool,
    roster: Vec<MemberView>,
    queue: Vec<JoinRequest>,
    #[serde(skip)]
    mod_id: Option<Uuid>,
}

impl CommunityView {
    fn scope(&self) -> (Option<Uuid>, bool, bool, bool) {
        (
            self.community.as_ref().map(|c| c.id),
            self.owner,
            self.review,
            self.invite,
        )
    }
}

struct Mutation {
    command: bool,
    navigation_revision: u64,
    thread_source: Option<(Uuid, Uuid)>,
    kind: String,
    target: String,
    enabled: bool,
    frame: String,
    first: Option<RetryClock>,
    attempts: u32,
    unknown: bool,
    status_requested: bool,
}

impl BrowserClient {
    fn invalidate(&mut self) {
        self.search_results = None;
        self.pins_results = None;
        self.mention_notice = None;
        self.mention_candidates = None;
        self.previews.clear();
        self.gif_results = None;
        self.management.retain(|_, action| {
            action.kind != "located_message"
                && action.kind != "search_results"
                && action.kind != "pins_listed"
                && action.kind != "mention_candidates"
                && action.kind != "link_preview"
                && action.kind != "gif_results"
        });
        self.synchronized = false;
        self.ready = false;
        self.generation = self.generation.wrapping_add(1);
        // Snapshot watermarks cover new messages only. Reload bodies after every
        // replacement snapshot so edits/deletions missed offline cannot reappear.
        self.caches.clear();
        self.access.clear();
        self.threads.clear();
        self.pending_reads.clear();
        self.seen_seq.clear();
        self.flushed_reads.clear();
        // Read outcomes can still arrive on the same connection after resync.
        self.retired_read_requests
            .extend(self.in_flight_reads.keys().copied());
        self.in_flight_reads.clear();
        self.error.clear();
    }

    fn entities<T: serde::de::DeserializeOwned>(&self, kind: &str) -> Vec<T> {
        self.reducer
            .state
            .entities()
            .filter(|(k, _)| *k == kind)
            .filter_map(|(_, value)| serde_json::from_value(value.clone()).ok())
            .collect()
    }

    fn community_view(&self) -> CommunityView {
        let Some(account) = self
            .reducer
            .state
            .account
            .as_ref()
            .filter(|_| self.synchronized)
        else {
            return CommunityView::default();
        };
        let memberships = self.entities::<Membership>("membership");
        let requests = self.entities::<JoinRequest>("join_request");
        let mut view = CommunityView {
            account_id: Some(account.account_id),
            state: AccountState::Lobby,
            ..Default::default()
        };
        let Some(own) = memberships
            .iter()
            .find(|m| m.account_id == account.account_id)
        else {
            let request = requests
                .iter()
                .filter(|r| r.account_id == account.account_id)
                .filter(|r| matches!(r.status.as_str(), "pending" | "rejected"))
                .max_by_key(|r| (r.status == "pending", r.version));
            view.state = match request.map(|r| r.status.as_str()) {
                Some("pending") => AccountState::Pending,
                Some("rejected") => AccountState::Rejected,
                _ => AccountState::Lobby,
            };
            return view;
        };
        view.state = AccountState::Member;
        let Some(community) = self
            .entities::<Community>("community")
            .into_iter()
            .find(|c| c.id == own.community_id)
        else {
            return view;
        };
        let roles = self.entities::<Role>("role");
        let roles: Vec<_> = roles
            .iter()
            .filter(|r| r.community_id == community.id)
            .collect();
        let role_by_kind = |kind: &str| {
            roles
                .iter()
                .find(|r| r.system_kind.as_deref() == Some(kind))
                .map(|r| r.id)
        };
        let owner_id = role_by_kind("owner");
        let mod_id = role_by_kind("mod");
        let user_id = role_by_kind("user");
        let has =
            |m: &Membership, role: Option<Uuid>| role.is_some_and(|id| m.role_ids.contains(&id));
        let known = |m: &Membership| {
            has(m, user_id)
                && m.role_ids.iter().all(|id| {
                    roles.iter().any(|r| {
                        r.id == *id
                            && matches!(r.system_kind.as_deref(), Some("owner" | "mod" | "user"))
                            && r.permissions
                                .as_array()
                                .is_some_and(|permissions| permissions.iter().all(Value::is_string))
                    })
                })
        };
        let owner = known(own) && has(own, owner_id);
        let permissions = self.community_permissions(community.id);
        let permit = |permission| known(own) && permissions & permission != 0;
        let reviewer = permit(rbac::APPROVE_MEMBERS);
        let users = self.entities::<User>("user");
        view.roster = memberships
            .iter()
            .filter(|m| m.community_id == community.id)
            .map(|m| {
                let target = m.account_id != account.account_id
                    && known(m)
                    && owner_id.is_some()
                    && !has(m, owner_id);
                let moderator = has(m, mod_id);
                MemberView {
                    account_id: m.account_id,
                    name: users
                        .iter()
                        .find(|u| u.account_id == m.account_id)
                        .map(|u| u.display_name.clone())
                        .unwrap_or_else(|| m.account_id.to_string()),
                    owner: has(m, owner_id),
                    moderator,
                    toggle_mod: owner && permit(rbac::MANAGE_ROLES) && target && mod_id.is_some(),
                    remove: target
                        && permit(rbac::REMOVE_MEMBERS)
                        && (owner || (mod_id.is_some() && !moderator)),
                    transfer: owner && target,
                    role_ids: m.role_ids.clone(),
                }
            })
            .collect();
        view.queue = requests
            .into_iter()
            .filter(|r| reviewer && r.community_id == community.id && r.status == "pending")
            .collect();
        view.owner = owner;
        view.settings = owner && permit(rbac::MANAGE_COMMUNITY);
        view.leave = known(own) && owner_id.is_some() && !owner;
        view.invite = permit(rbac::CREATE_INVITE);
        view.review = reviewer;
        view.mod_id = mod_id;
        view.community = Some(community);
        view
    }

    fn action_frame(
        &self,
        request_id: Uuid,
        kind: &str,
        target: &str,
        enabled: bool,
    ) -> Option<ClientMessage> {
        let view = self.community_view();
        let community = view.community.as_ref()?;
        let community_id = community.id;
        if kind == "settings"
            && view.settings
            && community.settings["approval_required"]
                .as_bool()
                .is_some_and(|current| current != enabled)
        {
            return Some(ClientMessage::UpdateCommunity {
                request_id,
                community_id,
                name: None,
                settings: Some(CommunitySettingsPatch {
                    approval_required: Some(enabled),
                }),
            });
        }
        if kind == "leave" && view.leave {
            return Some(ClientMessage::LeaveCommunity {
                request_id,
                community_id,
            });
        }
        let account_id = Uuid::parse_str(target).ok()?;
        let row = view.roster.iter().find(|r| r.account_id == account_id)?;
        match kind {
            "mod" if row.toggle_mod && row.moderator != enabled => {
                let mut role_ids = row.role_ids.clone();
                let mod_id = view.mod_id?;
                role_ids.retain(|id| *id != mod_id);
                if enabled {
                    role_ids.push(mod_id);
                }
                Some(ClientMessage::SetMemberRoles {
                    request_id,
                    community_id,
                    account_id,
                    role_ids,
                })
            }
            "remove" if row.remove => Some(ClientMessage::RemoveMember {
                request_id,
                community_id,
                account_id,
            }),
            "transfer" if row.transfer => Some(ClientMessage::TransferOwnership {
                request_id,
                community_id,
                target_account_id: account_id,
            }),
            _ => None,
        }
    }

    fn command_reply_kind(frame: &ClientMessage) -> Option<&'static str> {
        Some(match frame {
            ClientMessage::SetReaction { .. } | ClientMessage::SetPin { .. } => {
                "message_rich_updated"
            }
            ClientMessage::LocateMessage { .. } => "located_message",
            ClientMessage::LinkPreview { .. } => "link_preview",
            ClientMessage::SearchGifs { .. } => "gif_results",
            ClientMessage::MentionCandidates { .. } => "mention_candidates",
            ClientMessage::ListPins { .. } => "pins_listed",
            ClientMessage::SearchMessages { .. } => "search_results",
            ClientMessage::UpdateCommunity { .. } => "settings",
            ClientMessage::SetMemberRoles { .. } => "mod",
            ClientMessage::RemoveMember { .. } => "remove",
            ClientMessage::LeaveCommunity { .. } => "leave",
            ClientMessage::TransferOwnership { .. } => "transfer",
            ClientMessage::CreateCategory { .. } => "category_created",
            ClientMessage::UpdateCategory { .. } => "category_updated",
            ClientMessage::DeleteCategory { .. } => "category_deleted",
            ClientMessage::CreateChannel { .. } => "channel_created",
            ClientMessage::UpdateChannel { .. } => "channel_updated",
            ClientMessage::DeleteChannel { .. } => "channel_deleted",
            ClientMessage::SetRoleScope { .. } => "role_scope_updated",
            ClientMessage::CreateDm { .. } => "dm_ready",
            ClientMessage::CreateGroupDm { .. } => "group_dm_created",
            ClientMessage::UpdateGroupDm { .. } => "group_dm_updated",
            ClientMessage::AddGroupDmMember { .. } => "group_dm_member_added",
            ClientMessage::LeaveGroupDm { .. } => "group_dm_left",
            ClientMessage::CreateThread { .. } => "thread_created",
            ClientMessage::ArchiveThread { .. } => "thread_updated",
            ClientMessage::EditMessage { .. } => "message_updated",
            ClientMessage::DeleteMessage { .. } => "message_deleted",
            _ => return None,
        })
    }

    fn command_allowed(&self, frame: &ClientMessage) -> bool {
        if !self.synchronized {
            return false;
        }
        let view = self.community_view();
        let community = |id: &Uuid| view.community.as_ref().is_some_and(|c| c.id == *id);
        let manage = |id: &Uuid| self.community_permissions(*id) & rbac::MANAGE_CHANNELS != 0;
        let channel = |id: &Uuid| {
            self.access.get(id).is_some_and(|a| {
                a.conversation.kind == "channel" && a.permissions & rbac::MANAGE_CHANNELS != 0
            })
        };
        let category = |id: &Uuid| {
            self.entities::<Category>("category")
                .iter()
                .any(|c| c.id == *id && manage(&c.community_id))
        };
        let group = |id: &Uuid| {
            self.access
                .get(id)
                .is_some_and(|a| a.conversation.kind == "group_dm")
        };
        let message = |conversation: &Uuid, id: &Uuid| {
            let access = self.access.get(conversation)?;
            let message = self
                .caches
                .get(conversation)?
                .messages
                .values()
                .find(|m| m.message_id == *id)?;
            let is_author = view.account_id == Some(message.author_account_id);
            Some((access, message, is_author))
        };
        match frame {
            ClientMessage::LocateMessage {
                conversation_id, ..
            } => self.access.contains_key(conversation_id),
            ClientMessage::LinkPreview {
                conversation_id,
                message_id,
                ..
            } => {
                self.link_previews
                    && message(conversation_id, message_id).is_some_and(|(_, m, _)| {
                        m.deleted_at.is_none()
                            && !self
                                .previews
                                .get(message_id)
                                .is_some_and(|(_, version, _)| *version == m.version)
                    })
            }
            ClientMessage::SearchGifs { query, .. } => {
                self.giphy_enabled && !query.trim().is_empty() && query.len() <= 128
            }
            ClientMessage::MentionCandidates {
                conversation_id,
                query,
                ..
            } => query.len() <= 64 && self.access.contains_key(conversation_id),
            ClientMessage::ListPins {
                conversation_id, ..
            } => self.access.contains_key(conversation_id),
            ClientMessage::SetReaction {
                conversation_id,
                message_id,
                ..
            } => message(conversation_id, message_id)
                .is_some_and(|(a, m, _)| a.can_send() && m.deleted_at.is_none()),
            ClientMessage::SetPin {
                conversation_id,
                message_id,
                ..
            } => message(conversation_id, message_id).is_some_and(|(a, m, _)| {
                a.can_send()
                    && m.deleted_at.is_none()
                    && (a.conversation.community_id.is_none() || a.can_moderate())
            }),
            ClientMessage::SearchMessages { query, .. } => {
                !query.trim().is_empty() && query.len() <= 512
            }
            ClientMessage::UpdateCommunity { community_id, .. } => {
                community(community_id) && view.settings
            }
            ClientMessage::SetMemberRoles {
                community_id,
                account_id,
                role_ids,
                ..
            } => {
                community(community_id)
                    && view
                        .roster
                        .iter()
                        .any(|m| m.account_id == *account_id && m.toggle_mod)
                    && self
                        .entities::<Role>("role")
                        .iter()
                        .filter(|r| {
                            r.community_id == *community_id
                                && r.system_kind.as_deref() == Some("user")
                        })
                        .any(|r| role_ids.contains(&r.id))
                    && role_ids.iter().all(|id| {
                        self.entities::<Role>("role").iter().any(|r| {
                            r.id == *id
                                && r.community_id == *community_id
                                && matches!(r.system_kind.as_deref(), Some("mod" | "user"))
                        })
                    })
            }
            ClientMessage::RemoveMember {
                community_id,
                account_id,
                ..
            } => {
                community(community_id)
                    && view
                        .roster
                        .iter()
                        .any(|m| m.account_id == *account_id && m.remove)
            }
            ClientMessage::LeaveCommunity { community_id, .. } => {
                community(community_id) && view.leave
            }
            ClientMessage::TransferOwnership {
                community_id,
                target_account_id,
                ..
            } => {
                community(community_id)
                    && view
                        .roster
                        .iter()
                        .any(|m| m.account_id == *target_account_id && m.transfer)
            }
            ClientMessage::CreateCategory {
                community_id, name, ..
            } => manage(community_id) && crate::valid_name(name).is_some(),
            ClientMessage::CreateChannel {
                community_id,
                category_id,
                name,
                ..
            } => {
                manage(community_id)
                    && category_id.is_none_or(|id| {
                        self.entities::<Category>("category")
                            .iter()
                            .any(|c| c.id == id && c.community_id == *community_id)
                    })
                    && crate::valid_name(name).is_some()
            }
            ClientMessage::UpdateCategory { category_id, .. } => {
                self.category_permissions(*category_id) & rbac::MANAGE_CHANNELS != 0
            }
            ClientMessage::DeleteCategory { category_id, .. } => category(category_id),
            ClientMessage::UpdateChannel {
                conversation_id,
                category_id,
                ..
            } => {
                if !channel(conversation_id) {
                    return false;
                }
                let c = &self.access[conversation_id].conversation;
                let Some(community_id) = c.community_id else {
                    return false;
                };
                if let Some(destination) = category_id {
                    if destination.is_some_and(|id| {
                        !self
                            .entities::<Category>("category")
                            .iter()
                            .any(|c| c.id == id && c.community_id == community_id)
                    }) {
                        return false;
                    }
                    if *destination != c.category_id && !manage(&community_id) {
                        let authority = |category: Option<Uuid>| {
                            category.map_or_else(
                                || self.community_permissions(community_id),
                                |id| self.category_permissions(id),
                            )
                        };
                        return authority(c.category_id)
                            & authority(*destination)
                            & rbac::MANAGE_CHANNELS
                            != 0;
                    }
                }
                true
            }
            ClientMessage::DeleteChannel {
                conversation_id, ..
            } => self.access.get(conversation_id).is_some_and(|a| {
                a.conversation.kind == "channel"
                    && a.conversation.community_id.is_some_and(|id| manage(&id))
            }),
            ClientMessage::SetRoleScope {
                community_id,
                role_id,
                scope_type,
                scope_id,
                permissions,
                ..
            } => {
                let Some(m) = self
                    .entities::<Membership>("membership")
                    .into_iter()
                    .find(|m| {
                        m.community_id == *community_id && Some(m.account_id) == view.account_id
                    })
                else {
                    return false;
                };
                let policy = self.community_policy(&m);
                let roles = self.roles_for(&m);
                let actor = rbac::Member {
                    account: m.account_id,
                    community: m.community_id,
                    active: true,
                };
                let Some(target) = self
                    .roles_for(&Membership {
                        community_id: *community_id,
                        account_id: m.account_id,
                        role_ids: vec![*role_id],
                        version: 0,
                    })
                    .into_iter()
                    .next()
                else {
                    return false;
                };
                let authority = match scope_type.as_str() {
                    "channel" => self
                        .access
                        .get(scope_id)
                        .filter(|a| a.conversation.community_id == Some(*community_id))
                        .map_or(0, |a| a.permissions),
                    "category" => self
                        .entities::<Category>("category")
                        .iter()
                        .find(|c| c.id == *scope_id && c.community_id == *community_id)
                        .map_or(0, |c| self.category_permissions(c.id)),
                    _ => return false,
                };
                let old = self
                    .entities::<RoleScope>("role_scope")
                    .into_iter()
                    .find(|s| {
                        s.role_id == *role_id
                            && s.scope_id == *scope_id
                            && s.scope_type == *scope_type
                    })
                    .and_then(|s| rbac::parse_permission_names(&s.permissions))
                    .unwrap_or(0);
                rbac::parse_permission_names(permissions).is_some_and(|new| {
                    policy.can_set_role_scope(actor, &roles, &target, authority, old, new)
                })
            }
            ClientMessage::CreateDm { .. } | ClientMessage::CreateGroupDm { .. } => {
                view.account_id.is_some()
            }
            ClientMessage::UpdateGroupDm {
                conversation_id, ..
            }
            | ClientMessage::AddGroupDmMember {
                conversation_id, ..
            }
            | ClientMessage::LeaveGroupDm {
                conversation_id, ..
            } => group(conversation_id),
            ClientMessage::CreateThread {
                parent_conversation_id,
                parent_message_id,
                name,
                ..
            } => message(parent_conversation_id, parent_message_id).is_some_and(|(a, m, _)| {
                a.conversation.kind != "thread"
                    && a.can_send()
                    && m.deleted_at.is_none()
                    && !self.threads.contains_key(parent_message_id)
                    && crate::valid_name(name).is_some()
            }),
            ClientMessage::ArchiveThread {
                conversation_id, ..
            } => self
                .access
                .get(conversation_id)
                .is_some_and(|a| self.can_archive(a)),
            ClientMessage::EditMessage {
                conversation_id,
                message_id,
                body,
                ..
            } => message(conversation_id, message_id).is_some_and(|(a, m, author)| {
                author && m.deleted_at.is_none() && !a.archived() && crate::valid_body(body)
            }),
            ClientMessage::DeleteMessage {
                conversation_id,
                message_id,
                ..
            } => message(conversation_id, message_id).is_some_and(|(a, m, author)| {
                m.deleted_at.is_none() && (author || a.can_moderate())
            }),
            _ => false,
        }
    }

    fn mutation_valid(&self, id: Uuid, action: &Mutation) -> bool {
        if action.unknown {
            return false;
        }
        if action.command {
            return serde_json::from_str(&action.frame).is_ok_and(|frame| {
                if self.command_allowed(&frame) {
                    return true;
                }
                // A replacement snapshot omits message bodies. Previously handed-off
                // mutations may be replayed under the same account and live access.
                if action.first.is_none() || !self.synchronized {
                    return false;
                }
                match frame {
                    ClientMessage::SetReaction {
                        conversation_id, ..
                    }
                    | ClientMessage::SetPin {
                        conversation_id, ..
                    }
                    | ClientMessage::EditMessage {
                        conversation_id, ..
                    } => self
                        .access
                        .get(&conversation_id)
                        .is_some_and(|a| !a.archived()),
                    ClientMessage::DeleteMessage {
                        conversation_id, ..
                    } => self.access.contains_key(&conversation_id),
                    _ => false,
                }
            });
        }
        self.action_frame(id, &action.kind, &action.target, action.enabled)
            .is_some_and(|current| encode(&current) == action.frame)
    }

    fn reconcile_management(
        &mut self,
        now: RetryClock,
        outbound: &mut Vec<ClientMessage>,
        retry: bool,
    ) {
        let ids: Vec<_> = self.management.keys().copied().collect();
        for id in ids {
            let action = &self.management[&id];
            if let Some((parent, message)) = action.thread_source
                && self.access.contains_key(&parent)
                && self.threads.contains_key(&message)
            {
                // The unique authorized thread appeared before the response.
                // This also handles simultaneous creation and lost responses.
                let revision = action.navigation_revision;
                self.management.remove(&id);
                self.pending_navigation = Some((
                    NavigationTarget::ThreadForMessage { parent, message },
                    revision,
                ));
                self.feedback = "Action completed".into();
                self.command_outcome = Some(
                    json!({"request_id":id,"kind":"thread_created","ok":true,"message":self.feedback}),
                );
                continue;
            }
            let valid = self.mutation_valid(id, action);
            let action = self.management.get_mut(&id).unwrap();
            let expired = action.first.is_some_and(|first| first.expired(now));
            if !valid && action.first.is_none() {
                self.management.remove(&id);
                self.feedback = "Action was not sent".into();
                continue;
            }
            if action.unknown || !valid || expired {
                if !action.unknown || retry {
                    self.feedback = "Action outcome unknown".into();
                }
                action.unknown = true;
                action.target.clear();
                action.frame.clear();
                if retry || !action.status_requested {
                    action.status_requested = true;
                    outbound.push(ClientMessage::RequestStatus {
                        request_id: Uuid::now_v7(),
                        request_ids: vec![id],
                    });
                }
            } else if retry && let Ok(frame) = serde_json::from_str(&action.frame) {
                outbound.push(frame);
            }
        }
    }

    fn resolve_navigation(&mut self, outbound: &mut Vec<ClientMessage>) {
        let Some((target, revision)) = self.pending_navigation.as_ref() else {
            return;
        };
        if *revision != self.navigation_revision {
            self.pending_navigation = None;
            return;
        }
        let (id, thread) = match target {
            NavigationTarget::Conversation(id) => (*id, false),
            NavigationTarget::ThreadForMessage { parent, message } => {
                if self.active_conversation != Some(*parent) {
                    self.pending_navigation = None;
                    return;
                }
                let Some(id) = self.threads.get(message) else {
                    return;
                };
                (*id, true)
            }
        };
        if !self.access.contains_key(&id) {
            return;
        }
        self.pending_navigation = None;
        let frame = if thread {
            self.open_thread(&id.to_string())
        } else {
            self.select_conversation(&id.to_string())
        };
        if let Some(frame) = frame.and_then(|frame| serde_json::from_str(&frame).ok()) {
            outbound.push(frame);
        }
    }

    fn private_feedback(kind: &str, code: ErrorCode) -> String {
        if matches!(
            kind,
            "dm_ready"
                | "group_dm_created"
                | "group_dm_member_added"
                | "group_dm_updated"
                | "group_dm_left"
        ) {
            match code {
                ErrorCode::NotFound => return "No matching local account. Check the exact username.".into(),
                ErrorCode::BadRequest => return "Check recipients, duplicates, self selection and the group participant limit.".into(),
                ErrorCode::Conflict => return "Membership changed or the group is full. Review the current participants.".into(),
                ErrorCode::Forbidden => return "You no longer have permission for this conversation.".into(),
                _ => {}
            }
        }
        format!("Action failed: {:?}", code)
    }

    fn mutation_reply(&mut self, message: &ServerMessage) {
        let (id, kind) = match message {
            ServerMessage::LocatedMessage { request_id, .. } => (request_id, "located_message"),
            ServerMessage::LinkPreview { request_id, .. } => (request_id, "link_preview"),
            ServerMessage::GifResults { request_id, .. } => (request_id, "gif_results"),
            ServerMessage::MentionCandidates { request_id, .. } => {
                (request_id, "mention_candidates")
            }
            ServerMessage::PinsListed { request_id, .. } => (request_id, "pins_listed"),
            ServerMessage::MessageRichUpdated { request_id, .. } => {
                (request_id, "message_rich_updated")
            }
            ServerMessage::SearchResults { request_id, .. } => (request_id, "search_results"),
            ServerMessage::CommunityUpdated { request_id, .. } => (request_id, "settings"),
            ServerMessage::MemberRolesUpdated { request_id, .. } => (request_id, "mod"),
            ServerMessage::MemberRemoved { request_id, .. } => (request_id, "remove"),
            ServerMessage::CommunityLeft { request_id, .. } => (request_id, "leave"),
            ServerMessage::OwnershipTransferred { request_id, .. } => (request_id, "transfer"),
            ServerMessage::CategoryCreated { request_id, .. } => (request_id, "category_created"),
            ServerMessage::CategoryUpdated { request_id, .. } => (request_id, "category_updated"),
            ServerMessage::CategoryDeleted { request_id, .. } => (request_id, "category_deleted"),
            ServerMessage::ChannelCreated { request_id, .. } => (request_id, "channel_created"),
            ServerMessage::ChannelUpdated { request_id, .. } => (request_id, "channel_updated"),
            ServerMessage::ChannelDeleted { request_id, .. } => (request_id, "channel_deleted"),
            ServerMessage::RoleScopeUpdated { request_id, .. } => {
                (request_id, "role_scope_updated")
            }
            ServerMessage::DmReady { request_id, .. } => (request_id, "dm_ready"),
            ServerMessage::GroupDmCreated { request_id, .. } => (request_id, "group_dm_created"),
            ServerMessage::GroupDmUpdated { request_id, .. } => (request_id, "group_dm_updated"),
            ServerMessage::GroupDmMemberAdded { request_id, .. } => {
                (request_id, "group_dm_member_added")
            }
            ServerMessage::GroupDmLeft { request_id, .. } => (request_id, "group_dm_left"),
            ServerMessage::ThreadCreated { request_id, .. } => (request_id, "thread_created"),
            ServerMessage::ThreadUpdated { request_id, .. } => (request_id, "thread_updated"),
            ServerMessage::MessageUpdated { request_id, .. } => (request_id, "message_updated"),
            ServerMessage::MessageDeleted { request_id, .. } => (request_id, "message_deleted"),
            ServerMessage::Error {
                request_id: Some(id),
                error,
            } => {
                if let Some(action) = self.management.get_mut(id) {
                    if action.kind == "link_preview" {
                        self.management.remove(id);
                        return;
                    }
                    if error.code == ErrorCode::RateLimited
                        && !action.unknown
                        && action.attempts <= 1
                        && matches!(
                            action.kind.as_str(),
                            "dm_ready" | "group_dm_created" | "group_dm_member_added"
                        )
                    {
                        let kind = action.kind.clone();
                        self.management.remove(id);
                        self.feedback = match error.retry_after_ms {
                            Some(ms) => format!(
                                "Too many username lookups. Try again in {} seconds.",
                                ms.div_ceil(1000)
                            ),
                            None => "Too many username lookups. Try again later.".into(),
                        };
                        self.command_outcome = Some(
                            json!({"request_id":id,"kind":kind,"ok":false,"message":self.feedback}),
                        );
                    } else if error.retryable {
                        self.feedback = if error.code == ErrorCode::RateLimited
                            && matches!(
                                action.kind.as_str(),
                                "dm_ready" | "group_dm_created" | "group_dm_member_added"
                            ) {
                            "Rate limited. Action pending retry".into()
                        } else {
                            "Action pending retry".into()
                        };
                    } else if (action.unknown || action.attempts > 1)
                        && error.code == ErrorCode::Forbidden
                    {
                        action.unknown = true;
                        self.feedback = "Action outcome unknown".into();
                    } else {
                        let kind = action.kind.clone();
                        let revision = action.navigation_revision;
                        let source = action.thread_source;
                        self.management.remove(id);
                        if error.code == ErrorCode::Conflict
                            && let Some((parent_conversation_id, parent_message_id)) = source
                        {
                            self.pending_navigation = Some((
                                NavigationTarget::ThreadForMessage {
                                    parent: parent_conversation_id,
                                    message: parent_message_id,
                                },
                                revision,
                            ));
                            self.feedback =
                                "Thread already exists. Opening it when available.".into();
                        } else {
                            self.feedback = Self::private_feedback(&kind, error.code);
                        }
                        self.command_outcome = Some(
                            json!({"request_id":id,"kind":kind,"ok":false,"message":self.feedback}),
                        );
                    }
                }
                return;
            }
            ServerMessage::RequestStatus { results, .. } => {
                for result in results {
                    if matches!(result.status, RequestStatus::Completed)
                        && let Some(response) = &result.response
                        && serde_json::to_value(response).ok().is_some_and(|value| {
                            value["request_id"] == result.request_id.to_string()
                        })
                    {
                        self.mutation_reply(response);
                    }
                }
                return;
            }
            _ => return,
        };
        if self
            .management
            .get(id)
            .is_some_and(|action| action.kind == kind)
        {
            if self.synchronized {
                match message {
                    ServerMessage::LocatedMessage {
                        conversation_id,
                        message_id,
                        messages,
                        ..
                    } => {
                        if self.management[id].navigation_revision == self.navigation_revision
                            && let Some(access) = self.access.get(conversation_id)
                            && let Some(target) = messages.iter().find(|row| {
                                row.message_id == *message_id && row.deleted_at.is_none()
                            })
                            && messages
                                .iter()
                                .all(|row| row.conversation_id == *conversation_id)
                        {
                            let parent = access.conversation.parent_id;
                            self.flush_outgoing(
                                [self.active_conversation, self.active_thread]
                                    .into_iter()
                                    .flatten(),
                                None,
                            );
                            self.active_conversation = Some(parent.unwrap_or(*conversation_id));
                            self.active_thread = parent.map(|_| *conversation_id);
                            self.pending_navigation = None;
                            self.touch(parent.unwrap_or(*conversation_id));
                            self.touch(*conversation_id);
                            let cache = self.caches.get_mut(conversation_id).unwrap();
                            *cache = ConversationCache {
                                initialized: true,
                                cursor: messages.last().map_or(target.seq, |row| row.seq),
                                exhausted: messages.first().is_some_and(|row| row.seq == 1),
                                focused: Some((*message_id, target.seq)),
                                last_used: cache.last_used,
                                ..Default::default()
                            };
                            for row in messages {
                                cache.merge(row.clone());
                            }
                        }
                    }
                    ServerMessage::LinkPreview {
                        conversation_id,
                        message_id,
                        version,
                        preview,
                        ..
                    } => {
                        if self.access.contains_key(conversation_id) {
                            if self.previews.len() >= 32 {
                                self.previews.pop_first();
                            }
                            self.previews
                                .insert(*message_id, (*conversation_id, *version, preview.clone()));
                        }
                    }
                    ServerMessage::GifResults {
                        query,
                        enabled,
                        gifs,
                        ..
                    } => {
                        self.gif_results =
                            Some(json!({"query":query,"enabled":enabled,"gifs":gifs}));
                    }
                    ServerMessage::MentionCandidates {
                        conversation_id,
                        query,
                        users,
                        ..
                    } => {
                        if self.access.contains_key(conversation_id) {
                            self.mention_candidates = Some(
                                json!({"conversation_id":conversation_id,"query":query,"users":users}),
                            );
                        }
                    }
                    ServerMessage::PinsListed {
                        conversation_id,
                        matches,
                        ..
                    } => {
                        if self.access.contains_key(conversation_id) {
                            self.pins_results =
                                Some(json!({"conversation_id":conversation_id,"matches":matches}));
                        }
                    }
                    ServerMessage::MessageRichUpdated { message, .. } => {
                        if let Some(cache) = self.caches.get_mut(&message.conversation_id) {
                            cache.merge(message.clone());
                        }
                    }
                    ServerMessage::SearchResults { matches, next, .. } => {
                        self.search_results = Some(json!({"matches":matches,"next":next}));
                    }
                    ServerMessage::MessageDeleted {
                        conversation_id,
                        message_id,
                        seq,
                        version,
                        deleted_at,
                        ..
                    } => {
                        if let Some(cache) = self.caches.get_mut(conversation_id) {
                            cache.delete(*message_id, *seq, *version, deleted_at.clone());
                        }
                    }
                    ServerMessage::MessageUpdated {
                        conversation_id,
                        message_id,
                        seq,
                        version,
                        body,
                        edited_at,
                        ..
                    } => {
                        if let Some(cache) = self.caches.get_mut(conversation_id)
                            && let Some(current) = cache.messages.get(seq)
                            && current.message_id == *message_id
                            && current.version < *version
                        {
                            let mut updated = current.clone();
                            updated.body = body.clone();
                            updated.version = *version;
                            updated.edited_at = Some(edited_at.clone());
                            cache.merge(updated);
                        }
                    }
                    _ => {}
                }
            }
            let revision = self.management[id].navigation_revision;
            match message {
                ServerMessage::DmReady { conversation, .. }
                | ServerMessage::GroupDmCreated { conversation, .. } => {
                    self.pending_navigation =
                        Some((NavigationTarget::Conversation(conversation.id), revision));
                }
                ServerMessage::ThreadCreated { conversation, .. } => {
                    if let (Some(parent), Some(message)) =
                        (conversation.parent_id, conversation.parent_message_id)
                    {
                        self.pending_navigation = Some((
                            NavigationTarget::ThreadForMessage { parent, message },
                            revision,
                        ));
                    }
                }
                _ => {}
            }
            self.management.remove(id);
            self.feedback = if matches!(
                kind,
                "search_results"
                    | "pins_listed"
                    | "mention_candidates"
                    | "link_preview"
                    | "gif_results"
            ) {
                String::new()
            } else {
                "Action completed".into()
            };
            self.command_outcome =
                Some(json!({"request_id":id,"kind":kind,"ok":true,"message":self.feedback}));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_idle_tick_avoids_projection_but_reports_offline_expiry() {
        let mut client = BrowserClient::new();
        assert_eq!(client.tick_native(0., 0.), ("[]".to_owned(), false));
        let id = client
            .pending
            .queue(Uuid::now_v7(), "pending".into())
            .unwrap();
        client.pending.handed_off(id, clock(1., 1.));
        assert_eq!(client.tick_native(1000., 1000.), ("[]".to_owned(), false));
        assert_eq!(
            client.tick_native(3_600_001., 3_600_001.),
            ("[]".to_owned(), true)
        );
        assert_eq!(
            client.tick_native(3_600_002., 3_600_002.),
            ("[]".to_owned(), false)
        );
    }

    #[test]
    fn presentation_projection_preserves_legacy_view_contract_without_duplicate_fields() {
        let client = BrowserClient::new();
        let mut legacy = client.view_json();
        for field in ["channel", "conversation_id", "messages", "deliveries"] {
            assert!(legacy.as_object_mut().unwrap().remove(field).is_some());
        }
        assert_eq!(legacy, client.presentation_view());
    }

    use serde_json::json;

    fn receive(client: &mut BrowserClient, frame: Value) -> Vec<ClientMessage> {
        serde_json::from_str(&client.receive(&frame.to_string(), 100.0, 100.0)).unwrap()
    }

    fn snapshot(
        client: &mut BrowserClient,
        conversation: Uuid,
        last_seq: i64,
    ) -> Vec<ClientMessage> {
        let id = Uuid::now_v7();
        receive(
            client,
            json!({"type":"snapshot_begin","snapshot_id":id,"account":{
                "account_id":Uuid::from_u128(99),"username":"ada","display_name":"Ada","is_instance_owner":false
            }}),
        );
        receive(
            client,
            json!({"type":"snapshot_chunk","snapshot_id":id,"index":0,
                "communities":[{"id":Uuid::from_u128(100),"name":"Home","settings":{"approval_required":true},"version":1}],
                "roles":[{"id":Uuid::from_u128(101),"community_id":Uuid::from_u128(100),"system_kind":"user","name":"User","permissions":["view_channel","send_messages","create_invite"],"version":1}],
                "memberships":[{"community_id":Uuid::from_u128(100),"account_id":Uuid::from_u128(99),"role_ids":[Uuid::from_u128(101)],"version":1}],
                "conversations":[{"id":conversation,"kind":"channel","community_id":Uuid::from_u128(100),"parent_id":null,"name":"general","version":1,"last_seq":last_seq}]
            }),
        );
        receive(
            client,
            json!({"type":"snapshot_end","snapshot_id":id,"chunk_count":1}),
        )
    }

    fn message(conversation: Uuid, seq: i64) -> Value {
        json!({"message_id":Uuid::now_v7(),"conversation_id":conversation,"seq":seq,"author_account_id":Uuid::now_v7(),"body":"hello","created_at":"2026-12-24T00:00:00Z"})
    }

    fn add_read_test_conversation(
        client: &mut BrowserClient,
        id: Uuid,
        parent: Option<Uuid>,
        last: i64,
    ) {
        receive(
            client,
            json!({"type":"event","kind":"conversation_upserted","entity":{"type":"conversation","key":id},"version":1,
            "data":{"id":id,"kind":if parent.is_some() {"thread"} else {"channel"},"community_id":Uuid::from_u128(100),"parent_id":parent,"name":"extra","version":1,"last_seq":last}}),
        );
    }

    fn read_frames(json: String) -> Vec<ClientMessage> {
        serde_json::from_str(&json).unwrap()
    }

    fn assert_read_frame(frames: Vec<ClientMessage>, conversation: Uuid, seq: i64) -> Uuid {
        let [
            ClientMessage::MarkRead {
                request_id,
                conversation_id,
                read_seq,
            },
        ] = frames.as_slice()
        else {
            panic!("expected one read frame");
        };
        assert_eq!((*conversation_id, *read_seq), (conversation, seq));
        *request_id
    }

    #[test]
    fn unread_counts_and_thread_rollup() {
        let mut client = BrowserClient::new();
        let channel = Uuid::from_u128(1);
        let thread = Uuid::from_u128(2);
        snapshot(&mut client, channel, 5);
        add_read_test_conversation(&mut client, thread, Some(channel), 3);
        assert_eq!(client.unread_count(channel), 5);
        assert!(client.has_unread(channel));
        assert!(client.has_unread_threads(channel));
        assert_eq!(client.unread_count(thread), 3);
        assert!(client.has_unread(thread));
        let view = client.conversation_view(&client.access[&channel], &BTreeMap::new(), &[]);
        assert_eq!(view["read_seq"], 0);
        assert_eq!(view["unread_count"], 5);
        assert_eq!(view["has_unread"], true);
        assert_eq!(view["has_unread_threads"], true);
        client.mark_read(&thread.to_string(), 3, 0.);
        assert!(!client.has_unread_threads(channel));
        assert_eq!(client.unread_count(thread), 0);
    }

    #[test]
    fn rich_search_context_stays_bounded_and_resnapshot_clears_results() {
        let mut client = BrowserClient::new();
        let id = Uuid::now_v7();
        snapshot(&mut client, id, 10000);
        let frame:ClientMessage=serde_json::from_str(&client.command(&json!({"type":"search_messages","query":"hello","include_private":false,"before":null}).to_string(),0.,0.).unwrap()).unwrap();
        let ClientMessage::SearchMessages { request_id, .. } = frame else {
            panic!("search")
        };
        let row = message(id, 10);
        let message_id = row["message_id"].clone();
        receive(
            &mut client,
            json!({"type":"search_results","request_id":request_id,"matches":[{"message_id":message_id,"conversation_id":id,"parent_id":null,"label":"general","seq":10,"author":"Ada","created_at":"now","snippet":"hello"}],"next":null}),
        );
        assert!(client.view_json()["search_results"]["matches"].is_array());
        let frame: ClientMessage = serde_json::from_str(
            &client
                .command(
                    &json!({"type":"locate_message","conversation_id":id,"message_id":message_id})
                        .to_string(),
                    0.,
                    0.,
                )
                .unwrap(),
        )
        .unwrap();
        let ClientMessage::LocateMessage { request_id, .. } = frame else {
            panic!("locate")
        };
        let frames = receive(
            &mut client,
            json!({"type":"located_message","request_id":request_id,"conversation_id":id,"message_id":message_id,"messages":[message(id,9),row,message(id,11)]}),
        );
        assert!(
            !frames
                .iter()
                .any(|frame| matches!(frame, ClientMessage::History { .. }))
        );
        assert_eq!(
            client.view_json()["active_conversation"]["messages"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
        assert_eq!(
            client.view_json()["active_conversation"]["history_focus"]["seq"],
            10
        );
        assert!(client.select_conversation(&id.to_string()).is_some());
        assert!(client.view_json()["active_conversation"]["history_focus"].is_null());
        client.invalidate();
        assert!(client.search_results.is_none());
        assert!(client.pins_results.is_none());
    }

    #[test]
    fn unread_never_negative() {
        let mut client = BrowserClient::new();
        let id = Uuid::from_u128(1);
        assert_eq!(client.unread_count(id), 0);
        snapshot(&mut client, id, 0);
        client.reducer.state.apply_read_state(ReadState {
            conversation_id: id,
            read_seq: 5,
            version: 1,
        });
        assert_eq!(client.unread_count(id), 0);
    }

    #[test]
    fn debounce_coalescing_burst() {
        let mut client = BrowserClient::new();
        let id = Uuid::from_u128(1);
        snapshot(&mut client, id, 5);
        for (seq, elapsed) in [(1, 0.), (3, 10.), (99, 20.)] {
            client.mark_read(&id.to_string(), seq, elapsed);
        }
        assert_eq!(client.pending_reads.len(), 1);
        assert!(read_frames(client.tick(519., 519.)).is_empty());
        assert_read_frame(read_frames(client.tick(520., 520.)), id, 5);
        assert!(read_frames(client.tick(1000., 1000.)).is_empty());
    }

    #[test]
    fn immediate_flush_on_switch() {
        let mut client = BrowserClient::new();
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        let thread = Uuid::from_u128(3);
        let other_thread = Uuid::from_u128(4);
        snapshot(&mut client, a, 5);
        add_read_test_conversation(&mut client, b, None, 5);
        add_read_test_conversation(&mut client, thread, Some(a), 3);
        add_read_test_conversation(&mut client, other_thread, Some(a), 3);
        client.open_thread(&thread.to_string());
        client.mark_read(&thread.to_string(), 3, 0.);
        client.open_thread(&other_thread.to_string());
        assert_read_frame(read_frames(client.flush_pending_reads()), thread, 3);
        client.mark_read(&other_thread.to_string(), 3, 1.);
        client.close_thread();
        assert_read_frame(read_frames(client.flush_pending_reads()), other_thread, 3);
        client.mark_read(&a.to_string(), 5, 2.);
        client.select_conversation(&b.to_string());
        assert_read_frame(read_frames(client.flush_pending_reads()), a, 5);
        assert!(read_frames(client.flush_pending_reads()).is_empty());
    }

    #[test]
    fn rate_limited_retry_no_fatal_error() {
        let mut client = BrowserClient::new();
        let id = Uuid::from_u128(1);
        snapshot(&mut client, id, 5);
        client.mark_read(&id.to_string(), 5, 0.);
        let rid = assert_read_frame(read_frames(client.tick(500., 500.)), id, 5);
        client.receive(&json!({"type":"error","request_id":rid,"code":"rate_limited","message":"slow down","retry_after_ms":200}).to_string(), 600., 600.);
        assert!(!client.take_reconnect());
        assert!(client.error.is_empty());
        assert_eq!(client.pending_reads[&id].retry_not_before, Some(800));
        assert!(!client.in_flight_reads.contains_key(&rid));
        assert!(read_frames(client.tick(799., 799.)).is_empty());
        assert_eq!(
            assert_read_frame(read_frames(client.tick(800., 800.)), id, 5),
            rid
        );
    }

    #[test]
    fn mark_read_waits_for_seen_seq() {
        let mut client = BrowserClient::new();
        let id = Uuid::from_u128(1);
        let frames = snapshot(&mut client, id, 2);
        let ClientMessage::History { request_id, .. } = frames[0] else {
            panic!("expected history request");
        };
        assert!(client.pending_reads.is_empty());
        receive(
            &mut client,
            json!({"type":"history_page","request_id":request_id,"messages":[message(id,1),message(id,2)],"has_more":false}),
        );
        assert_eq!(client.unread_count(id), 2);
        assert!(client.pending_reads.is_empty());
        client.set_seen_seq(&id.to_string(), 2, 200.);
        assert_eq!(client.effective_read_seq(id), 2);
        receive(
            &mut client,
            json!({"type":"event","kind":"message_created","data":message(id,3)}),
        );
        assert_eq!(client.unread_count(id), 1);
        assert!(read_frames(client.tick(600., 600.)).is_empty());
        client.set_seen_seq(&id.to_string(), 3, 600.);
        assert_eq!(client.effective_read_seq(id), 3);
        receive(
            &mut client,
            json!({"type":"event","kind":"message_created","data":message(id,5)}),
        );
        assert_eq!(client.effective_read_seq(id), 3);
        assert_eq!(client.unread_count(id), 2);
        receive(
            &mut client,
            json!({"type":"event","kind":"message_created","data":message(id,4)}),
        );
        assert_eq!(client.unread_count(id), 2);
        assert!(read_frames(client.tick(650., 650.)).is_empty());
        client.set_seen_seq(&id.to_string(), 5, 700.);
        assert_eq!(client.unread_count(id), 0);
        assert!(read_frames(client.tick(700., 700.)).is_empty());
        assert!(read_frames(client.tick(1199., 1199.)).is_empty());
        assert_read_frame(read_frames(client.tick(1200., 1200.)), id, 5);
    }

    #[test]
    fn flush_outgoing_flushes_pending_read_up_to_seen_seq_when_newer_message_arrived() {
        let mut client = BrowserClient::new();
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        snapshot(&mut client, a, 5);
        add_read_test_conversation(&mut client, b, None, 0);
        client.mark_read(&a.to_string(), 5, 0.);
        receive(
            &mut client,
            json!({"type":"event","kind":"message_created","data":message(a,6)}),
        );
        assert_eq!(client.unread_count(a), 1);
        client.select_conversation(&b.to_string());
        let rid = assert_read_frame(read_frames(client.flush_pending_reads()), a, 5);
        assert!(!client.pending_reads.contains_key(&a));
        assert_eq!(client.in_flight_reads[&rid], (a, 5));
        assert_eq!(client.unread_count(a), 1);
        assert!(read_frames(client.tick(600., 600.)).is_empty());
    }

    #[test]
    fn tick_does_not_strand_pending_read_when_new_message_arrived() {
        let mut client = BrowserClient::new();
        let a = Uuid::from_u128(1);
        snapshot(&mut client, a, 5);
        client.mark_read(&a.to_string(), 5, 0.);
        receive(
            &mut client,
            json!({"type":"event","kind":"message_created","data":message(a,6)}),
        );
        assert!(read_frames(client.tick(499., 499.)).is_empty());
        let rid = assert_read_frame(read_frames(client.tick(500., 500.)), a, 5);
        assert!(!client.pending_reads.contains_key(&a));
        assert_eq!(client.in_flight_reads[&rid], (a, 5));
        assert_eq!(client.unread_count(a), 1);
        assert!(read_frames(client.tick(600., 600.)).is_empty());
    }

    #[test]
    fn seen_seq_then_switch_flushes() {
        let mut client = BrowserClient::new();
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        assert!(snapshot(&mut client, a, 0).is_empty());
        add_read_test_conversation(&mut client, b, None, 0);
        receive(
            &mut client,
            json!({"type":"event","kind":"message_created","data":message(a,1)}),
        );
        assert_eq!(client.unread_count(a), 1);
        client.set_seen_seq(&a.to_string(), 1, 0.);
        client.select_conversation(&b.to_string());
        assert_read_frame(read_frames(client.flush_pending_reads()), a, 1);
        assert!(read_frames(client.tick(600., 600.)).is_empty());
    }

    #[test]
    fn tick_preserves_queued_switch_read_if_new_message_arrives() {
        let mut client = BrowserClient::new();
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        assert!(snapshot(&mut client, a, 0).is_empty());
        add_read_test_conversation(&mut client, b, None, 0);
        receive(
            &mut client,
            json!({"type":"event","kind":"message_created","data":message(a,1)}),
        );
        client.set_seen_seq(&a.to_string(), 1, 0.);
        client.select_conversation(&b.to_string());
        assert_eq!(client.flushed_reads.len(), 1);
        receive(
            &mut client,
            json!({"type":"event","kind":"message_created","data":message(a,2)}),
        );
        let rid = assert_read_frame(read_frames(client.tick(600., 600.)), a, 1);
        assert_eq!(client.in_flight_reads[&rid], (a, 1));
        assert_eq!(client.unread_count(a), 1);
        receive(
            &mut client,
            json!({"type":"read_state_updated","request_id":rid,"conversation_id":a,"read_seq":1,"version":1}),
        );
        assert!(client.in_flight_reads.is_empty());
        assert_eq!(client.reducer.state.read_seq(a), 1);
        assert_eq!(client.unread_count(a), 1);
    }

    #[test]
    fn inactive_history_and_live_messages_wait_until_pane_reopens() {
        let mut client = BrowserClient::new();
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        let thread = Uuid::from_u128(3);
        let frames = snapshot(&mut client, a, 1);
        let ClientMessage::History { request_id, .. } = frames[0] else {
            panic!("expected history");
        };
        add_read_test_conversation(&mut client, b, None, 0);
        add_read_test_conversation(&mut client, thread, Some(a), 1);
        client.select_conversation(&b.to_string());
        receive(
            &mut client,
            json!({"type":"history_page","request_id":request_id,"messages":[message(a,1)],"has_more":false}),
        );
        receive(
            &mut client,
            json!({"type":"event","kind":"message_created","data":message(a,2)}),
        );
        assert_eq!(client.unread_count(a), 2);
        assert!(client.pending_reads.is_empty());
        assert!(client.select_conversation(&a.to_string()).is_none());
        assert_eq!(client.unread_count(a), 2);
        client.set_seen_seq(&a.to_string(), 2, 0.);
        assert_eq!(client.unread_count(a), 0);

        let history = client.open_thread(&thread.to_string()).unwrap();
        let ClientMessage::History { request_id, .. } = serde_json::from_str(&history).unwrap()
        else {
            panic!("expected thread history");
        };
        client.close_thread();
        receive(
            &mut client,
            json!({"type":"history_page","request_id":request_id,"messages":[message(thread,1)],"has_more":false}),
        );
        receive(
            &mut client,
            json!({"type":"event","kind":"message_created","data":message(thread,2)}),
        );
        assert_eq!(client.unread_count(thread), 2);
        assert!(client.has_unread_threads(a));
        assert!(client.open_thread(&thread.to_string()).is_none());
        assert_eq!(client.unread_count(thread), 2);
        client.set_seen_seq(&thread.to_string(), 2, 0.);
        assert_eq!(client.unread_count(thread), 0);
        assert!(!client.has_unread_threads(a));
    }

    #[test]
    fn rejected_reads_preserve_only_outstanding_optimism() {
        let mut client = BrowserClient::new();
        let id = Uuid::from_u128(1);
        snapshot(&mut client, id, 2);
        client.mark_read(&id.to_string(), 2, 0.);
        let old = assert_read_frame(read_frames(client.tick(500., 500.)), id, 2);
        client.reducer.state.observe_seq(id, 3);
        client.mark_read(&id.to_string(), 3, 501.);
        receive(
            &mut client,
            json!({"type":"error","request_id":old,"code":"forbidden","message":"denied"}),
        );
        assert_eq!(client.unread_count(id), 0);
        let middle = assert_read_frame(read_frames(client.tick(1001., 1001.)), id, 3);
        client.reducer.state.observe_seq(id, 5);
        client.mark_read(&id.to_string(), 5, 1002.);
        let newest = assert_read_frame(read_frames(client.tick(1502., 1502.)), id, 5);
        receive(
            &mut client,
            json!({"type":"error","request_id":middle,"code":"forbidden","message":"denied"}),
        );
        assert_eq!(client.unread_count(id), 0);
        receive(
            &mut client,
            json!({"type":"error","request_id":newest,"code":"internal","message":"failed"}),
        );
        assert_eq!(client.unread_count(id), 5);
    }

    #[test]
    fn switching_flushes_debounce_but_respects_retry_deadline() {
        let mut client = BrowserClient::new();
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        let thread = Uuid::from_u128(3);
        snapshot(&mut client, a, 3);
        add_read_test_conversation(&mut client, b, None, 0);
        add_read_test_conversation(&mut client, thread, Some(a), 2);
        client.mark_read(&a.to_string(), 3, 0.);
        let rid = assert_read_frame(read_frames(client.tick(500., 500.)), a, 3);
        client.receive(&json!({"type":"error","request_id":rid,"code":"rate_limited","message":"slow down","retry_after_ms":1000}).to_string(), 600., 600.);
        client.reducer.state.observe_seq(a, 5);
        client.mark_read(&a.to_string(), 5, 700.);
        client.open_thread(&thread.to_string());
        client.mark_read(&thread.to_string(), 2, 701.);
        client.select_conversation(&b.to_string());
        assert_read_frame(read_frames(client.flush_pending_reads()), thread, 2);
        assert!(read_frames(client.tick(1599., 1599.)).is_empty());
        assert_read_frame(read_frames(client.tick(1600., 1600.)), a, 5);
    }

    #[test]
    fn read_handoff_validates_tuple_and_access_loss_retires_all_stages() {
        let mut client = BrowserClient::new();
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        let thread = Uuid::from_u128(3);
        snapshot(&mut client, a, 1);
        add_read_test_conversation(&mut client, b, None, 0);
        add_read_test_conversation(&mut client, thread, Some(a), 1);
        client.mark_read(&a.to_string(), 1, 0.);
        let frames = read_frames(client.tick(500., 500.));
        let frame = encode(&frames[0]);
        let rid = assert_read_frame(frames, a, 1);
        assert!(client.can_hand_off(&frame, 500., 500.));
        for (conversation_id, read_seq) in [(b, 1), (a, 2)] {
            assert!(!client.can_hand_off(
                &encode(&ClientMessage::MarkRead {
                    request_id: rid,
                    conversation_id,
                    read_seq
                }),
                500.,
                500.
            ));
        }
        client.open_thread(&thread.to_string());
        client.mark_read(&thread.to_string(), 1, 501.);
        client.close_thread();
        client.reducer.state.observe_seq(a, 2);
        client.mark_read(&a.to_string(), 2, 502.);
        assert_eq!(client.flushed_reads.len(), 1);
        assert_eq!(client.pending_reads.len(), 1);
        assert_eq!(client.in_flight_reads.len(), 2);
        receive(
            &mut client,
            json!({"type":"event","kind":"conversation_removed","entity":{"type":"conversation","key":a},"version":2,"data":{}}),
        );
        assert!(client.pending_reads.is_empty());
        assert!(client.flushed_reads.is_empty());
        assert!(client.in_flight_reads.is_empty());
        receive(
            &mut client,
            json!({"type":"event","kind":"conversation_upserted","entity":{"type":"conversation","key":a},"version":3,"data":{"id":a,"kind":"channel","community_id":Uuid::from_u128(100),"name":"general","version":3,"last_seq":5}}),
        );
        assert!(client.access.contains_key(&a));
        assert!(!client.can_hand_off(&frame, 600., 600.));
        assert_eq!(client.unread_count(a), 5);
        assert!(read_frames(client.tick(2000., 2000.)).is_empty());
    }

    #[test]
    fn late_mark_read_error_after_access_loss_does_not_set_global_error() {
        for code in ["forbidden", "rate_limited"] {
            let mut client = BrowserClient::new();
            let a = Uuid::from_u128(1);
            snapshot(&mut client, a, 1);
            client.mark_read(&a.to_string(), 1, 0.);
            let rid = assert_read_frame(read_frames(client.tick(500., 500.)), a, 1);
            receive(
                &mut client,
                json!({"type":"event","kind":"conversation_removed","entity":{"type":"conversation","key":a},"version":2,"data":{}}),
            );
            assert!(client.in_flight_reads.is_empty());
            assert!(client.retired_read_requests.contains(&rid));
            assert!(receive(
                &mut client,
                json!({"type":"error","request_id":rid,"code":code,"message":"read failed","retry_after_ms":200}),
            ).is_empty());
            assert!(client.error.is_empty());
            assert!(!client.session_lost);
            assert!(!client.take_reconnect());
            assert!(client.pending_reads.is_empty());
            assert!(client.retired_read_requests.is_empty());
            assert!(read_frames(client.tick(2000., 2000.)).is_empty());
        }
    }

    #[test]
    fn late_mark_read_error_after_replacement_snapshot_does_not_set_global_error() {
        for already_retired in [false, true] {
            let mut client = BrowserClient::new();
            let a = Uuid::from_u128(1);
            let b = Uuid::from_u128(2);
            snapshot(&mut client, a, 1);
            add_read_test_conversation(&mut client, b, None, 0);
            client.mark_read(&a.to_string(), 1, 0.);
            let rid = assert_read_frame(read_frames(client.tick(500., 500.)), a, 1);
            assert!(client.in_flight_reads.contains_key(&rid));
            if already_retired {
                receive(
                    &mut client,
                    json!({"type":"event","kind":"conversation_removed","entity":{"type":"conversation","key":a},"version":2,"data":{}}),
                );
                assert!(client.retired_read_requests.contains(&rid));
            }

            snapshot(&mut client, b, 0);
            assert!(client.synchronized);
            assert_eq!(client.active_conversation, Some(b));
            assert!(!client.access.contains_key(&a));
            assert!(client.in_flight_reads.is_empty());
            assert!(
                receive(
                    &mut client,
                    json!({"type":"error","request_id":rid,"code":"forbidden","message":"denied"}),
                )
                .is_empty()
            );
            assert!(client.error.is_empty());
            assert!(!client.session_lost);
            assert!(!client.take_reconnect());
            assert!(client.retired_read_requests.is_empty());
        }
    }

    #[test]
    fn disconnect_clears_retired_read_requests() {
        let mut client = BrowserClient::new();
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        snapshot(&mut client, a, 1);
        client.mark_read(&a.to_string(), 1, 0.);
        let rid = assert_read_frame(read_frames(client.tick(500., 500.)), a, 1);
        snapshot(&mut client, b, 0);
        assert!(client.retired_read_requests.contains(&rid));
        client.disconnected();
        assert!(client.retired_read_requests.is_empty());
    }

    #[test]
    fn late_mark_read_session_error_after_access_loss_is_fatal() {
        for code in ["session_revoked", "session_expired"] {
            let mut client = BrowserClient::new();
            let a = Uuid::from_u128(1);
            snapshot(&mut client, a, 1);
            client.mark_read(&a.to_string(), 1, 0.);
            let rid = assert_read_frame(read_frames(client.tick(500., 500.)), a, 1);
            receive(
                &mut client,
                json!({"type":"event","kind":"conversation_removed","entity":{"type":"conversation","key":a},"version":2,"data":{}}),
            );
            assert!(client.retired_read_requests.contains(&rid));
            assert!(
                receive(
                    &mut client,
                    json!({"type":"error","request_id":rid,"code":code,"message":"session lost"}),
                )
                .is_empty()
            );
            assert!(client.session_lost);
            assert!(client.take_reconnect());
            assert!(client.retired_read_requests.is_empty());
        }
    }

    #[test]
    fn access_loss_marks_cached_fallback_read_once() {
        let mut client = BrowserClient::new();
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        let frames = snapshot(&mut client, a, 4);
        let ClientMessage::History { request_id, .. } = frames[0] else {
            panic!("expected history request");
        };
        add_read_test_conversation(&mut client, b, None, 0);
        client.select_conversation(&b.to_string());
        receive(
            &mut client,
            json!({"type":"history_page","request_id":request_id,"messages":[message(a,1),message(a,2),message(a,3),message(a,4)],"has_more":false}),
        );
        assert_eq!(client.unread_count(a), 4);
        assert!(client.pending_reads.is_empty());
        assert!(client.caches[&a].initialized);
        assert_eq!(client.caches[&a].cursor, 4);
        let frames = receive(
            &mut client,
            json!({"type":"event","kind":"conversation_removed","entity":{"type":"conversation","key":b},"version":2,"data":{}}),
        );
        assert_eq!(client.active_conversation, Some(a));
        assert!(frames.is_empty());
        assert!(client.pending_reads.is_empty());
        client.set_seen_seq(&a.to_string(), 4, 100.);
        assert!(read_frames(client.tick(100., 100.)).is_empty());
        assert_eq!(client.pending_reads[&a].due, Some(600));
        assert_eq!(client.pending_reads[&a].seq, 4);
        let view = client.view_json();
        assert_eq!(
            view["active_conversation"]["messages"]
                .as_array()
                .unwrap()
                .len(),
            4
        );
        assert_eq!(view["active_conversation"]["unread_count"], 0);
        assert_eq!(client.unread_count(a), 0);
        assert!(read_frames(client.tick(599., 599.)).is_empty());
        let rid = assert_read_frame(read_frames(client.tick(600., 600.)), a, 4);
        client.receive(
            &json!({"type":"error","request_id":rid,"code":"internal","message":"failed"})
                .to_string(),
            601.,
            601.,
        );
        assert_eq!(client.unread_count(a), 4);
        assert!(client.pending_reads.is_empty());
        assert!(read_frames(client.tick(1101., 1101.)).is_empty());
    }

    #[test]
    fn access_loss_marks_live_only_fallback_read() {
        let mut client = BrowserClient::new();
        let fallback = Uuid::from_u128(1);
        let active = Uuid::from_u128(2);
        assert!(snapshot(&mut client, fallback, 0).is_empty());
        add_read_test_conversation(&mut client, active, None, 0);
        assert!(client.select_conversation(&active.to_string()).is_none());
        for seq in 1..=4 {
            assert!(
                receive(
                    &mut client,
                    json!({"type":"event","kind":"message_created","data":message(fallback,seq)}),
                )
                .is_empty()
            );
        }
        assert_eq!(client.unread_count(fallback), 4);
        assert!(client.pending_reads.is_empty());
        assert!(read_frames(client.tick(100., 100.)).is_empty());
        let frames = receive(
            &mut client,
            json!({"type":"event","kind":"conversation_removed","entity":{"type":"conversation","key":active},"version":2,"data":{}}),
        );
        assert_eq!(client.active_conversation, Some(fallback));
        assert!(
            frames.is_empty(),
            "contiguous live rows from an empty cache need no history"
        );
        let cache = &client.caches[&fallback];
        assert!(cache.initialized);
        assert_eq!(cache.cursor, 4);
        let view = client.view_json();
        assert_eq!(
            view["active_conversation"]["messages"]
                .as_array()
                .unwrap()
                .len(),
            4
        );
        assert_eq!(view["active_conversation"]["unread_count"], 4);
        assert!(client.pending_reads.is_empty());
        client.set_seen_seq(&fallback.to_string(), 4, 100.);
        assert!(read_frames(client.tick(100., 100.)).is_empty());
        assert_eq!(client.pending_reads[&fallback].due, Some(600));
        assert!(read_frames(client.tick(599., 599.)).is_empty());
        assert_read_frame(read_frames(client.tick(600., 600.)), fallback, 4);
    }

    #[test]
    fn access_loss_recovers_live_only_fallback_gap_before_marking_read() {
        let mut client = BrowserClient::new();
        let fallback = Uuid::from_u128(1);
        let active = Uuid::from_u128(2);
        assert!(snapshot(&mut client, fallback, 0).is_empty());
        add_read_test_conversation(&mut client, active, None, 0);
        assert!(client.select_conversation(&active.to_string()).is_none());
        for seq in [1, 3, 4] {
            assert!(
                receive(
                    &mut client,
                    json!({"type":"event","kind":"message_created","data":message(fallback,seq)}),
                )
                .is_empty()
            );
        }
        assert_eq!(client.unread_count(fallback), 4);
        assert!(client.pending_reads.is_empty());
        let frames = receive(
            &mut client,
            json!({"type":"event","kind":"conversation_removed","entity":{"type":"conversation","key":active},"version":2,"data":{}}),
        );
        let [
            ClientMessage::History {
                request_id,
                conversation_id,
                after_seq: Some(1),
                ..
            },
        ] = frames.as_slice()
        else {
            panic!("expected history to fill the gap");
        };
        assert_eq!(*conversation_id, fallback);
        assert_eq!(client.active_conversation, Some(fallback));
        assert_eq!(client.unread_count(fallback), 4);
        assert!(client.pending_reads.is_empty());
        assert!(receive(
            &mut client,
            json!({"type":"history_page","request_id":request_id,"messages":[message(fallback,2)],"has_more":false}),
        ).is_empty());
        assert_eq!(client.caches[&fallback].cursor, 4);
        assert_eq!(client.unread_count(fallback), 4);
        client.set_seen_seq(&fallback.to_string(), 4, 100.);
        assert!(read_frames(client.tick(100., 100.)).is_empty());
        assert_eq!(client.unread_count(fallback), 0);
        assert!(read_frames(client.tick(599., 599.)).is_empty());
        let rid = assert_read_frame(read_frames(client.tick(600., 600.)), fallback, 4);
        receive(
            &mut client,
            json!({"type":"error","request_id":rid,"code":"internal","message":"failed"}),
        );
        assert_eq!(client.unread_count(fallback), 4);
        assert!(client.pending_reads.is_empty());
        assert!(read_frames(client.tick(1200., 1200.)).is_empty());
    }

    #[test]
    fn set_seen_seq_starts_debounce_immediately() {
        let mut client = BrowserClient::new();
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        snapshot(&mut client, a, 1);
        add_read_test_conversation(&mut client, b, None, 5);
        client.caches.insert(
            b,
            ConversationCache {
                initialized: true,
                cursor: 5,
                ..Default::default()
            },
        );
        client.select_conversation(&b.to_string());
        assert!(client.pending_reads.is_empty());
        let elapsed = 50.;
        client.set_seen_seq(&b.to_string(), 5, elapsed);
        assert_eq!(client.pending_reads[&b].due, Some(550));
        assert_eq!(client.unread_count(b), 0);
        assert!(read_frames(client.tick(elapsed + 300., elapsed + 300.)).is_empty());
        let frames = read_frames(client.tick(elapsed + 600., elapsed + 600.));
        assert!(client.can_hand_off(&encode(&frames[0]), 650., 650.));
        let rid = assert_read_frame(frames, b, 5);
        client.disconnected();
        assert!(!client.can_hand_off(
            &encode(&ClientMessage::MarkRead {
                request_id: rid,
                conversation_id: b,
                read_seq: 5
            }),
            650.,
            650.
        ));
        assert!(client.in_flight_reads.is_empty());
    }

    #[test]
    fn read_state_updated_reconciles() {
        let mut client = BrowserClient::new();
        let id = Uuid::from_u128(1);
        snapshot(&mut client, id, 3);
        client.mark_read(&id.to_string(), 3, 0.);
        let rid = assert_read_frame(read_frames(client.tick(500., 500.)), id, 3);
        client.reducer.state.observe_seq(id, 5);
        client.mark_read(&id.to_string(), 5, 501.);
        receive(
            &mut client,
            json!({"type":"read_state_updated","request_id":rid,"conversation_id":id,"read_seq":3,"version":1}),
        );
        assert!(!client.in_flight_reads.contains_key(&rid));
        assert_eq!(client.effective_read_seq(id), 5);
        let rid = assert_read_frame(read_frames(client.tick(1001., 1001.)), id, 5);
        receive(
            &mut client,
            json!({"type":"read_state_updated","request_id":rid,"conversation_id":id,"read_seq":5,"version":2}),
        );
        assert!(!client.in_flight_reads.contains_key(&rid));
        assert!(!client.pending_reads.contains_key(&id));
        assert_eq!(client.reducer.state.read_seq(id), 5);
        receive(
            &mut client,
            json!({"type":"event","kind":"read_state_upserted","entity":{"type":"read_state","key":id},"version":1,"data":{"conversation_id":id,"read_seq":3,"version":1}}),
        );
        assert_eq!(client.effective_read_seq(id), 5);
    }

    #[test]
    fn unread_counts_and_catch_up_through_soft_deleted_row() {
        let mut client = BrowserClient::new();
        let id = Uuid::from_u128(1);
        let deleted_id = Uuid::from_u128(42);
        let other = Uuid::from_u128(2);
        let frames = snapshot(&mut client, id, 3);
        let ClientMessage::History { request_id, .. } = frames[0] else {
            panic!("expected history request");
        };
        assert_eq!(client.unread_count(id), 3);
        add_read_test_conversation(&mut client, other, None, 0);
        client.select_conversation(&other.to_string());
        // History arrives while the conversation is inactive, including an unread tombstone.
        receive(
            &mut client,
            json!({
                "type":"history_page","request_id":request_id,
                "messages":[
                    {"message_id":Uuid::from_u128(1),"conversation_id":id,"seq":1,"author_account_id":Uuid::from_u128(1),"body":"a","created_at":"2026-12-24T00:00:00Z"},
                    {"message_id":deleted_id,"conversation_id":id,"seq":2,"author_account_id":Uuid::from_u128(1),"body":"","created_at":"2026-12-24T00:00:00Z","deleted_at":"2026-12-24T00:00:00Z","version":2},
                    {"message_id":Uuid::from_u128(3),"conversation_id":id,"seq":3,"author_account_id":Uuid::from_u128(1),"body":"c","created_at":"2026-12-24T00:00:00Z"},
                ],
                "has_more":false,
            }),
        );
        assert_eq!(client.unread_count(id), 3);
        assert!(client.pending_reads.is_empty());
        let cache = &client.caches[&id];
        assert!(cache.initialized);
        assert_eq!(cache.cursor, 3);
        assert_eq!(
            cache.messages.keys().copied().collect::<Vec<_>>(),
            [1, 2, 3]
        );
        assert!(cache.messages[&2].deleted_at.is_some());
        assert!(cache.messages[&2].body.is_empty());

        assert!(client.select_conversation(&id.to_string()).is_none());
        assert_eq!(client.unread_count(id), 3);
        client.set_seen_seq(&id.to_string(), 3, 100.);
        assert_eq!(client.unread_count(id), 0);
        // Catch-up through the tombstone: the cache stays caught up and retains every row
        // through the watermark, including the deleted one.
        let view = client.view_json();
        let messages = view["active_conversation"]["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 3);
        assert_eq!(view["active_conversation"]["unread_count"], 0);
        assert_eq!(client.caches[&id].cursor, 3);
        assert!(
            messages
                .iter()
                .any(|m| m["seq"] == 2 && m["deleted"] == true)
        );
        assert!(messages.iter().any(|m| m["seq"] == 3));
        assert!(read_frames(client.tick(100., 100.)).is_empty());
        let rid = assert_read_frame(read_frames(client.tick(600., 600.)), id, 3);
        receive(
            &mut client,
            json!({"type":"read_state_updated","request_id":rid,"conversation_id":id,"read_seq":3,"version":1}),
        );
        assert_eq!(client.reducer.state.read_seq(id), 3);
        assert_eq!(client.unread_count(id), 0);
    }

    #[test]
    fn empty_snapshot_and_scope_visibility() {
        let mut client = BrowserClient::new();
        let id = Uuid::now_v7();
        receive(
            &mut client,
            json!({"type":"snapshot_begin","snapshot_id":id,"account":{
                "account_id":Uuid::from_u128(99),"username":"ada","display_name":"Ada","is_instance_owner":false
            }}),
        );
        receive(
            &mut client,
            json!({"type":"snapshot_end","snapshot_id":id,"chunk_count":0}),
        );
        let view: Value = serde_json::from_str(&client.view()).unwrap();
        assert_eq!(view["synchronized"], true);
        assert_eq!(view["state"], "lobby");
        assert_eq!(view["ready"], false);
        snapshot(&mut client, id, 0);
        let queued = client.send("private".into(), 0., 0.).unwrap();
        assert!(client.can_hand_off(&queued, 0., 0.));
        client.disconnected();
        assert!(!client.can_hand_off(&queued, 0., 0.));
        let view: Value = serde_json::from_str(&client.view()).unwrap();
        assert_eq!(view["channel"], "");
        assert_eq!(view["deliveries"], json!([]));
    }

    fn fixture(
        client: &mut BrowserClient,
        actor: Uuid,
        own_roles: &[Uuid],
        member: bool,
    ) -> (Uuid, Uuid, Uuid) {
        let scope = Uuid::from_u128(1);
        let target = Uuid::from_u128(2);
        let conversation = Uuid::from_u128(3);
        let snap = Uuid::now_v7();
        receive(
            client,
            json!({"type":"snapshot_begin","snapshot_id":snap,"account":{
                "account_id":actor,"username":"ada","display_name":"Ada","is_instance_owner":true
            }}),
        );
        let mut memberships = vec![
            json!({"community_id":scope,"account_id":target,"role_ids":[Uuid::from_u128(12)],"version":1}),
        ];
        if member {
            memberships.push(
                json!({"community_id":scope,"account_id":actor,"role_ids":own_roles,"version":1}),
            );
        }
        receive(
            client,
            json!({"type":"snapshot_chunk","snapshot_id":snap,"index":0,
                "communities":[{"id":scope,"name":"Home","settings":{"approval_required":true},"version":1}],
                "memberships":memberships,
                "roles":[
                    {"id":Uuid::from_u128(10),"community_id":scope,"name":"Unrelated name","system_kind":"owner","permissions":["manage_community","manage_roles","remove_members","approve_members","create_invite"],"version":1},
                    {"id":Uuid::from_u128(11),"community_id":scope,"name":"Mod","system_kind":"mod","permissions":["remove_members","approve_members","create_invite"],"version":1},
                    {"id":Uuid::from_u128(12),"community_id":scope,"name":"User","system_kind":"user","permissions":["create_invite","view_channel","send_messages"],"version":1}],
                "conversations":if member {json!([{"id":conversation,"kind":"channel","community_id":scope,"name":"general","version":1,"last_seq":0}])} else {json!([])},
                "join_requests":[
                    {"id":Uuid::from_u128(20),"community_id":scope,"account_id":actor,"username":"ada","display_name":"Ada","status":"rejected","created_at":"2026-12-24T00:00:00Z","version":1},
                    {"id":Uuid::from_u128(21),"community_id":scope,"account_id":actor,"username":"ada","display_name":"Ada","status":"pending","created_at":"2026-12-25T00:00:00Z","version":2}]
            }),
        );
        receive(
            client,
            json!({"type":"snapshot_end","snapshot_id":snap,"chunk_count":1}),
        );
        (scope, target, conversation)
    }

    #[test]
    fn orphan_conversation_does_not_grant_chat() {
        let mut client = BrowserClient::new();
        let snapshot_id = Uuid::now_v7();
        receive(
            &mut client,
            json!({"type":"snapshot_begin","snapshot_id":snapshot_id,"account":{
                "account_id":Uuid::now_v7(),"username":"ada","display_name":"Ada","is_instance_owner":false
            }}),
        );
        receive(
            &mut client,
            json!({"type":"snapshot_chunk","snapshot_id":snapshot_id,"index":0,"conversations":[
                {"id":Uuid::now_v7(),"kind":"channel","name":"general","version":1,"last_seq":0}
            ]}),
        );
        receive(
            &mut client,
            json!({"type":"snapshot_end","snapshot_id":snapshot_id,"chunk_count":1}),
        );
        let view: Value = serde_json::from_str(&client.view()).unwrap();
        assert_eq!(view["state"], "lobby");
        assert_eq!(view["ready"], false);
        assert_eq!(view["channel"], "");
    }

    #[test]
    fn changed_cookie_account_never_replays_old_session() {
        let mut client = BrowserClient::new();
        fixture(
            &mut client,
            Uuid::from_u128(9),
            &[Uuid::from_u128(12)],
            true,
        );
        let frame = client
            .send("old account private pending send".into(), 0., 0.)
            .unwrap();
        client.handed_off(&frame, 0., 0.);
        client.disconnected();
        fixture(
            &mut client,
            Uuid::from_u128(8),
            &[Uuid::from_u128(12)],
            true,
        );
        assert!(client.take_session_lost());
        let view: Value = serde_json::from_str(&client.view()).unwrap();
        assert_eq!(view["ready"], false);
        assert_eq!(view["deliveries"], json!([]));
    }

    #[test]
    fn membership_precedence_and_demotion() {
        let mut client = BrowserClient::new();
        let actor = Uuid::from_u128(9);
        let view = |c: &BrowserClient| serde_json::from_str::<Value>(&c.view()).unwrap();
        fixture(&mut client, actor, &[], false);
        assert_eq!(view(&client)["state"], "pending");
        receive(
            &mut client,
            json!({"type":"event","kind":"join_request_removed","entity":{"type":"join_request","key":Uuid::from_u128(21)},"version":3,"data":{}}),
        );
        assert_eq!(view(&client)["state"], "rejected");
        receive(
            &mut client,
            json!({"type":"event","kind":"join_request_removed","entity":{"type":"join_request","key":Uuid::from_u128(20)},"version":4,"data":{}}),
        );
        assert_eq!(view(&client)["state"], "lobby");
        fixture(
            &mut client,
            actor,
            &[Uuid::from_u128(11), Uuid::from_u128(12)],
            true,
        );
        assert_eq!(view(&client)["state"], "member");
        assert_eq!(view(&client)["review"], true);
        assert_eq!(view(&client)["owner"], false);
        let generation = view(&client)["generation"].clone();
        fixture(&mut client, actor, &[Uuid::from_u128(12)], true);
        assert_eq!(view(&client)["ready"], true);
        assert_eq!(view(&client)["review"], false);
        assert_eq!(view(&client)["queue"], json!([]));
        assert_ne!(view(&client)["generation"], generation);
        client.send("private".into(), 0., 0.).unwrap();
        fixture(&mut client, actor, &[], false);
        assert_eq!(view(&client)["ready"], false);
        assert_eq!(view(&client)["channel"], "");
        assert_eq!(view(&client)["deliveries"], json!([]));
        assert!(
            client
                .pending
                .delivery_view_for(Uuid::from_u128(3))
                .is_empty()
        );
    }

    #[test]
    fn aborted_snapshot_gates_private_data_and_queued_writes() {
        let mut client = BrowserClient::new();
        let conversation = Uuid::now_v7();
        let frames = snapshot(&mut client, conversation, 1);
        let ClientMessage::History { request_id, .. } = frames[0] else {
            panic!("history expected")
        };
        receive(
            &mut client,
            json!({"type":"history_page","request_id":request_id,"messages":[message(conversation,1)],"has_more":false,"next_seq":null}),
        );
        let queued = client.send("private pending".into(), 0., 0.).unwrap();
        client.handed_off(&queued, 0., 0.);
        assert!(client.can_hand_off(&queued, 3599999., 3599999.));
        assert!(!client.can_hand_off(&queued, 3600000., 3600000.));
        let snap = Uuid::now_v7();
        receive(
            &mut client,
            json!({"type":"snapshot_begin","snapshot_id":snap,"account":{
                "account_id":Uuid::from_u128(99),"username":"ada","display_name":"Ada","is_instance_owner":false
            }}),
        );
        receive(
            &mut client,
            json!({"type":"snapshot_aborted","snapshot_id":snap}),
        );
        let view: Value = serde_json::from_str(&client.view()).unwrap();
        assert_eq!(view["synchronized"], false);
        assert_eq!(view["channel"], "");
        assert_eq!(view["messages"], json!([]));
        assert_eq!(view["deliveries"], json!([]));
        assert!(!client.can_hand_off(&queued, 100., 100.));
        assert!(client.action("leave", "", false).is_none());
        let replacement = Uuid::now_v7();
        receive(
            &mut client,
            json!({"type":"snapshot_begin","snapshot_id":replacement,"account":{
                "account_id":Uuid::from_u128(99),"username":"ada","display_name":"Ada","is_instance_owner":false
            }}),
        );
        receive(
            &mut client,
            json!({"type":"snapshot_end","snapshot_id":replacement,"chunk_count":0}),
        );
        assert!(client.caches.is_empty());
        assert!(
            client
                .pending
                .delivery_view_for(Uuid::from_u128(3))
                .is_empty()
        );
    }

    #[test]
    fn target_hierarchy_from_live_membership_and_typed_replies() {
        let actor = Uuid::from_u128(9);
        let owner_roles = [Uuid::from_u128(10), Uuid::from_u128(12)];
        let mod_roles = [Uuid::from_u128(11), Uuid::from_u128(12)];
        let mut client = BrowserClient::new();
        let (scope, target, _) = fixture(&mut client, actor, &mod_roles, true);
        receive(
            &mut client,
            json!({"type":"event","kind":"membership_upserted","entity":{"type":"membership","key":{"community_id":scope,"account_id":target}},
            "version":2,"data":{"community_id":scope,"account_id":target,"role_ids":mod_roles,"version":2}}),
        );
        assert!(
            client
                .action("remove", &target.to_string(), false)
                .is_none()
        );
        fixture(&mut client, actor, &owner_roles, true);
        for (kind, reply_type) in [
            ("mod", "member_roles_updated"),
            ("remove", "member_removed"),
            ("transfer", "ownership_transferred"),
        ] {
            let frame = client.action(kind, &target.to_string(), true).unwrap();
            let request: Value = serde_json::from_str(&frame).unwrap();
            client.handed_off(&frame, 0., 0.);
            let prior = serde_json::to_value(client.community_view()).unwrap();
            let reply = match kind {
                "mod" => {
                    json!({"type":reply_type,"request_id":request["request_id"],"membership":{"community_id":scope,"account_id":target,"role_ids":mod_roles,"version":2}})
                }
                "remove" => {
                    json!({"type":reply_type,"request_id":request["request_id"],"community_id":scope,"account_id":target})
                }
                _ => {
                    json!({"type":reply_type,"request_id":request["request_id"],"community_id":scope,"owner_account_id":target})
                }
            };
            receive(&mut client, reply);
            assert_eq!(
                serde_json::to_value(client.community_view()).unwrap(),
                prior
            );
            assert!(client.management.is_empty());
            assert_eq!(client.feedback, "Action completed");
        }
        // The new authoritative role assignment, not the transfer reply,
        // removes privileges from the former owner.
        fixture(&mut client, actor, &mod_roles, true);
        assert_eq!(
            serde_json::to_value(client.community_view()).unwrap()["owner"],
            false
        );
        assert!(
            client
                .action("transfer", &target.to_string(), false)
                .is_none()
        );
    }

    #[test]
    fn leave_reply_before_or_after_replacement() {
        let actor = Uuid::from_u128(9);
        for reply_first in [true, false] {
            let mut client = BrowserClient::new();
            let (scope, _, _) = fixture(&mut client, actor, &[Uuid::from_u128(12)], true);
            let frame = client.action("leave", "", false).unwrap();
            let request: Value = serde_json::from_str(&frame).unwrap();
            client.handed_off(&frame, 0., 0.);
            let reply = json!({"type":"community_left","request_id":request["request_id"],"community_id":scope});
            if reply_first {
                receive(&mut client, reply.clone());
            }
            fixture(&mut client, actor, &[], false);
            if !reply_first {
                receive(&mut client, reply);
            }
            let view: Value = serde_json::from_str(&client.view()).unwrap();
            assert_eq!(view["feedback"], "Action completed");
            assert_eq!(view["ready"], false);
            assert!(view.get("community").is_none());
        }
    }

    #[test]
    fn typed_management_and_retry() {
        let mut client = BrowserClient::new();
        let actor = Uuid::from_u128(9);
        let roles = [Uuid::from_u128(10), Uuid::from_u128(12)];
        let (scope, target, _) = fixture(&mut client, actor, &roles, true);
        let id = Uuid::now_v7();
        assert!(matches!(
            client.action_frame(id, "settings", "", false),
            Some(ClientMessage::UpdateCommunity {
                settings: Some(CommunitySettingsPatch {
                    approval_required: Some(false)
                }),
                ..
            })
        ));
        assert!(
            matches!(client.action_frame(id, "mod", &target.to_string(), true), Some(ClientMessage::SetMemberRoles {role_ids, ..}) if role_ids.contains(&Uuid::from_u128(11)) && role_ids.contains(&Uuid::from_u128(12)))
        );
        assert!(
            matches!(client.action_frame(id, "remove", &target.to_string(), false), Some(ClientMessage::RemoveMember {account_id,..}) if account_id == target)
        );
        assert!(
            matches!(client.action_frame(id, "transfer", &target.to_string(), false), Some(ClientMessage::TransferOwnership {target_account_id,..}) if target_account_id == target)
        );
        assert!(client.action_frame(id, "leave", "", false).is_none());
        assert!(
            client
                .action_frame(id, "remove", &actor.to_string(), false)
                .is_none()
        );
        let frame = client.action("settings", "", false).unwrap();
        let request: Value = serde_json::from_str(&frame).unwrap();
        client.handed_off(&frame, 0., 0.);
        client.disconnected();
        fixture(&mut client, actor, &roles, true);
        let mut retry = Vec::new();
        client.reconcile_management(clock(100., 100.), &mut retry, true);
        assert_eq!(encode(&retry[0]), frame);
        let status: Vec<ClientMessage> =
            serde_json::from_str(&client.tick(3600000., 3600000.)).unwrap();
        assert!(
            matches!(&status[0], ClientMessage::RequestStatus {request_ids,..} if request_ids == &vec![serde_json::from_value::<Uuid>(request["request_id"].clone()).unwrap()])
        );
        for status in ["forbidden", "not_found"] {
            receive(
                &mut client,
                json!({"type":"request_status","request_id":Uuid::now_v7(),"results":[{"request_id":request["request_id"],"status":status}]}),
            );
            assert_eq!(client.feedback, "Action outcome unknown");
            assert_eq!(client.management.len(), 1);
        }
        receive(
            &mut client,
            json!({"type":"community_updated","request_id":request["request_id"],"community":{"id":scope,"name":"Home","settings":{"approval_required":false},"version":2}}),
        );
        assert!(client.management.is_empty());
        // Reply is feedback; only accepted snapshot/event may change settings.
        assert_eq!(
            serde_json::to_value(client.community_view()).unwrap()["community"]["settings"]["approval_required"],
            true
        );
        receive(
            &mut client,
            json!({"type":"event","kind":"community_upserted","entity":{"type":"community","key":scope},"version":2,"data":{"id":scope,"name":"Home","settings":{"approval_required":false},"version":2}}),
        );
        assert_eq!(
            client.community_view().community.unwrap().settings["approval_required"],
            false
        );
        fixture(&mut client, actor, &[Uuid::from_u128(12)], true);
        assert!(matches!(
            client.action_frame(id, "leave", "", false),
            Some(ClientMessage::LeaveCommunity { .. })
        ));
        assert!(
            client
                .action_frame(id, "transfer", &target.to_string(), false)
                .is_none()
        );
    }

    #[test]
    fn history_projection_tracks_loading_exhaustion_and_retry() {
        let mut client = BrowserClient::new();
        let conversation = Uuid::now_v7();
        let frames = snapshot(&mut client, conversation, 6);
        let ClientMessage::History { request_id, .. } = frames[0] else {
            panic!("history")
        };
        assert_eq!(
            client.view_json()["active_conversation"]["history_loading"],
            true
        );
        receive(
            &mut client,
            json!({"type":"history_page","request_id":request_id,"messages":[message(conversation,4),message(conversation,5),message(conversation,6)],"has_more":true,"next_seq":4}),
        );
        assert_eq!(
            client.view_json()["active_conversation"]["history_exhausted"],
            false
        );
        let frame = client.load_older(&conversation.to_string()).unwrap();
        let ClientMessage::History {
            request_id,
            before_seq: Some(4),
            ..
        } = serde_json::from_str(&frame).unwrap()
        else {
            panic!("older history")
        };
        assert!(client.load_older(&conversation.to_string()).is_none());
        receive(
            &mut client,
            json!({"type":"error","request_id":request_id,"code":"rate_limited","message":"retry","retryable":true}),
        );
        assert_eq!(
            client.view_json()["active_conversation"]["history_error"],
            true
        );
        let retry = client.load_older(&conversation.to_string()).unwrap();
        let ClientMessage::History {
            request_id,
            before_seq: Some(4),
            ..
        } = serde_json::from_str(&retry).unwrap()
        else {
            panic!("retry")
        };
        receive(
            &mut client,
            json!({"type":"history_page","request_id":request_id,"messages":[message(conversation,1),message(conversation,2),message(conversation,3)],"has_more":false}),
        );
        let pane = &client.view_json()["active_conversation"];
        assert_eq!(pane["history_exhausted"], true);
        assert_eq!(pane["history_error"], false);
        assert_eq!(pane["messages"].as_array().unwrap().len(), 6);
        assert!(client.load_older(&conversation.to_string()).is_none());
    }

    #[test]
    fn browser_snapshot_reconnect_and_gap_recovery() {
        let mut client = BrowserClient::new();
        let conversation = Uuid::now_v7();
        assert!(
            matches!(serde_json::from_str::<ClientMessage>(&client.open("fresh".into())).unwrap(), ClientMessage::Hello { ticket, .. } if ticket == "fresh")
        );
        let frames = snapshot(&mut client, conversation, 2);
        let ClientMessage::History {
            request_id,
            after_seq: None,
            ..
        } = frames[0]
        else {
            panic!("expected latest history")
        };
        assert!(receive(&mut client, json!({"type":"history_page","request_id":request_id,"messages":[message(conversation,1),message(conversation,2)],"has_more":false,"next_seq":null})).is_empty());
        assert_eq!(client.caches[&conversation].cursor, 2);
        let pending = client.send("pending".into(), 100.0, 100.0).unwrap();
        client.handed_off(&pending, 100.0, 100.0);
        client.disconnected();
        let frames = snapshot(&mut client, conversation, 4);
        assert!(matches!(&frames[0], ClientMessage::SendMessage { .. }));
        let ClientMessage::History {
            request_id,
            after_seq: None,
            ..
        } = frames[1]
        else {
            panic!("expected gap recovery")
        };
        let frames = receive(
            &mut client,
            json!({"type":"history_page","request_id":request_id,"messages":[message(conversation,1),message(conversation,2),message(conversation,3)],"has_more":true,"next_seq":3}),
        );
        let ClientMessage::History {
            request_id,
            after_seq: Some(3),
            ..
        } = frames[0]
        else {
            panic!("expected second page")
        };
        receive(
            &mut client,
            json!({"type":"history_page","request_id":request_id,"messages":[message(conversation,4)],"has_more":false,"next_seq":null}),
        );
        assert_eq!(client.caches[&conversation].cursor, 4);
        let frames = receive(
            &mut client,
            json!({"type":"event","kind":"message_created","entity":{"type":"conversation","key":conversation},"data":message(conversation,6)}),
        );
        assert!(matches!(
            frames[0],
            ClientMessage::History {
                after_seq: Some(4),
                ..
            }
        ));
    }
}

#[cfg(test)]
mod multi_conversation_tests {
    use super::*;

    fn receive(client: &mut BrowserClient, value: Value) -> Vec<ClientMessage> {
        serde_json::from_str(&client.receive(&value.to_string(), 10., 10.)).unwrap()
    }

    #[test]
    fn private_navigation_waits_for_authorized_state_and_resolves_thread_conflict() {
        let mut client = BrowserClient::new();
        let actor = Uuid::now_v7();
        let parent = Uuid::now_v7();
        let other = Uuid::now_v7();
        let message = Uuid::now_v7();
        let thread = Uuid::now_v7();
        let snap = Uuid::now_v7();
        receive(
            &mut client,
            json!({"type":"welcome","version":2,"session_id":Uuid::now_v7(),"account_id":actor,"server":{"name":"test","version":"test"},"limits":{"max_frame_bytes":262144,"target_chunk_bytes":196608,"max_body_bytes":4096,"history_page_max":100,"group_dm_max_participants":3}}),
        );
        receive(
            &mut client,
            json!({"type":"snapshot_begin","snapshot_id":snap,"account":{"account_id":actor,"username":"ada","display_name":"Ada","is_instance_owner":false}}),
        );
        receive(
            &mut client,
            json!({"type":"snapshot_chunk","snapshot_id":snap,"index":0,
            "conversations":[{"id":parent,"kind":"dm","last_seq":1,"version":1}],
            "participants":[{"conversation_id":parent,"account_id":actor,"version":1}]}),
        );
        let frames = receive(
            &mut client,
            json!({"type":"snapshot_end","snapshot_id":snap,"chunk_count":1}),
        );
        let ClientMessage::History { request_id, .. } = frames[0] else {
            panic!("history")
        };
        receive(
            &mut client,
            json!({"type":"history_page","request_id":request_id,"messages":[{"message_id":message,"conversation_id":parent,"seq":1,"author_account_id":actor,"created_at":"now","body":"parent","version":1}],"has_more":false}),
        );
        assert_eq!(client.view_json()["group_dm_max_participants"], 3);
        let frame = client.command(&json!({"type":"create_thread","parent_conversation_id":parent,"parent_message_id":message,"name":"Topic"}).to_string(),0.,0.).unwrap();
        let request: Value = serde_json::from_str(&frame).unwrap();
        client.handed_off(&frame, 0., 0.);
        receive(
            &mut client,
            json!({"type":"error","request_id":request["request_id"],"code":"conflict","message":"exists"}),
        );
        assert!(client.active_thread.is_none());
        receive(
            &mut client,
            json!({"type":"event","kind":"conversation_upserted","entity":{"type":"conversation","key":thread},"version":2,"data":{"id":thread,"kind":"thread","parent_id":parent,"parent_message_id":message,"name":"Topic","last_seq":0,"version":2}}),
        );
        assert_eq!(client.active_thread, Some(thread));
        client.close_thread();
        let frame = client
            .command(
                &json!({"type":"create_dm","username":"other"}).to_string(),
                0.,
                0.,
            )
            .unwrap();
        let request: Value = serde_json::from_str(&frame).unwrap();
        let conversation = json!({"id":other,"kind":"dm","last_seq":0,"version":3});
        receive(
            &mut client,
            json!({"type":"dm_ready","request_id":request["request_id"],"conversation":conversation}),
        );
        assert_eq!(client.active_conversation, Some(parent));
        receive(
            &mut client,
            json!({"type":"event","kind":"conversation_upserted","entity":{"type":"conversation","key":other},"version":3,"data":conversation}),
        );
        assert_eq!(client.active_conversation, Some(parent));
        receive(
            &mut client,
            json!({"type":"event","kind":"participant_upserted","entity":{"type":"participant","key":{"conversation_id":other,"account_id":actor}},"version":4,"data":{"conversation_id":other,"account_id":actor,"version":4}}),
        );
        assert_eq!(client.active_conversation, Some(other));
        // Queued results may not steal navigation after explicit selection.
        let frame = client
            .command(
                &json!({"type":"create_dm","username":"other"}).to_string(),
                0.,
                0.,
            )
            .unwrap();
        let request: Value = serde_json::from_str(&frame).unwrap();
        client.select_conversation(&parent.to_string());
        receive(
            &mut client,
            json!({"type":"dm_ready","request_id":request["request_id"],"conversation":conversation}),
        );
        assert_eq!(client.active_conversation, Some(parent));
    }

    #[test]
    fn private_rate_limit_is_definite_and_thread_event_can_complete_before_reply() {
        let mut client = BrowserClient::new();
        let actor = Uuid::now_v7();
        let parent = Uuid::now_v7();
        let message = Uuid::now_v7();
        let thread = Uuid::now_v7();
        let snap = Uuid::now_v7();
        receive(
            &mut client,
            json!({"type":"snapshot_begin","snapshot_id":snap,"account":{"account_id":actor,"username":"ada","display_name":"Ada","is_instance_owner":false}}),
        );
        receive(
            &mut client,
            json!({"type":"snapshot_chunk","snapshot_id":snap,"index":0,"conversations":[{"id":parent,"kind":"dm","last_seq":1,"version":1}],"participants":[{"conversation_id":parent,"account_id":actor,"version":1}]}),
        );
        let frames = receive(
            &mut client,
            json!({"type":"snapshot_end","snapshot_id":snap,"chunk_count":1}),
        );
        let ClientMessage::History { request_id, .. } = frames[0] else {
            panic!("history")
        };
        receive(
            &mut client,
            json!({"type":"history_page","request_id":request_id,"messages":[{"message_id":message,"conversation_id":parent,"seq":1,"author_account_id":actor,"created_at":"now","body":"parent","version":1}],"has_more":false}),
        );
        let frame = client
            .command(
                &json!({"type":"create_dm","username":"missing"}).to_string(),
                0.,
                0.,
            )
            .unwrap();
        let request: Value = serde_json::from_str(&frame).unwrap();
        client.handed_off(&frame, 0., 0.);
        receive(
            &mut client,
            json!({"type":"error","request_id":request["request_id"],"code":"rate_limited","message":"retry","retryable":true,"retry_after_ms":3200}),
        );
        assert_eq!(client.view_json()["action_busy"], false);
        assert_eq!(
            client.view_json()["command_outcome"]["message"],
            "Too many username lookups. Try again in 4 seconds."
        );
        let frame=client.command(&json!({"type":"create_thread","parent_conversation_id":parent,"parent_message_id":message,"name":"Topic"}).to_string(),0.,0.).unwrap();
        let request: Value = serde_json::from_str(&frame).unwrap();
        client.handed_off(&frame, 0., 0.);
        receive(
            &mut client,
            json!({"type":"event","kind":"conversation_upserted","entity":{"type":"conversation","key":thread},"version":2,"data":{"id":thread,"kind":"thread","parent_id":parent,"parent_message_id":message,"name":"Topic","last_seq":0,"version":2}}),
        );
        assert_eq!(client.active_thread, Some(thread));
        assert_eq!(client.view_json()["action_busy"], false);
        receive(
            &mut client,
            json!({"type":"error","request_id":request["request_id"],"code":"conflict","message":"exists"}),
        );
        assert_eq!(client.active_thread, Some(thread));
        assert_eq!(client.view_json()["error"], "");
        let legacy: Limits=serde_json::from_value(json!({"max_frame_bytes":262144,"target_chunk_bytes":196608,"max_body_bytes":4096,"history_page_max":100})).unwrap();
        assert_eq!(legacy.group_dm_max_participants, 16);
    }

    #[test]
    fn dm_thread_navigation_and_lru_and_versioned_history() {
        let mut client = BrowserClient::new();
        let actor = Uuid::from_u128(1000);
        let peer = Uuid::from_u128(1001);
        let parent = Uuid::from_u128(1);
        let thread = Uuid::from_u128(100);
        let message_id = Uuid::now_v7();
        let mut conversations: Vec<_> = (1..=35).map(|i| json!({
            "id":Uuid::from_u128(i),"kind":"dm","version":1,"last_seq":if i == 1 {1} else {0}
        })).collect();
        conversations.push(json!({"id":thread,"kind":"thread","parent_id":parent,"parent_message_id":message_id,"name":"Topic","version":1,"last_seq":3}));
        let participants: Vec<_> = (1..=35).flat_map(|i| [actor, peer].map(|account| json!({"conversation_id":Uuid::from_u128(i),"account_id":account,"version":1}))).collect();
        let snap = Uuid::now_v7();
        receive(
            &mut client,
            json!({"type":"snapshot_begin","snapshot_id":snap,"account":{"account_id":actor,"username":"ada","display_name":"Ada","is_instance_owner":false}}),
        );
        receive(
            &mut client,
            json!({"type":"snapshot_chunk","snapshot_id":snap,"index":0,"conversations":conversations,"participants":participants,"users":[{"account_id":peer,"display_name":"Grace","version":1}]}),
        );
        let frames = receive(
            &mut client,
            json!({"type":"snapshot_end","snapshot_id":snap,"chunk_count":1}),
        );
        let ClientMessage::History { request_id, .. } = frames[0] else {
            panic!("history expected")
        };
        let original = json!({"message_id":message_id,"conversation_id":parent,"seq":1,"author_account_id":actor,"body":"before","created_at":"now","version":1});
        let mut edited = original.clone();
        edited["version"] = json!(2);
        edited["body"] = json!("after");
        edited["edited_at"] = json!("later");
        receive(
            &mut client,
            json!({"type":"event","kind":"message_updated","entity":{"type":"conversation","key":parent},"version":2,"data":edited}),
        );
        receive(
            &mut client,
            json!({"type":"history_page","request_id":request_id,"messages":[original.clone()],"has_more":false}),
        );
        let v = client.view_json();
        assert_eq!(v["state"], "lobby");
        assert_eq!(v["active_conversation"]["label"], "Grace");
        assert_eq!(v["active_conversation"]["messages"][0]["body"], "after");
        assert_eq!(
            v["active_conversation"]["messages"][0]["thread"]["reply_count"],
            3
        );
        assert!(client.open_thread(&thread.to_string()).is_some());
        assert_eq!(client.view_json()["active_thread"]["can_archive"], true);
        let main_send = client.send_to(&parent.to_string(), "main", 0., 0.).unwrap();
        let thread_send = client
            .send_to(&thread.to_string(), "thread", 0., 0.)
            .unwrap();
        assert!(client.can_hand_off(&main_send, 0., 0.));
        assert!(client.can_hand_off(&thread_send, 0., 0.));
        receive(
            &mut client,
            json!({"type":"event","kind":"message_deleted","entity":{"type":"conversation","key":parent},"version":3,"data":{"conversation_id":parent,"message_id":message_id,"seq":1,"version":3,"deleted_at":"later"}}),
        );
        receive(
            &mut client,
            json!({"type":"event","kind":"message_updated","entity":{"type":"conversation","key":parent},"version":2,"data":edited}),
        );
        let v = client.view_json();
        assert_eq!(v["active_conversation"]["messages"][0]["deleted"], true);
        assert_eq!(v["active_conversation"]["messages"][0]["body"], "");
        assert_eq!(v["active_thread"]["parent_message_preview"]["body"], "");
        assert_eq!(
            v["active_thread"]["parent_message_preview"]["deleted"],
            true
        );
        assert_eq!(
            v["active_conversation"]["messages"][0]["thread"]["id"],
            thread.to_string()
        );
        assert_eq!(
            v["active_conversation"]["pending"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(v["active_thread"]["pending"].as_array().unwrap().len(), 1);
        for i in 2..=35 {
            client.touch(Uuid::from_u128(i));
        }
        assert_eq!(client.caches.len(), 32);
        assert!(client.caches.contains_key(&parent));
        assert!(client.caches.contains_key(&thread));
        assert!(!client.caches.contains_key(&Uuid::from_u128(2)));
        client.select_conversation(&Uuid::from_u128(35).to_string());
        assert!(client.active_thread.is_none());
        assert!(client.can_hand_off(&thread_send, 0., 0.));
        receive(
            &mut client,
            json!({"type":"event","kind":"participant_removed","entity":{"type":"participant","key":{"conversation_id":parent,"account_id":actor}},"version":2,"data":{}}),
        );
        assert!(!client.can_hand_off(&main_send, 0., 0.));
        assert!(!client.can_hand_off(&thread_send, 0., 0.));
        assert!(client.pending.delivery_view_for(thread).is_empty());
        assert!(!client.caches.contains_key(&parent));
    }

    #[test]
    fn scoped_permissions_and_archived_message_controls() {
        let mut client = BrowserClient::new();
        let actor = Uuid::from_u128(1);
        let community = Uuid::from_u128(2);
        let role = Uuid::from_u128(3);
        let category = Uuid::from_u128(4);
        let channel = Uuid::from_u128(5);
        let grant = Uuid::from_u128(6);
        let snap = Uuid::now_v7();
        let thread = Uuid::from_u128(7);
        let id = Uuid::now_v7();
        receive(
            &mut client,
            json!({"type":"snapshot_begin","snapshot_id":snap,"account":{"account_id":actor,"username":"ada","display_name":"Ada","is_instance_owner":false}}),
        );
        receive(
            &mut client,
            json!({"type":"snapshot_chunk","snapshot_id":snap,"index":0,
                "communities":[{"id":community,"name":"Home","settings":{},"version":1}],
                "memberships":[{"community_id":community,"account_id":actor,"role_ids":[role],"version":1}],
                "roles":[{"id":role,"community_id":community,"name":"User","system_kind":"user","permissions":["view_channel","send_messages"],"version":1}],
                "categories":[{"id":category,"community_id":community,"name":"Private","position":0,"access_mode":"scoped","version":1}],
                "conversations":[{"id":channel,"kind":"channel","community_id":community,"category_id":category,"name":"Read only","last_seq":1,"version":1},{"id":thread,"kind":"thread","community_id":community,"parent_id":channel,"parent_message_id":Uuid::from_u128(8),"created_by_account_id":actor,"name":"Topic","last_seq":1,"version":1}],
                "role_scopes":[{"id":grant,"community_id":community,"role_id":role,"scope_type":"category","scope_id":category,"permissions":["view_channel","manage_channels"],"version":1}]
            }),
        );
        let frames = receive(
            &mut client,
            json!({"type":"snapshot_end","snapshot_id":snap,"chunk_count":1}),
        );
        let ClientMessage::History { request_id, .. } = frames[0] else {
            panic!("history expected")
        };
        receive(
            &mut client,
            json!({"type":"history_page","request_id":request_id,"messages":[{"message_id":id,"conversation_id":channel,"seq":1,"author_account_id":actor,"body":"hello","created_at":"now","version":1}],"has_more":false}),
        );
        let view = client.view_json();
        assert_eq!(view["can_manage_channels"], false);
        assert_eq!(view["categories"][0]["can_manage"], true);
        assert_eq!(view["active_conversation"]["can_manage"], true);
        assert_eq!(
            view["active_conversation"]["scope_permissions"],
            json!(["manage_channels", "view_channel"])
        );
        assert_eq!(
            view["categories"][0]["scope_permissions"],
            json!(["manage_channels", "view_channel"])
        );
        assert!(client.open_thread(&thread.to_string()).is_some());
        assert_eq!(client.view_json()["active_thread"]["can_archive"], true);
        assert!(client.command_allowed(&ClientMessage::ArchiveThread {
            request_id: Uuid::now_v7(),
            conversation_id: thread,
            archived: true
        }));
        assert!(!client.command_allowed(&ClientMessage::CreateChannel {
            request_id: Uuid::now_v7(),
            community_id: community,
            name: "Denied".into(),
            category_id: Some(category),
            position: None,
            access_mode: None
        }));
        client.close_thread();
        assert_eq!(view["active_conversation"]["can_send"], false);
        assert_eq!(view["active_conversation"]["messages"][0]["can_edit"], true);
        assert_eq!(
            view["active_conversation"]["messages"][0]["can_start_thread"],
            false
        );
        assert!(client.send_to(&channel.to_string(), "no", 0., 0.).is_none());
        receive(
            &mut client,
            json!({"type":"event","kind":"role_scope_upserted","entity":{"type":"role_scope","key":grant},"version":2,"data":{"id":grant,"community_id":community,"role_id":role,"scope_type":"category","scope_id":category,"permissions":["view_channel","send_messages","moderate_messages"],"version":2}}),
        );
        let view = client.view_json();
        assert_eq!(view["active_conversation"]["can_send"], true);
        assert_eq!(view["active_conversation"]["can_moderate"], true);
        assert_eq!(
            view["active_conversation"]["messages"][0]["can_start_thread"],
            true
        );
        receive(
            &mut client,
            json!({"type":"event","kind":"conversation_upserted","entity":{"type":"conversation","key":channel},"version":2,"data":{"id":channel,"kind":"channel","community_id":community,"category_id":category,"name":"Read only","last_seq":1,"archived_at":"now","version":2}}),
        );
        let view = client.view_json();
        assert_eq!(view["active_conversation"]["can_send"], false);
        assert_eq!(
            view["active_conversation"]["messages"][0]["can_edit"],
            false
        );
        assert_eq!(
            view["active_conversation"]["messages"][0]["can_delete"],
            true
        );
        receive(
            &mut client,
            json!({"type":"event","kind":"role_scope_removed","entity":{"type":"role_scope","key":grant},"version":3,"data":{}}),
        );
        assert!(client.view_json()["active_conversation"].is_null());
        assert!(client.caches.is_empty());
    }

    #[test]
    fn generalized_command_replays_and_reconciles_status() {
        let mut client = BrowserClient::new();
        let actor = Uuid::now_v7();
        let snap = Uuid::now_v7();
        let account = json!({"account_id":actor,"username":"ada","display_name":"Ada","is_instance_owner":false});
        receive(
            &mut client,
            json!({"type":"snapshot_begin","snapshot_id":snap,"account":account}),
        );
        receive(
            &mut client,
            json!({"type":"snapshot_end","snapshot_id":snap,"chunk_count":0}),
        );
        let payload = json!({"type":"create_dm","username":"grace"});
        let frame = client.command(&payload.to_string(), 0., 0.).unwrap();
        let request: Value = serde_json::from_str(&frame).unwrap();
        assert!(client.can_hand_off(&frame, 0., 0.));
        client.handed_off(&frame, 0., 0.);
        client.disconnected();
        let snap = Uuid::now_v7();
        receive(
            &mut client,
            json!({"type":"snapshot_begin","snapshot_id":snap,"account":account}),
        );
        let replay = receive(
            &mut client,
            json!({"type":"snapshot_end","snapshot_id":snap,"chunk_count":0}),
        );
        assert_eq!(encode(&replay[0]), frame);
        let status: Vec<ClientMessage> =
            serde_json::from_str(&client.tick(3600000., 3600000.)).unwrap();
        assert!(
            matches!(&status[0],ClientMessage::RequestStatus { request_ids, .. } if request_ids[0].to_string() == request["request_id"])
        );
        receive(
            &mut client,
            json!({"type":"request_status","request_id":Uuid::now_v7(),"results":[{"request_id":request["request_id"],"status":"completed","response":{"type":"dm_ready","request_id":request["request_id"],"conversation":{"id":Uuid::now_v7(),"kind":"dm","last_seq":0,"version":1}}}]}),
        );
        assert!(client.management.is_empty());
        assert_eq!(client.feedback, "Action completed");
    }

    #[test]
    fn deletion_before_history_is_a_tombstone() {
        let mut cache = ConversationCache::default();
        let id = Uuid::now_v7();
        cache.delete(id, 1, 10, "deleted".into());
        let message: Message = serde_json::from_value(json!({"message_id":id,"conversation_id":Uuid::now_v7(),"seq":1,"author_account_id":Uuid::now_v7(),"body":"stale","created_at":"now","version":2})).unwrap();
        cache.merge(message);
        assert_eq!(cache.messages[&1].version, 10);
        assert!(cache.messages[&1].body.is_empty());
    }
}
