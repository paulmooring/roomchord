use super::*;
use std::collections::BTreeMap;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;

#[derive(Default)]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub struct BrowserClient {
    reducer: SnapshotReducer,
    pending: PendingRequests,
    conversation: Option<Uuid>,
    messages: BTreeMap<i64, Message>,
    cursor: i64,
    history: Option<Uuid>,
    latest: bool,
    ready: bool,
    synchronized: bool,
    generation: u32,
    management: BTreeMap<Uuid, Mutation>,
    feedback: String,
    reconnect: bool,
    session_lost: bool,
    error: String,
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
                name: "roomchord web".into(),
                version: env!("CARGO_PKG_VERSION").into(),
            },
        })
    }

    pub fn disconnected(&mut self) {
        self.reducer.disconnected();
        self.invalidate();
    }

    pub fn send(&mut self, body: String, elapsed: f64, wall: f64) -> Option<String> {
        let target = self.conversation.filter(|_| self.ready)?;
        let id = self.pending.queue(target, body)?;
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
                return self.ready
                    && self.conversation == Some(conversation_id)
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
                return self.ready
                    && self.conversation == Some(conversation_id)
                    && self.history == Some(request_id);
            }
            ClientMessage::RequestStatus { .. } => return self.synchronized,
            ClientMessage::Ping { .. } | ClientMessage::Resnapshot { .. } => return true,
            ClientMessage::UpdateCommunity { request_id, .. }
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
            !action.unknown
                && action.first.is_none_or(|first| !first.expired(now))
                && self
                    .action_frame(id, &action.kind, &action.target, action.enabled)
                    .is_some_and(|current| encode(&current) == frame)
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
        let expired = self.pending.tick(clock(elapsed, wall));
        let mut frames: Vec<_> = if self.ready {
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
        serde_json::to_string(&frames).unwrap()
    }

    pub fn send_again(&mut self, id: &str, elapsed: f64, wall: f64) -> Option<String> {
        if !self.ready {
            return None;
        }
        let previous = Uuid::parse_str(id).ok()?;
        if self.pending.target(previous) != self.conversation {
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
        if self.management.values().any(|action| !action.unknown) {
            return None;
        }
        let encoded = encode(&frame);
        self.management.insert(
            id,
            Mutation {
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
        Some(encoded)
    }

    pub fn view(&self) -> String {
        let users: BTreeMap<Uuid, &str> = self
            .reducer
            .state
            .entities()
            .filter_map(|(kind, value)| {
                (kind == "user")
                    .then(|| {
                        Some((
                            serde_json::from_value(value["account_id"].clone()).ok()?,
                            value["display_name"].as_str()?,
                        ))
                    })
                    .flatten()
            })
            .collect();
        let messages: Vec<_> = self.messages.values().filter(|_| self.ready).map(|message| serde_json::json!({
            "id": message.message_id, "author": users.get(&message.author_account_id).copied().unwrap_or("Unknown"), "body": message.body
        })).collect();
        let mut view = serde_json::to_value(self.community_view()).unwrap();
        let chat = serde_json::json!({
            "channel": self.conversation.filter(|_| self.ready).and_then(|id| self.reducer.state.entities().find_map(|(kind, item)| {
                (kind == "conversation" && item["id"] == id.to_string()).then(|| item["name"].as_str()).flatten()
            })).unwrap_or(""),
            "messages": messages, "ready": self.ready, "conversation_id": self.conversation.filter(|_| self.ready),
            "error": self.error, "deliveries": if self.ready { self.pending.delivery_view() } else { vec![] },
            "synchronized": self.synchronized, "generation": self.generation,
            "feedback": if self.synchronized { &self.feedback } else { "" },
            "action_busy": self.management.values().any(|action| !action.unknown)
        });
        view.as_object_mut()
            .unwrap()
            .extend(chat.as_object().unwrap().clone());
        view.to_string()
    }
}

fn clock(elapsed: f64, wall: f64) -> RetryClock {
    RetryClock {
        elapsed_ms: elapsed as u64,
        wall_ms: wall as u64,
    }
}

impl BrowserClient {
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
        self.pending.receive(&message);
        self.mutation_reply(&message);
        let completed = matches!(message, ServerMessage::SnapshotEnd { .. });
        match &message {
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
            } if self.history == Some(*request_id) => {
                self.history = None;
                if messages.is_empty()
                    && self
                        .reducer
                        .state
                        .last_seq(self.conversation.ok_or(SnapshotError)?)
                        .is_some_and(|last| last > self.cursor)
                {
                    return Err(SnapshotError);
                }
                let latest = self.latest;
                if latest {
                    self.cursor = messages.first().map_or(0, |message| message.seq - 1);
                    self.latest = false;
                }
                for message in messages {
                    if Some(message.conversation_id) != self.conversation {
                        return Err(SnapshotError);
                    }
                    self.messages.insert(message.seq, message.clone());
                }
                while self.messages.contains_key(&(self.cursor + 1)) {
                    self.cursor += 1;
                }
                // The history response can contain commits newer than the
                // snapshot watermark. A lookahead proves at least one more.
                self.reducer.state.observe_seq(
                    self.conversation.ok_or(SnapshotError)?,
                    self.cursor + i64::from(*has_more && !latest),
                );
                if self
                    .messages
                    .keys()
                    .next_back()
                    .is_some_and(|seq| *seq > self.cursor)
                {
                    return Err(SnapshotError);
                }
            }
            ServerMessage::Event {
                kind: EventKind::MessageCreated,
                data: Some(data),
                ..
            } if self.ready => {
                let message: Message =
                    serde_json::from_value(data.clone()).map_err(|_| SnapshotError)?;
                if Some(message.conversation_id) == self.conversation
                    && message.seq == self.cursor + 1
                    && !self.latest
                {
                    self.cursor = message.seq;
                    self.messages.insert(message.seq, message);
                }
            }
            ServerMessage::Error { request_id, error } => {
                self.error = format!("{:?}", error.code);
                if matches!(
                    error.code,
                    ErrorCode::SessionRevoked | ErrorCode::SessionExpired
                ) {
                    self.session_lost = true;
                    return Err(SnapshotError);
                }
                if request_id.is_none() || *request_id == self.history {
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
                self.messages.clear();
                self.conversation = None;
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
            let previous = self.conversation;
            let community = next_view
                .community
                .as_ref()
                .map(|community| community.id.to_string());
            self.conversation = community.as_deref().and_then(|id| {
                self.reducer.state.entities().find_map(|(kind, value)| {
                    (kind == "conversation"
                        && value["kind"] == "channel"
                        && value["community_id"].as_str() == Some(id))
                    .then(|| serde_json::from_value(value["id"].clone()).ok())
                    .flatten()
                })
            });
            let last = self
                .conversation
                .and_then(|id| self.reducer.state.last_seq(id))
                .unwrap_or(0);
            if previous != self.conversation
                || (completed && (last < self.cursor || last - self.cursor > 500))
            {
                self.messages.clear();
                self.cursor = 0;
                self.latest = true;
            }
            self.ready = self.conversation.is_some();
            self.pending.retain_target(self.conversation);
            if previous != self.conversation {
                self.generation = self.generation.wrapping_add(1);
                self.history = None;
            }
            if completed {
                self.error.clear();
                outbound.extend(self.pending.reconnect(now));
            }
            self.reconcile_management(now, outbound, completed);
        }
        if self.ready
            && self.history.is_none()
            && let Some(conversation) = self.conversation
            && let Some(last) = self.reducer.state.last_seq(conversation)
            && last > self.cursor
        {
            let request_id = Uuid::now_v7();
            self.history = Some(request_id);
            outbound.push(ClientMessage::History {
                request_id,
                conversation_id: conversation,
                before_seq: None,
                after_seq: (!self.latest).then_some(self.cursor),
                limit: HISTORY_PAGE_MAX,
            });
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
        self.synchronized = false;
        self.ready = false;
        self.generation = self.generation.wrapping_add(1);
        self.history = None;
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
        let permit = |permission: &str| {
            known(own)
                && roles.iter().any(|r| {
                    own.role_ids.contains(&r.id)
                        && r.permissions
                            .as_array()
                            .is_some_and(|p| p.iter().any(|v| v.as_str() == Some(permission)))
                })
        };
        let reviewer = permit("approve_members");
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
                    toggle_mod: owner && permit("manage_roles") && target && mod_id.is_some(),
                    remove: target
                        && permit("remove_members")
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
        view.settings = owner && permit("manage_community");
        view.leave = known(own) && owner_id.is_some() && !owner;
        view.invite = permit("create_invite");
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

    fn reconcile_management(
        &mut self,
        now: RetryClock,
        outbound: &mut Vec<ClientMessage>,
        retry: bool,
    ) {
        let ids: Vec<_> = self.management.keys().copied().collect();
        for id in ids {
            let action = &self.management[&id];
            let valid = !action.unknown
                && self
                    .action_frame(id, &action.kind, &action.target, action.enabled)
                    .is_some_and(|frame| encode(&frame) == action.frame);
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
                if expired && (retry || !action.status_requested) {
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

    fn mutation_reply(&mut self, message: &ServerMessage) {
        let (id, kind) = match message {
            ServerMessage::CommunityUpdated { request_id, .. } => (request_id, "settings"),
            ServerMessage::MemberRolesUpdated { request_id, .. } => (request_id, "mod"),
            ServerMessage::MemberRemoved { request_id, .. } => (request_id, "remove"),
            ServerMessage::CommunityLeft { request_id, .. } => (request_id, "leave"),
            ServerMessage::OwnershipTransferred { request_id, .. } => (request_id, "transfer"),
            ServerMessage::Error {
                request_id: Some(id),
                error,
            } => {
                if let Some(action) = self.management.get_mut(id) {
                    if error.retryable
                        || ((action.unknown || action.attempts > 1)
                            && error.code == ErrorCode::Forbidden)
                    {
                        action.unknown = true;
                        self.feedback = "Action outcome unknown".into();
                    } else {
                        self.management.remove(id);
                        self.feedback = format!("Action failed: {:?}", error.code);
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
            self.management.remove(id);
            self.feedback = "Action completed".into();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
                    {"id":Uuid::from_u128(12),"community_id":scope,"name":"User","system_kind":"user","permissions":["create_invite"],"version":1}],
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
        assert!(client.pending.delivery_view().is_empty());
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
        assert!(client.messages.is_empty());
        assert!(client.pending.delivery_view().is_empty());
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
        assert_eq!(client.cursor, 2);
        let pending = client.send("pending".into(), 100.0, 100.0).unwrap();
        client.handed_off(&pending, 100.0, 100.0);
        client.disconnected();
        let frames = snapshot(&mut client, conversation, 4);
        assert!(matches!(&frames[0], ClientMessage::SendMessage { .. }));
        let ClientMessage::History {
            request_id,
            after_seq: Some(2),
            ..
        } = frames[1]
        else {
            panic!("expected gap recovery")
        };
        let frames = receive(
            &mut client,
            json!({"type":"history_page","request_id":request_id,"messages":[message(conversation,3)],"has_more":true,"next_seq":3}),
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
        assert_eq!(client.cursor, 4);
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
