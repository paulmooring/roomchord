//! Version 2 application protocol, independent of transport framing.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

pub const VERSION: u32 = 2;
pub const MAX_FRAME_BYTES: usize = 256 * 1024;
pub const TARGET_CHUNK_BYTES: usize = 192 * 1024;
pub const HISTORY_PAGE_MAX: usize = 100;
pub const MAX_BODY_BYTES: usize = super::MAX_BODY_BYTES;
pub const HELLO_TIMEOUT_SECS: u64 = 10;
pub const DEFAULT_GROUP_DM_MAX_PARTICIPANTS: usize = 16;
fn is_false(value: &bool) -> bool {
    !*value
}
fn default_group_dm_limit() -> usize {
    DEFAULT_GROUP_DM_MAX_PARTICIPANTS
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Limits {
    pub max_frame_bytes: usize,
    pub target_chunk_bytes: usize,
    pub max_body_bytes: usize,
    pub history_page_max: usize,
    #[serde(default = "default_group_dm_limit")]
    pub group_dm_max_participants: usize,
    #[serde(default)]
    pub link_previews: bool,
    #[serde(default)]
    pub giphy_enabled: bool,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_frame_bytes: MAX_FRAME_BYTES,
            target_chunk_bytes: TARGET_CHUNK_BYTES,
            max_body_bytes: MAX_BODY_BYTES,
            history_page_max: HISTORY_PAGE_MAX,
            group_dm_max_participants: DEFAULT_GROUP_DM_MAX_PARTICIPANTS,
            link_previews: false,
            giphy_enabled: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Peer {
    pub name: String,
    pub version: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CommunitySettingsPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval_required: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Patch<T> {
    #[default]
    Absent,
    Null,
    Value(T),
}

impl<T> Patch<T> {
    pub fn is_absent(&self) -> bool {
        matches!(self, Self::Absent)
    }
}

impl<T: Serialize> Serialize for Patch<T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Value(value) => value.serialize(serializer),
            Self::Null | Self::Absent => serializer.serialize_none(),
        }
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Patch<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match Option::<T>::deserialize(deserializer)? {
            Some(value) => Self::Value(value),
            None => Self::Null,
        })
    }
}

impl<T> From<Patch<T>> for Option<Option<T>> {
    fn from(patch: Patch<T>) -> Self {
        match patch {
            Patch::Absent => None,
            Patch::Null => Some(None),
            Patch::Value(value) => Some(Some(value)),
        }
    }
}

fn deserialize_nullable_patch<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Patch::deserialize(deserializer).map(Into::into)
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    Hello {
        versions: Vec<u32>,
        ticket: String,
        client: Peer,
    },
    History {
        request_id: Uuid,
        conversation_id: Uuid,
        before_seq: Option<i64>,
        after_seq: Option<i64>,
        limit: usize,
    },
    LocateMessage {
        request_id: Uuid,
        conversation_id: Uuid,
        message_id: Uuid,
    },
    SearchMessages {
        request_id: Uuid,
        query: String,
        include_private: bool,
        before: Option<Uuid>,
    },
    SendMessage {
        request_id: Uuid,
        conversation_id: Uuid,
        body: String,
    },
    MarkRead {
        request_id: Uuid,
        conversation_id: Uuid,
        read_seq: i64,
    },
    UpdateCommunity {
        request_id: Uuid,
        community_id: Uuid,
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        settings: Option<CommunitySettingsPatch>,
    },
    SetMemberRoles {
        request_id: Uuid,
        community_id: Uuid,
        account_id: Uuid,
        role_ids: Vec<Uuid>,
    },
    RemoveMember {
        request_id: Uuid,
        community_id: Uuid,
        account_id: Uuid,
    },
    LeaveCommunity {
        request_id: Uuid,
        community_id: Uuid,
    },
    TransferOwnership {
        request_id: Uuid,
        community_id: Uuid,
        target_account_id: Uuid,
    },
    Resnapshot {
        request_id: Uuid,
    },
    RequestStatus {
        request_id: Uuid,
        request_ids: Vec<Uuid>,
    },
    Ping {
        request_id: Uuid,
    },
    CreateCategory {
        request_id: Uuid,
        community_id: Uuid,
        name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        position: Option<i64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        access_mode: Option<String>,
    },
    UpdateCategory {
        request_id: Uuid,
        category_id: Uuid,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_nullable_patch"
        )]
        name: Option<Option<String>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        position: Option<i64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        access_mode: Option<String>,
    },
    DeleteCategory {
        request_id: Uuid,
        category_id: Uuid,
    },
    CreateChannel {
        request_id: Uuid,
        community_id: Uuid,
        name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        category_id: Option<Uuid>,
        #[serde(skip_serializing_if = "Option::is_none")]
        position: Option<i64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        access_mode: Option<String>,
    },
    UpdateChannel {
        request_id: Uuid,
        conversation_id: Uuid,
        #[serde(skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_nullable_patch"
        )]
        category_id: Option<Option<Uuid>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        position: Option<i64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        access_mode: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        archived: Option<bool>,
    },
    DeleteChannel {
        request_id: Uuid,
        conversation_id: Uuid,
    },
    SetRoleScope {
        request_id: Uuid,
        community_id: Uuid,
        role_id: Uuid,
        scope_type: String,
        scope_id: Uuid,
        permissions: Vec<String>,
    },
    #[serde(deserialize_with = "deserialize_create_dm")]
    CreateDm {
        request_id: Uuid,
        #[serde(skip_serializing_if = "Option::is_none")]
        target_account_id: Option<Uuid>,
        #[serde(skip_serializing_if = "Option::is_none")]
        username: Option<String>,
    },
    CreateGroupDm {
        request_id: Uuid,
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        members: Vec<GroupDmMember>,
    },
    UpdateGroupDm {
        request_id: Uuid,
        conversation_id: Uuid,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_nullable_patch"
        )]
        name: Option<Option<String>>,
    },
    AddGroupDmMember {
        request_id: Uuid,
        conversation_id: Uuid,
        #[serde(skip_serializing_if = "Option::is_none")]
        account_id: Option<Uuid>,
        #[serde(skip_serializing_if = "Option::is_none")]
        username: Option<String>,
    },
    LeaveGroupDm {
        request_id: Uuid,
        conversation_id: Uuid,
    },
    CreateThread {
        request_id: Uuid,
        parent_conversation_id: Uuid,
        parent_message_id: Uuid,
        name: String,
    },
    ArchiveThread {
        request_id: Uuid,
        conversation_id: Uuid,
        archived: bool,
    },
    SetReaction {
        request_id: Uuid,
        conversation_id: Uuid,
        message_id: Uuid,
        emoji: String,
        enabled: bool,
    },
    SetPin {
        request_id: Uuid,
        conversation_id: Uuid,
        message_id: Uuid,
        enabled: bool,
    },
    LinkPreview {
        request_id: Uuid,
        conversation_id: Uuid,
        message_id: Uuid,
    },
    SearchGifs {
        request_id: Uuid,
        query: String,
    },
    MentionCandidates {
        request_id: Uuid,
        conversation_id: Uuid,
        query: String,
    },
    ListPins {
        request_id: Uuid,
        conversation_id: Uuid,
    },
    EditMessage {
        request_id: Uuid,
        conversation_id: Uuid,
        message_id: Uuid,
        body: String,
    },
    DeleteMessage {
        request_id: Uuid,
        conversation_id: Uuid,
        message_id: Uuid,
    },
}

fn deserialize_create_dm<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<(Uuid, Option<Uuid>, Option<String>), D::Error> {
    #[derive(Deserialize)]
    struct Fields {
        request_id: Uuid,
        target_account_id: Option<Uuid>,
        username: Option<String>,
    }
    let fields = Fields::deserialize(deserializer)?;
    let target = AccountTarget {
        account_id: fields.target_account_id,
        username: fields.username,
    };
    if !target.is_valid() {
        return Err(serde::de::Error::custom("expected exactly one DM target"));
    }
    Ok((fields.request_id, target.account_id, target.username))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountTarget {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
}

impl AccountTarget {
    pub fn is_valid(&self) -> bool {
        self.account_id.is_some() ^ self.username.is_some()
    }
}

pub type GroupDmMember = AccountTarget;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    UnsupportedVersion,
    InvalidTicket,
    SessionRevoked,
    SessionExpired,
    NotReady,
    BadRequest,
    MessageTooLarge,
    NotFound,
    Forbidden,
    IdempotencyConflict,
    Conflict,
    RateLimited,
    Internal,
    SlowConsumer,
    InvalidCredentials,
    AmbiguousCredentials,
    ServerBusy,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProtocolError {
    pub code: ErrorCode,
    pub message: String,
    #[serde(default)]
    pub retryable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after_ms: Option<u64>,
}

impl ProtocolError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            retryable: matches!(
                code,
                ErrorCode::Internal | ErrorCode::RateLimited | ErrorCode::ServerBusy
            ),
            retry_after_ms: None,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Account {
    pub account_id: Uuid,
    pub username: String,
    pub display_name: String,
    pub is_instance_owner: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Message {
    pub message_id: Uuid,
    pub conversation_id: Uuid,
    pub seq: i64,
    pub author_account_id: Uuid,
    #[serde(default)]
    pub body: String,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_at: Option<String>,
    #[serde(default)]
    pub version: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_display_name: Option<String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub reactions: std::collections::BTreeMap<String, Vec<Uuid>>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub pinned: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Category {
    pub id: Uuid,
    pub community_id: Uuid,
    pub name: String,
    pub position: i64,
    pub access_mode: String,
    pub version: i64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Community {
    pub id: Uuid,
    pub name: String,
    pub settings: Value,
    pub version: i64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinkMetadata {
    pub url: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gif_base64: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct GifMatch {
    pub title: String,
    pub url: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct MentionCandidate {
    pub account_id: Uuid,
    pub username: String,
    pub display_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchMatch {
    pub message_id: Uuid,
    pub conversation_id: Uuid,
    pub parent_id: Option<Uuid>,
    pub label: String,
    pub seq: i64,
    #[serde(default)]
    pub version: i64,
    pub author: String,
    pub created_at: String,
    pub snippet: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Conversation {
    pub id: Uuid,
    pub kind: String,
    pub community_id: Option<Uuid>,
    pub parent_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_message_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by_account_id: Option<Uuid>,
    #[serde(default)]
    pub position: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub access_mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<String>,
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub version: i64,
    pub last_seq: i64,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct Participant {
    pub conversation_id: Uuid,
    pub account_id: Uuid,
    pub version: i64,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct Membership {
    pub community_id: Uuid,
    pub account_id: Uuid,
    pub role_ids: Vec<Uuid>,
    pub version: i64,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct Role {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_kind: Option<String>,
    pub id: Uuid,
    pub community_id: Uuid,
    pub name: String,
    pub permissions: Value,
    pub version: i64,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct RoleScope {
    pub id: Uuid,
    pub community_id: Uuid,
    pub role_id: Uuid,
    pub scope_type: String,
    pub scope_id: Uuid,
    pub permissions: Vec<String>,
    pub version: i64,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct JoinRequest {
    pub id: Uuid,
    pub community_id: Uuid,
    pub account_id: Uuid,
    pub username: String,
    pub display_name: String,
    pub status: String,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_at: Option<String>,
    pub version: i64,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct ReadState {
    pub conversation_id: Uuid,
    pub read_seq: i64,
    pub version: i64,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct User {
    pub account_id: Uuid,
    pub display_name: String,
    pub version: i64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct SnapshotLists {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub categories: Vec<Category>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub communities: Vec<Community>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conversations: Vec<Conversation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub participants: Vec<Participant>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub memberships: Vec<Membership>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roles: Vec<Role>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub role_scopes: Vec<RoleScope>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub join_requests: Vec<JoinRequest>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read_states: Vec<ReadState>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub users: Vec<User>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    MessageCreated,
    MessageMentioned,
    MessageUpdated,
    MessageDeleted,
    CategoryUpserted,
    CategoryRemoved,
    CommunityUpserted,
    ConversationUpserted,
    ConversationRemoved,
    ParticipantUpserted,
    ParticipantRemoved,
    MembershipUpserted,
    MembershipRemoved,
    RoleUpserted,
    RoleRemoved,
    RoleScopeUpserted,
    RoleScopeRemoved,
    JoinRequestUpserted,
    JoinRequestRemoved,
    ReadStateUpserted,
    UserUpserted,
    UserRemoved,
    ResyncRequired,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Entity {
    #[serde(rename = "type")]
    pub kind: String,
    pub key: Value,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestStatus {
    Completed,
    NotFound,
    Forbidden,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct StatusResult {
    pub request_id: Uuid,
    pub status: RequestStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response: Option<Box<ServerMessage>>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    Welcome {
        version: u32,
        session_id: Uuid,
        account_id: Uuid,
        server: Peer,
        limits: Limits,
    },
    Error {
        #[serde(skip_serializing_if = "Option::is_none")]
        request_id: Option<Uuid>,
        #[serde(flatten)]
        error: ProtocolError,
    },
    LinkPreview {
        request_id: Uuid,
        conversation_id: Uuid,
        message_id: Uuid,
        version: i64,
        preview: Option<LinkMetadata>,
    },
    GifResults {
        request_id: Uuid,
        query: String,
        enabled: bool,
        gifs: Vec<GifMatch>,
    },
    MentionCandidates {
        request_id: Uuid,
        conversation_id: Uuid,
        query: String,
        users: Vec<MentionCandidate>,
    },
    PinsListed {
        request_id: Uuid,
        conversation_id: Uuid,
        matches: Vec<SearchMatch>,
    },
    MessageRichUpdated {
        request_id: Uuid,
        message: Message,
    },
    LocatedMessage {
        request_id: Uuid,
        conversation_id: Uuid,
        message_id: Uuid,
        messages: Vec<Message>,
    },
    SearchResults {
        request_id: Uuid,
        matches: Vec<SearchMatch>,
        next: Option<Uuid>,
    },
    HistoryPage {
        request_id: Uuid,
        messages: Vec<Message>,
        has_more: bool,
        next_seq: Option<i64>,
    },
    Ack {
        request_id: Uuid,
        message_id: Uuid,
        seq: i64,
    },
    ReadStateUpdated {
        request_id: Uuid,
        conversation_id: Uuid,
        read_seq: i64,
        version: i64,
    },
    CommunityUpdated {
        request_id: Uuid,
        community: Community,
    },
    MemberRolesUpdated {
        request_id: Uuid,
        membership: Membership,
    },
    MemberRemoved {
        request_id: Uuid,
        community_id: Uuid,
        account_id: Uuid,
    },
    CommunityLeft {
        request_id: Uuid,
        community_id: Uuid,
    },
    OwnershipTransferred {
        request_id: Uuid,
        community_id: Uuid,
        owner_account_id: Uuid,
    },
    ResnapshotStarted {
        request_id: Uuid,
    },
    RequestStatus {
        request_id: Uuid,
        results: Vec<StatusResult>,
    },
    Pong {
        request_id: Uuid,
    },
    CategoryCreated {
        request_id: Uuid,
        category: Category,
    },
    CategoryUpdated {
        request_id: Uuid,
        category: Category,
    },
    CategoryDeleted {
        request_id: Uuid,
        category_id: Uuid,
    },
    ChannelCreated {
        request_id: Uuid,
        conversation: Conversation,
    },
    ChannelUpdated {
        request_id: Uuid,
        conversation: Conversation,
    },
    ChannelDeleted {
        request_id: Uuid,
        conversation_id: Uuid,
    },
    RoleScopeUpdated {
        request_id: Uuid,
        role_scope: RoleScope,
    },
    DmReady {
        request_id: Uuid,
        conversation: Conversation,
    },
    GroupDmCreated {
        request_id: Uuid,
        conversation: Conversation,
    },
    GroupDmUpdated {
        request_id: Uuid,
        conversation: Conversation,
    },
    GroupDmMemberAdded {
        request_id: Uuid,
        conversation: Conversation,
    },
    GroupDmLeft {
        request_id: Uuid,
        conversation_id: Uuid,
    },
    ThreadCreated {
        request_id: Uuid,
        conversation: Conversation,
    },
    ThreadUpdated {
        request_id: Uuid,
        conversation: Conversation,
    },
    MessageUpdated {
        request_id: Uuid,
        message_id: Uuid,
        conversation_id: Uuid,
        seq: i64,
        body: String,
        edited_at: String,
        version: i64,
    },
    MessageDeleted {
        request_id: Uuid,
        message_id: Uuid,
        conversation_id: Uuid,
        seq: i64,
        deleted_at: String,
        version: i64,
    },
    SnapshotBegin {
        snapshot_id: Uuid,
        account: Account,
    },
    SnapshotChunk {
        snapshot_id: Uuid,
        index: usize,
        #[serde(flatten)]
        lists: SnapshotLists,
    },
    SnapshotEnd {
        snapshot_id: Uuid,
        chunk_count: usize,
    },
    SnapshotAborted {
        snapshot_id: Uuid,
    },
    Event {
        kind: EventKind,
        #[serde(skip_serializing_if = "Option::is_none")]
        entity: Option<Entity>,
        #[serde(skip_serializing_if = "Option::is_none")]
        version: Option<i64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        data: Option<Value>,
    },
    #[serde(other)]
    Unknown,
}

/// Decode a server message, ignoring extensions this version does not understand.
pub fn decode_server(json: &str) -> serde_json::Result<Option<ServerMessage>> {
    let message = serde_json::from_str(json)?;
    if matches!(
        message,
        ServerMessage::Unknown
            | ServerMessage::Event {
                kind: EventKind::Unknown,
                ..
            }
    ) {
        tracing::debug!("ignoring unknown v2 server message");
        Ok(None)
    } else {
        Ok(Some(message))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn forward_compatible_server_messages() {
        assert!(matches!(
            serde_json::from_value::<ServerMessage>(json!({"type":"future","payload":42})).unwrap(),
            ServerMessage::Unknown
        ));
        assert!(matches!(
            serde_json::from_value::<ServerMessage>(
                json!({"type":"event","kind":"future","extra":true})
            )
            .unwrap(),
            ServerMessage::Event {
                kind: EventKind::Unknown,
                ..
            }
        ));
        let id = "018f0000-0000-7000-8000-000000000000";
        let chunk: ServerMessage = serde_json::from_value(json!({"type":"snapshot_chunk","snapshot_id":id,"index":0,"future_list":[1,2,3],"users":[{"account_id":id,"display_name":"Ada","version":1,"future":true}]})).unwrap();
        let ServerMessage::SnapshotChunk { lists, .. } = chunk else {
            panic!("expected chunk")
        };
        assert_eq!(lists.users.len(), 1);
        assert!(lists.communities.is_empty());
        let message: ServerMessage = serde_json::from_value(
            json!({"type":"error","code":"future_code","message":"test","retryable":true}),
        )
        .unwrap();
        assert!(matches!(
            message,
            ServerMessage::Error {
                request_id: None,
                error: ProtocolError {
                    code: ErrorCode::Unknown,
                    retryable: true,
                    ..
                }
            }
        ));
    }
}

mod snapshot;
pub use snapshot::{SnapshotError, SnapshotReducer, SnapshotState};

mod retry;
pub use retry::{Delivery, PendingRequests, RetryClock};

mod browser;
pub use browser::BrowserClient;

#[cfg(test)]
#[test]
fn community_patch_preserves_false_and_omits_absent_fields() {
    let id = Uuid::now_v7();
    let value = serde_json::json!({"type":"update_community","request_id":id,
        "community_id":id,"settings":{"approval_required":false}});
    let request: ClientMessage = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(serde_json::to_value(request).unwrap(), value);
}

#[cfg(test)]
mod spec006_tests {
    use super::*;
    use serde_json::json;
    use std::hash::{DefaultHasher, Hash, Hasher};

    #[test]
    fn nullable_patch_round_trips_and_canonical_hashes() {
        #[derive(Debug, Default, Serialize, Deserialize, PartialEq)]
        struct Example {
            #[serde(default, skip_serializing_if = "Patch::is_absent")]
            name: Patch<String>,
        }
        for (wire, expected) in [
            (json!({}), Patch::Absent),
            (json!({"name":null}), Patch::Null),
            (json!({"name":"Room"}), Patch::Value("Room".into())),
        ] {
            let patch: Example = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(patch.name, expected);
            assert_eq!(serde_json::to_value(patch).unwrap(), wire);
        }

        let id = Uuid::from_u128(1);
        for (kind, key, field, value) in [
            ("update_category", "category_id", "name", json!("Room")),
            ("update_group_dm", "conversation_id", "name", json!("Room")),
            (
                "update_channel",
                "conversation_id",
                "category_id",
                json!(id),
            ),
        ] {
            let base = json!({"type":kind,"request_id":id,key:id});
            let mut null = base.clone();
            null[field] = Value::Null;
            let mut set = base.clone();
            set[field] = value;
            let mut hashes = std::collections::HashSet::new();
            for wire in [base, null, set] {
                let request: ClientMessage = serde_json::from_value(wire.clone()).unwrap();
                let mut canonical = serde_json::to_value(request).unwrap();
                assert_eq!(canonical, wire);
                canonical.as_object_mut().unwrap().remove("request_id");
                let mut hasher = DefaultHasher::new();
                serde_json::to_vec(&canonical).unwrap().hash(&mut hasher);
                assert!(hashes.insert(hasher.finish()));
            }
        }
    }

    #[test]
    fn dm_requires_exactly_one_target() {
        let id = Uuid::from_u128(1);
        for (account, username, valid) in [
            (None, None, false),
            (Some(id), None, true),
            (None, Some("ada"), true),
            (Some(id), Some("ada"), false),
        ] {
            let wire = json!({"type":"create_dm","request_id":id,"target_account_id":account,"username":username});
            assert_eq!(serde_json::from_value::<ClientMessage>(wire).is_ok(), valid);
        }
    }

    #[test]
    fn legacy_wire_decoders_ignore_spec006_extensions() {
        #[derive(Deserialize)]
        struct LegacyConversation {
            id: Uuid,
            kind: String,
            last_seq: i64,
        }
        #[derive(Deserialize)]
        struct LegacyLists {
            conversations: Vec<LegacyConversation>,
        }
        #[derive(Debug, PartialEq, Deserialize)]
        #[serde(rename_all = "snake_case")]
        enum LegacyEvent {
            MessageCreated,
            #[serde(other)]
            Unknown,
        }
        #[derive(Debug, PartialEq, Deserialize)]
        #[serde(rename_all = "snake_case")]
        enum LegacyError {
            BadRequest,
            #[serde(other)]
            Unknown,
        }
        #[derive(Deserialize)]
        struct LegacyMessage {
            body: String,
        }

        let id = Uuid::from_u128(1);
        let conversation = json!({"id":id,"kind":"channel","last_seq":7,"community_id":id,"parent_id":null,"name":"Room","version":1,"category_id":id,"parent_message_id":null,"position":2,"access_mode":"scoped","archived_at":null});
        let lists: LegacyLists = serde_json::from_value(
            json!({"conversations":[conversation],"categories":[{"id":id}]}),
        )
        .unwrap();
        let c = &lists.conversations[0];
        assert_eq!((c.id, c.kind.as_str(), c.last_seq), (id, "channel", 7));
        for event in [
            "category_upserted",
            "category_removed",
            "message_updated",
            "message_deleted",
        ] {
            assert_eq!(
                serde_json::from_value::<LegacyEvent>(json!(event)).unwrap(),
                LegacyEvent::Unknown
            );
        }
        assert_eq!(
            serde_json::from_value::<LegacyError>(json!("conflict")).unwrap(),
            LegacyError::Unknown
        );
        assert!(!ProtocolError::new(ErrorCode::Conflict, "conflict").retryable);
        let message = json!({"message_id":id,"conversation_id":id,"seq":1,"author_account_id":id,"body":"hello","created_at":"now","edited_at":"later","version":2});
        assert_eq!(
            serde_json::from_value::<LegacyMessage>(message.clone())
                .unwrap()
                .body,
            "hello"
        );
        let mut deleted: Message = serde_json::from_value(message.clone()).unwrap();
        deleted.body.clear();
        deleted.deleted_at = Some("later".into());
        #[derive(Deserialize)]
        struct LegacyPage {
            messages: Vec<LegacyMessage>,
        }
        let page: LegacyPage = serde_json::from_value(json!({
            "messages": [message, serde_json::to_value(deleted).unwrap()]
        }))
        .unwrap();
        assert_eq!(page.messages[0].body, "hello");
        assert_eq!(page.messages[1].body, "");
    }
}
