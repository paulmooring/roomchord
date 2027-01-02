use sqlx::PgPool;
use uuid::Uuid;

#[cfg(test)]
const COMMUNITY: &str = "local";
#[cfg(test)]
const CHANNEL: &str = "general";

#[derive(sqlx::FromRow)]
pub struct Access {
    pub account_id: Uuid,
    pub channel_id: Uuid,
}

#[cfg(test)]
pub async fn access_for_account<'e>(
    pool: impl sqlx::PgExecutor<'e>,
    account_id: Uuid,
) -> sqlx::Result<Option<Access>> {
    sqlx::query_as(
        "SELECT a.id AS account_id,
                c.id AS channel_id,
                c.name AS channel
         FROM accounts a
         JOIN community_members m ON m.account_id = a.id
         JOIN conversations c ON c.community_id = m.community_id AND c.kind = 'channel' AND c.access_mode = 'community'
         JOIN communities g ON g.id = c.community_id
         WHERE a.id = $1 AND g.slug = $2 AND c.name = $3
           AND a.deleted_at IS NULL AND m.deleted_at IS NULL
           AND c.deleted_at IS NULL AND g.deleted_at IS NULL",
    )
    .bind(account_id)
    .bind(COMMUNITY)
    .bind(CHANNEL)
    .fetch_optional(pool)
    .await
}

#[derive(Default, PartialEq, Eq)]
pub struct PolicyAccess {
    pub community_permissions: std::collections::HashMap<Uuid, crate::rbac::Permissions>,
    pub channel_permissions: std::collections::HashMap<Uuid, crate::rbac::Permissions>,
    pub category_permissions: std::collections::HashMap<Uuid, crate::rbac::Permissions>,
    pub peers: std::collections::HashSet<Uuid>,
    pub dm_conversation_ids: std::collections::HashSet<Uuid>,
    pub dm_peers: std::collections::HashSet<Uuid>,
    pub visible_conversation_ids: std::collections::HashSet<Uuid>,
}

impl PolicyAccess {
    pub fn visible(&self, target: Uuid) -> bool {
        self.visible_conversation_ids.contains(&target)
    }

    pub fn can_send(&self, target: Uuid) -> bool {
        self.dm_conversation_ids.contains(&target)
            || self
                .channel_permissions
                .get(&target)
                .copied()
                .is_some_and(crate::rbac::can_send)
    }
}

// One statement gives every evaluator input the same PostgreSQL visibility window.
pub async fn policy_access<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    account: Uuid,
) -> sqlx::Result<PolicyAccess> {
    use crate::rbac;
    use sqlx::types::Json;
    #[derive(sqlx::FromRow)]
    struct Input {
        community: Option<Uuid>,
        owner: Option<Uuid>,
        roles: Json<Vec<(Uuid, Option<String>, i64)>>,
        conversations: Json<Vec<(Uuid, Option<Uuid>, String)>>,
        categories: Json<Vec<(Uuid, String)>>,
        grants: Json<Vec<(Uuid, String, Uuid, i64)>>,
        peers: Vec<Uuid>,
        dm_conversation_ids: Vec<Uuid>,
        dm_peers: Vec<Uuid>,
    }
    let rows: Vec<Input> = sqlx::query_as(
         "WITH dm AS (SELECT c.id FROM conversations c JOIN conversation_participants p ON p.conversation_id = c.id
            WHERE p.account_id = $1 AND p.deleted_at IS NULL AND c.deleted_at IS NULL
            AND c.kind IN ('dm', 'group_dm'))
         SELECT g.id AS community, g.owner_account_id AS owner,
         (SELECT coalesce(jsonb_agg(jsonb_build_array(r.id,r.system_kind,r.permissions)), '[]')
          FROM member_roles mr JOIN roles r ON r.id = mr.role_id AND r.community_id = mr.community_id
          WHERE mr.community_id = g.id AND mr.account_id = $1 AND r.deleted_at IS NULL) AS roles,
         (SELECT coalesce(jsonb_agg(jsonb_build_array(c.id,c.category_id,c.access_mode)), '[]')
          FROM conversations c WHERE c.community_id = g.id AND c.kind = 'channel' AND c.deleted_at IS NULL) AS conversations,
         (SELECT coalesce(jsonb_agg(jsonb_build_array(cat.id,cat.access_mode)), '[]')
          FROM categories cat WHERE cat.community_id = g.id AND cat.deleted_at IS NULL) AS categories,
         (SELECT coalesce(jsonb_agg(jsonb_build_array(s.role_id,s.scope_type,s.scope_id,s.permissions)), '[]')
          FROM role_scopes s JOIN roles r ON r.id = s.role_id AND r.community_id = s.community_id
          WHERE s.community_id = g.id AND s.deleted_at IS NULL AND r.deleted_at IS NULL
          AND ((s.scope_type = 'channel' AND EXISTS (SELECT 1 FROM conversations c
                WHERE c.id = s.scope_id AND c.community_id = g.id AND c.kind = 'channel' AND c.deleted_at IS NULL))
            OR (s.scope_type = 'category' AND EXISTS (SELECT 1 FROM categories cat
                WHERE cat.id = s.scope_id AND cat.community_id = g.id AND cat.deleted_at IS NULL)))) AS grants,
         ARRAY(SELECT p.account_id FROM community_members p JOIN accounts a ON a.id = p.account_id
          WHERE p.community_id = g.id AND p.deleted_at IS NULL AND a.deleted_at IS NULL) AS peers,
         ARRAY(SELECT id FROM dm) AS dm_conversation_ids,
         ARRAY(SELECT DISTINCT p.account_id FROM dm JOIN conversation_participants p ON p.conversation_id = dm.id
               JOIN accounts peer ON peer.id = p.account_id WHERE p.deleted_at IS NULL AND peer.deleted_at IS NULL) AS dm_peers
         FROM accounts a LEFT JOIN community_members m ON m.account_id = a.id AND m.deleted_at IS NULL
         LEFT JOIN communities g ON g.id = m.community_id AND g.deleted_at IS NULL
         WHERE a.id = $1 AND a.deleted_at IS NULL"
    ).bind(account).fetch_all(executor).await?;
    let mut access = PolicyAccess::default();
    for row in rows {
        access.dm_conversation_ids.extend(row.dm_conversation_ids);
        access.dm_peers.extend(row.dm_peers);
        let (Some(community_id), Some(owner)) = (row.community, row.owner) else {
            continue;
        };
        let community = rbac::Community {
            id: community_id,
            owner,
            active: true,
        };
        let member = rbac::Member {
            account,
            community: community_id,
            active: true,
        };
        let roles: Vec<_> = row
            .roles
            .0
            .into_iter()
            .map(|(id, kind, permissions)| rbac::Role {
                id,
                community: community_id,
                kind: match kind.as_deref() {
                    Some("owner") => rbac::SystemKind::Owner,
                    Some("mod") => rbac::SystemKind::Mod,
                    _ => rbac::SystemKind::User,
                },
                permissions,
                active: true,
            })
            .collect();
        let grants: Vec<_> = row
            .grants
            .0
            .into_iter()
            .filter_map(|(role, kind, target, permissions)| {
                let scope = match kind.as_str() {
                    "channel" | "conversation" => rbac::Scope::Channel(target),
                    "category" => rbac::Scope::Category(target),
                    _ => return None,
                };
                Some(rbac::Grant {
                    community: community_id,
                    role,
                    scope,
                    permissions,
                    active: true,
                })
            })
            .collect();
        let community_permissions = community.permissions(member, &roles);
        access
            .community_permissions
            .insert(community_id, community_permissions);
        access.peers.extend(row.peers);
        let categories: std::collections::HashMap<Uuid, String> =
            row.categories.0.into_iter().collect();
        for (&id, mode) in &categories {
            let category = rbac::Category {
                id,
                community: community_id,
                scoped: mode == "scoped",
                active: true,
            };
            let permissions = community.category_permissions(member, &roles, &category, &grants);
            access.category_permissions.insert(id, permissions);
        }
        for (id, category_id, mode) in row.conversations.0 {
            let category_scoped = category_id
                .and_then(|id| categories.get(&id))
                .is_some_and(|mode| mode == "scoped");
            let channel = rbac::Channel {
                id,
                community: community_id,
                category: category_id,
                category_scoped,
                scoped: mode == "scoped" || category_scoped,
                active: true,
            };
            access.channel_permissions.insert(
                id,
                community.channel_permissions(member, &roles, &channel, &grants),
            );
        }
    }
    access.peers.extend(&access.dm_peers);
    access
        .visible_conversation_ids
        .extend(&access.dm_conversation_ids);
    access.visible_conversation_ids.extend(
        access
            .channel_permissions
            .iter()
            .filter_map(|(&id, &mask)| (mask & rbac::VIEW_CHANNEL != 0).then_some(id)),
    );
    Ok(access)
}

/// Resolve a live conversation to its immutable top-level access target.
pub async fn access_conversation<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    conversation: Uuid,
) -> sqlx::Result<Option<Uuid>> {
    sqlx::query_scalar("SELECT p.id FROM conversations c JOIN conversations p ON p.id = coalesce(c.parent_id,c.id) WHERE c.id=$1 AND c.deleted_at IS NULL AND p.deleted_at IS NULL")
        .bind(conversation).fetch_optional(executor).await
}

pub async fn audience(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    conversation: Uuid,
) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT m.account_id FROM community_members m
         JOIN conversations c ON c.community_id = m.community_id
         JOIN accounts a ON a.id = m.account_id
         WHERE c.id = $1 AND m.deleted_at IS NULL AND a.deleted_at IS NULL
         UNION SELECT p.account_id FROM conversation_participants p
         JOIN accounts a ON a.id = p.account_id
         WHERE p.conversation_id = $1 AND p.deleted_at IS NULL AND a.deleted_at IS NULL",
    )
    .bind(conversation)
    .fetch_all(&mut **tx)
    .await
}

#[derive(Debug)]
pub enum MutationError {
    Conflict,
    NotFound,
    #[allow(dead_code)]
    Forbidden,
    Invalid,
    Database(sqlx::Error),
}

impl std::fmt::Display for MutationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Conflict => write!(f, "entity already exists"),
            Self::NotFound => write!(f, "entity not found"),
            Self::Forbidden => write!(f, "forbidden"),
            Self::Invalid => write!(f, "invalid request"),
            Self::Database(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for MutationError {}

impl From<sqlx::Error> for MutationError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

pub type MutationResult<T> = std::result::Result<T, MutationError>;

pub fn valid_name(name: &str) -> bool {
    let count = name.chars().count();
    (1..=64).contains(&count) && !name.chars().any(|c| (c as u32) < 0x20 || c as u32 == 0x7f)
}

pub fn valid_access_mode(mode: &str) -> bool {
    matches!(mode, "community" | "scoped")
}

pub fn parse_permission_names(permission_names: &[String]) -> Option<crate::rbac::Permissions> {
    use crate::rbac::*;
    let mut mask = 0;
    for name in permission_names {
        mask |= match name.as_str() {
            "approve_members" => APPROVE_MEMBERS,
            "create_invite" => CREATE_INVITE,
            "manage_channels" => MANAGE_CHANNELS,
            "manage_community" => MANAGE_COMMUNITY,
            "manage_roles" => MANAGE_ROLES,
            "moderate_messages" => MODERATE_MESSAGES,
            "remove_members" => REMOVE_MEMBERS,
            "send_messages" => SEND_MESSAGES,
            "view_channel" => VIEW_CHANNEL,
            _ => return None,
        };
    }
    Some(mask)
}

fn role_scope_from_row(
    id: Uuid,
    community_id: Uuid,
    role_id: Uuid,
    scope_type: String,
    scope_id: Uuid,
    permissions: i64,
    version: i64,
) -> chat_core::v2::RoleScope {
    chat_core::v2::RoleScope {
        id,
        community_id,
        role_id,
        scope_type,
        scope_id,
        permissions: crate::rbac::names(permissions)
            .into_iter()
            .map(str::to_owned)
            .collect(),
        version,
    }
}

pub async fn create_category(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    community_id: Uuid,
    name: &str,
    position: i64,
    access_mode: &str,
) -> MutationResult<chat_core::v2::Category> {
    if !valid_name(name) || !valid_access_mode(access_mode) || i32::try_from(position).is_err() {
        return Err(MutationError::Invalid);
    }
    let duplicate: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM categories WHERE community_id=$1 AND lower(name)=lower($2) AND deleted_at IS NULL)",
    )
    .bind(community_id)
    .bind(name)
    .fetch_one(&mut **tx)
    .await?;
    if duplicate {
        return Err(MutationError::Conflict);
    }
    let (id, community_id, name, position, access_mode, version): (
        Uuid,
        Uuid,
        String,
        i64,
        String,
        i64,
    ) = sqlx::query_as(
        "INSERT INTO categories (id,community_id,name,position,access_mode,version)
         VALUES ($1,$2,$3,$4::bigint,$5,nextval('entity_version_seq'))
         RETURNING id,community_id,name,position::bigint,access_mode,version",
    )
    .bind(Uuid::now_v7())
    .bind(community_id)
    .bind(name)
    .bind(position)
    .bind(access_mode)
    .fetch_one(&mut **tx)
    .await?;
    Ok(chat_core::v2::Category {
        id,
        community_id,
        name,
        position,
        access_mode,
        version,
    })
}

pub struct CategoryChange {
    pub category: chat_core::v2::Category,
    pub changed: bool,
}

pub async fn update_category(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    category_id: Uuid,
    name: Option<&str>,
    position: Option<i64>,
    access_mode: Option<&str>,
) -> MutationResult<Option<CategoryChange>> {
    let Some((community_id, old_name, old_position, old_mode, old_version)): Option<(
        Uuid,
        String,
        i64,
        String,
        i64,
    )> = sqlx::query_as(
        "SELECT community_id,name,position::bigint,access_mode,version FROM categories
         WHERE id=$1 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(category_id)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(None);
    };
    if name.is_some_and(|name| !valid_name(name))
        || access_mode.is_some_and(|mode| !valid_access_mode(mode))
        || position.is_some_and(|position| i32::try_from(position).is_err())
    {
        return Err(MutationError::Invalid);
    }
    let new_name = name.unwrap_or(&old_name);
    let new_position = position.unwrap_or(old_position);
    let new_mode = access_mode.unwrap_or(&old_mode);
    let changed = new_name != old_name || new_position != old_position || new_mode != old_mode;
    if name.is_some() && new_name != old_name {
        let duplicate: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM categories WHERE community_id=$1 AND lower(name)=lower($2) AND id<>$3 AND deleted_at IS NULL)",
        )
        .bind(community_id)
        .bind(new_name)
        .bind(category_id)
        .fetch_one(&mut **tx)
        .await?;
        if duplicate {
            return Err(MutationError::Conflict);
        }
    }
    let version = if changed {
        sqlx::query_scalar(
            "UPDATE categories SET name=$2,position=$3::bigint,access_mode=$4,version=nextval('entity_version_seq')
             WHERE id=$1 RETURNING version",
        )
        .bind(category_id)
        .bind(new_name)
        .bind(new_position)
        .bind(new_mode)
        .fetch_one(&mut **tx)
        .await?
    } else {
        old_version
    };
    Ok(Some(CategoryChange {
        category: chat_core::v2::Category {
            id: category_id,
            community_id,
            name: new_name.to_owned(),
            position: new_position,
            access_mode: new_mode.to_owned(),
            version,
        },
        changed,
    }))
}

pub struct CategoryDeletion {
    pub community_id: Uuid,
    pub category_id: Uuid,
    pub version: i64,
    pub moved_channels: Vec<chat_core::v2::Conversation>,
    pub removed_role_scopes: Vec<chat_core::v2::RoleScope>,
}

pub async fn delete_category(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    category_id: Uuid,
) -> MutationResult<Option<CategoryDeletion>> {
    let Some(community_id): Option<Uuid> = sqlx::query_scalar(
        "SELECT community_id FROM categories WHERE id=$1 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(category_id)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(None);
    };
    let version: i64 = sqlx::query_scalar(
        "UPDATE categories SET deleted_at=now(),version=nextval('entity_version_seq')
         WHERE id=$1 RETURNING version",
    )
    .bind(category_id)
    .fetch_one(&mut **tx)
    .await?;
    #[allow(clippy::type_complexity)]
    let channels: Vec<(
        Uuid,
        String,
        Option<Uuid>,
        Option<Uuid>,
        Option<String>,
        Option<Uuid>,
        Option<Uuid>,
        i64,
        String,
        Option<String>,
        i64,
        String,
    )> = sqlx::query_as(
        "UPDATE conversations SET category_id=NULL,version=nextval('entity_version_seq')
             WHERE category_id=$1 AND kind='channel' AND deleted_at IS NULL
             RETURNING id,kind,community_id,parent_id,name,category_id,parent_message_id,position::bigint,access_mode,to_char(archived_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"'),version,description",
    )
    .bind(category_id)
    .fetch_all(&mut **tx)
    .await?;
    let mut moved_channels = Vec::with_capacity(channels.len());
    for (
        id,
        kind,
        community_id,
        parent_id,
        name,
        category_id,
        parent_message_id,
        position,
        access_mode,
        archived_at,
        version,
        description,
    ) in channels
    {
        let last_seq = crate::messages::last_seq(tx, id).await?;
        moved_channels.push(chat_core::v2::Conversation {
            id,
            kind,
            community_id,
            parent_id,
            name,
            description,
            category_id,
            parent_message_id,
            created_by_account_id: None,
            position,
            access_mode,
            archived_at,
            version,
            last_seq,
        });
    }
    let scopes: Vec<(Uuid, Uuid, Uuid, String, Uuid, i64, i64)> = sqlx::query_as(
        "UPDATE role_scopes SET deleted_at=now(),version=nextval('entity_version_seq')
         WHERE scope_type='category' AND scope_id=$1 AND deleted_at IS NULL
         RETURNING id,community_id,role_id,scope_type,scope_id,permissions,version",
    )
    .bind(category_id)
    .fetch_all(&mut **tx)
    .await?;
    let removed_role_scopes = scopes
        .into_iter()
        .map(|(id, community, role, kind, scope, permissions, version)| {
            role_scope_from_row(id, community, role, kind, scope, permissions, version)
        })
        .collect();
    Ok(Some(CategoryDeletion {
        community_id,
        category_id,
        version,
        moved_channels,
        removed_role_scopes,
    }))
}

#[allow(clippy::too_many_arguments)]
pub async fn create_conversation(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    community_id: Option<Uuid>,
    kind: &str,
    name: Option<&str>,
    category_id: Option<Uuid>,
    position: i64,
    access_mode: &str,
    created_by: Option<Uuid>,
) -> MutationResult<chat_core::v2::Conversation> {
    if !valid_access_mode(access_mode) || i32::try_from(position).is_err() {
        return Err(MutationError::Invalid);
    }
    if let Some(name) = name.filter(|_| kind == "channel")
        && !valid_name(name)
    {
        return Err(MutationError::Invalid);
    }
    if kind == "channel" && name.is_none() {
        return Err(MutationError::Invalid);
    }
    if let Some(category_id) = category_id {
        let Some(community_id) = community_id else {
            return Err(MutationError::Invalid);
        };
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM categories WHERE id=$1 AND community_id=$2 AND deleted_at IS NULL)",
        )
        .bind(category_id)
        .bind(community_id)
        .fetch_one(&mut **tx)
        .await?;
        if !exists {
            return Err(MutationError::NotFound);
        }
    }
    if kind == "channel"
        && let (Some(community_id), Some(name)) = (community_id, name)
    {
        let duplicate: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM conversations WHERE community_id=$1 AND kind='channel' AND lower(name)=lower($2) AND deleted_at IS NULL)",
        )
        .bind(community_id)
        .bind(name)
        .fetch_one(&mut **tx)
        .await?;
        if duplicate {
            return Err(MutationError::Conflict);
        }
    }
    let (id, community_id, parent_id, name, version): (
        Uuid,
        Option<Uuid>,
        Option<Uuid>,
        Option<String>,
        i64,
    ) = sqlx::query_as(
        "INSERT INTO conversations (id,kind,community_id,category_id,name,position,access_mode,created_by_account_id,version)
         VALUES ($1,$2,$3,$4,$5,$6::bigint,$7,$8,nextval('entity_version_seq'))
         RETURNING id,community_id,parent_id,name,version",
    )
    .bind(Uuid::now_v7())
    .bind(kind)
    .bind(community_id)
    .bind(category_id)
    .bind(name)
    .bind(position)
    .bind(access_mode)
    .bind(created_by)
    .fetch_one(&mut **tx)
    .await?;
    Ok(chat_core::v2::Conversation {
        id,
        kind: kind.to_owned(),
        community_id,
        parent_id,
        name,
        description: String::new(),
        category_id,
        parent_message_id: None,
        created_by_account_id: None,
        position,
        access_mode: access_mode.to_owned(),
        archived_at: None,
        version,
        last_seq: 0,
    })
}

#[derive(Default)]
pub struct ConversationPatch<'a> {
    pub description: Option<&'a str>,
    pub name: Option<&'a str>,
    pub category_id: Option<Option<Uuid>>,
    pub position: Option<i64>,
    pub access_mode: Option<&'a str>,
    pub archived: Option<bool>,
}

pub struct ConversationChange {
    pub conversation: chat_core::v2::Conversation,
    pub changed: bool,
}

pub async fn update_conversation(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    conversation_id: Uuid,
    patch: &ConversationPatch<'_>,
) -> MutationResult<Option<ConversationChange>> {
    #[allow(clippy::type_complexity)]
    let Some((
        kind,
        community_id,
        old_category,
        old_name,
        old_position,
        old_mode,
        old_archived_at,
        old_version,
        parent_id,
        parent_message_id,
        created_by_account_id,
        old_description,
    )): Option<(
        String,
        Option<Uuid>,
        Option<Uuid>,
        Option<String>,
        i64,
        String,
        Option<String>,
        i64,
        Option<Uuid>,
        Option<Uuid>,
        Option<Uuid>,
        String,
    )> = sqlx::query_as(
        "SELECT kind,community_id,category_id,name,position::bigint,access_mode,to_char(archived_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"'),version,parent_id,parent_message_id,CASE WHEN kind='thread' THEN created_by_account_id END,description
         FROM conversations WHERE id=$1 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(conversation_id)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(None);
    };
    if patch.description.is_some_and(|description| {
        kind != "channel"
            || description.chars().count() > 512
            || description.chars().any(|c| c.is_control())
    }) || patch.name.is_some_and(|name| !valid_name(name))
        || patch
            .position
            .is_some_and(|position| i32::try_from(position).is_err())
        || patch
            .access_mode
            .is_some_and(|mode| !valid_access_mode(mode))
    {
        return Err(MutationError::Invalid);
    }
    if patch.category_id.is_some() && kind != "channel" {
        return Err(MutationError::Invalid);
    }
    if let Some(Some(category_id)) = patch.category_id {
        let Some(community_id) = community_id else {
            return Err(MutationError::Invalid);
        };
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM categories WHERE id=$1 AND community_id=$2 AND deleted_at IS NULL)",
        )
        .bind(category_id)
        .bind(community_id)
        .fetch_one(&mut **tx)
        .await?;
        if !exists {
            return Err(MutationError::NotFound);
        }
    }
    let new_description = patch.description.unwrap_or(&old_description);
    let new_name = patch.name.map(str::to_owned).or_else(|| old_name.clone());
    if kind == "channel"
        && new_name != old_name
        && let (Some(community_id), Some(name)) = (community_id, new_name.as_deref())
    {
        let duplicate: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM conversations WHERE community_id=$1 AND kind='channel' AND lower(name)=lower($2) AND id<>$3 AND deleted_at IS NULL)",
        )
        .bind(community_id)
        .bind(name)
        .bind(conversation_id)
        .fetch_one(&mut **tx)
        .await?;
        if duplicate {
            return Err(MutationError::Conflict);
        }
    }
    let new_category = match patch.category_id {
        Some(category) => category,
        None => old_category,
    };
    let new_position = patch.position.unwrap_or(old_position);
    let new_mode = patch
        .access_mode
        .map(str::to_owned)
        .unwrap_or_else(|| old_mode.clone());
    let old_archived = old_archived_at.is_some();
    let archived = patch.archived.unwrap_or(old_archived);
    let changed = new_description != old_description
        || new_name != old_name
        || new_category != old_category
        || new_position != old_position
        || new_mode != old_mode
        || archived != old_archived;
    let (version, archived_at) = if changed {
        sqlx::query_as(
            "UPDATE conversations SET name=$2,category_id=$3,position=$4::bigint,access_mode=$5,description=$7,
             archived_at=CASE WHEN $6 IS NULL THEN archived_at WHEN $6 THEN coalesce(archived_at,now()) ELSE NULL END,
             version=nextval('entity_version_seq') WHERE id=$1 RETURNING version, to_char(archived_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')",
        )
        .bind(conversation_id)
        .bind(&new_name)
        .bind(new_category)
        .bind(new_position)
        .bind(&new_mode)
        .bind(patch.archived)
        .bind(new_description)
        .fetch_one(&mut **tx)
        .await?
    } else {
        (old_version, old_archived_at)
    };
    let last_seq = crate::messages::last_seq(tx, conversation_id).await?;
    Ok(Some(ConversationChange {
        conversation: chat_core::v2::Conversation {
            id: conversation_id,
            kind,
            community_id,
            parent_id,
            name: new_name,
            description: new_description.to_owned(),
            category_id: new_category,
            parent_message_id,
            created_by_account_id,
            position: new_position,
            access_mode: new_mode,
            archived_at,
            version,
            last_seq,
        },
        changed,
    }))
}

pub struct ConversationDeletion {
    pub conversation_id: Uuid,
    pub community_id: Option<Uuid>,
    pub version: i64,
    pub deleted_threads: Vec<(Uuid, i64)>,
    pub removed_role_scopes: Vec<chat_core::v2::RoleScope>,
}

pub async fn delete_conversation(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    conversation_id: Uuid,
) -> MutationResult<Option<ConversationDeletion>> {
    let Some(community_id): Option<Option<Uuid>> = sqlx::query_scalar(
        "SELECT community_id FROM conversations WHERE id=$1 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(conversation_id)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(None);
    };
    let version: i64 = sqlx::query_scalar(
        "UPDATE conversations SET deleted_at=now(),version=nextval('entity_version_seq')
         WHERE id=$1 RETURNING version",
    )
    .bind(conversation_id)
    .fetch_one(&mut **tx)
    .await?;
    let deleted_threads: Vec<(Uuid, i64)> = sqlx::query_as(
        "UPDATE conversations SET deleted_at=now(),version=nextval('entity_version_seq')
         WHERE parent_id=$1 AND deleted_at IS NULL RETURNING id,version",
    )
    .bind(conversation_id)
    .fetch_all(&mut **tx)
    .await?;
    let scopes: Vec<(Uuid, Uuid, Uuid, String, Uuid, i64, i64)> = sqlx::query_as(
        "UPDATE role_scopes SET deleted_at=now(),version=nextval('entity_version_seq')
         WHERE scope_type='channel' AND scope_id=$1 AND deleted_at IS NULL
         RETURNING id,community_id,role_id,scope_type,scope_id,permissions,version",
    )
    .bind(conversation_id)
    .fetch_all(&mut **tx)
    .await?;
    let removed_role_scopes = scopes
        .into_iter()
        .map(|(id, community, role, kind, scope, permissions, version)| {
            role_scope_from_row(id, community, role, kind, scope, permissions, version)
        })
        .collect();
    Ok(Some(ConversationDeletion {
        conversation_id,
        community_id,
        version,
        deleted_threads,
        removed_role_scopes,
    }))
}

#[allow(dead_code)]
pub async fn add_conversation_participant(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    conversation_id: Uuid,
    account_id: Uuid,
) -> MutationResult<chat_core::v2::Participant> {
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM conversations WHERE id=$1 AND deleted_at IS NULL)",
    )
    .bind(conversation_id)
    .fetch_one(&mut **tx)
    .await?;
    if !exists {
        return Err(MutationError::NotFound);
    }
    let active_account: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM accounts WHERE id=$1 AND deleted_at IS NULL)",
    )
    .bind(account_id)
    .fetch_one(&mut **tx)
    .await?;
    if !active_account {
        return Err(MutationError::NotFound);
    }
    let existing: Option<(i64, bool)> = sqlx::query_as(
        "SELECT version,deleted_at IS NOT NULL FROM conversation_participants
         WHERE conversation_id=$1 AND account_id=$2 FOR UPDATE",
    )
    .bind(conversation_id)
    .bind(account_id)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some((version, false)) = existing {
        return Ok(chat_core::v2::Participant {
            conversation_id,
            account_id,
            version,
        });
    }
    let version: i64 = sqlx::query_scalar(
        "INSERT INTO conversation_participants (conversation_id,account_id,joined_at,version,deleted_at)
         VALUES ($1,$2,now(),nextval('entity_version_seq'),NULL)
         ON CONFLICT (conversation_id,account_id) DO UPDATE
         SET joined_at=now(),deleted_at=NULL,version=nextval('entity_version_seq')
         RETURNING version",
    )
    .bind(conversation_id)
    .bind(account_id)
    .fetch_one(&mut **tx)
    .await?;
    Ok(chat_core::v2::Participant {
        conversation_id,
        account_id,
        version,
    })
}

#[allow(dead_code)]
pub async fn remove_conversation_participant(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    conversation_id: Uuid,
    account_id: Uuid,
) -> MutationResult<Option<chat_core::v2::Participant>> {
    let version: Option<i64> = sqlx::query_scalar(
        "UPDATE conversation_participants SET deleted_at=now(),version=nextval('entity_version_seq')
         WHERE conversation_id=$1 AND account_id=$2 AND deleted_at IS NULL RETURNING version",
    )
    .bind(conversation_id)
    .bind(account_id)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(version.map(|version| chat_core::v2::Participant {
        conversation_id,
        account_id,
        version,
    }))
}

/// Purge old tombstones in dependency order. A parent with retained
/// memberships or channels is kept until its dependents are eligible.
pub async fn purge_deleted(pool: &PgPool) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    for statement in [
        "DELETE FROM conversation_participants WHERE deleted_at < now() - interval '30 days'",
        "DELETE FROM community_members WHERE deleted_at < now() - interval '30 days'",
        "DELETE FROM role_scopes WHERE deleted_at < now() - interval '30 days'",
        "DELETE FROM join_requests WHERE deleted_at < now() - interval '30 days'",
        "DELETE FROM roles r WHERE deleted_at < now() - interval '30 days'
         AND NOT EXISTS (SELECT 1 FROM member_roles m WHERE m.role_id = r.id)
         AND NOT EXISTS (SELECT 1 FROM role_scopes s WHERE s.role_id = r.id)",
        "DELETE FROM conversations WHERE kind = 'thread' AND deleted_at < now() - interval '30 days'",
        "DELETE FROM conversations c WHERE kind <> 'thread' AND deleted_at < now() - interval '30 days'
         AND NOT EXISTS (SELECT 1 FROM role_scopes s WHERE s.scope_type = 'channel' AND s.scope_id = c.id)
         AND NOT EXISTS (SELECT 1 FROM conversations t WHERE t.parent_id = c.id)
         AND NOT EXISTS (SELECT 1 FROM conversation_participants p WHERE p.conversation_id = c.id)",
        "DELETE FROM categories c WHERE deleted_at < now() - interval '30 days'
         AND NOT EXISTS (SELECT 1 FROM conversations v WHERE v.category_id = c.id)
         AND NOT EXISTS (SELECT 1 FROM role_scopes s WHERE s.scope_type = 'category' AND s.scope_id = c.id)",
        "DELETE FROM communities g WHERE deleted_at < now() - interval '30 days'
         AND NOT EXISTS (SELECT 1 FROM conversations c WHERE c.community_id = g.id)
         AND NOT EXISTS (SELECT 1 FROM categories c WHERE c.community_id = g.id)
         AND NOT EXISTS (SELECT 1 FROM roles r WHERE r.community_id = g.id)
         AND NOT EXISTS (SELECT 1 FROM community_members m WHERE m.community_id = g.id)
         AND NOT EXISTS (SELECT 1 FROM invitations i WHERE i.community_id = g.id)
         AND NOT EXISTS (SELECT 1 FROM join_requests j WHERE j.community_id = g.id)",
        "DELETE FROM accounts a WHERE deleted_at < now() - interval '30 days'
         AND NOT EXISTS (SELECT 1 FROM community_members m WHERE m.account_id = a.id)
         AND NOT EXISTS (SELECT 1 FROM conversation_participants p WHERE p.account_id = a.id)
         AND NOT EXISTS (SELECT 1 FROM conversations c WHERE c.created_by_account_id = a.id)
         AND NOT EXISTS (SELECT 1 FROM communities g WHERE g.owner_account_id = a.id)
         AND NOT EXISTS (SELECT 1 FROM invitations i WHERE i.created_by_account_id = a.id OR i.target_account_id = a.id)
         AND NOT EXISTS (SELECT 1 FROM join_requests j WHERE j.account_id = a.id OR j.reviewed_by_account_id = a.id)",
    ] {
        sqlx::query(statement).execute(&mut *tx).await?;
    }
    tx.commit().await
}

#[cfg(test)]
pub async fn fixture_community(pool: &PgPool, community: Uuid, slug: &str) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    let owner = Uuid::now_v7();
    sqlx::query("INSERT INTO accounts (id, display_name) VALUES ($1,'Fixture owner')")
        .bind(owner)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO communities (id, slug, name, owner_account_id) VALUES ($1,$2,'Home',$3)",
    )
    .bind(community)
    .bind(slug)
    .bind(owner)
    .execute(&mut *tx)
    .await?;
    crate::cli::seed_roles(&mut tx, community).await?;
    tx.commit().await
}

// The caller owns the request transaction and has reserved its dedup key.
pub struct CommunityMutation {
    pub response: chat_core::v2::ServerMessage,
    pub events: Vec<serde_json::Value>,
    pub affected: Vec<Uuid>,
    pub audience: Vec<Uuid>,
}

pub async fn mutate_community(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    actor: Uuid,
    request: &chat_core::v2::ClientMessage,
    scope: Uuid,
    request_id: Uuid,
) -> anyhow::Result<Option<CommunityMutation>> {
    use crate::rbac::{self, SystemKind};
    use chat_core::v2::{ClientMessage as C, ServerMessage as S};
    use serde_json::json;
    use std::collections::HashMap;
    let Some((owner, mut name, mut approval, mut version)) =
        sqlx::query_as::<_, (Uuid, String, bool, i64)>(
            "SELECT owner_account_id,name,approval_required,version FROM communities
             WHERE id=$1 AND deleted_at IS NULL FOR NO KEY UPDATE",
        )
        .bind(scope)
        .fetch_optional(&mut **tx)
        .await?
    else {
        return Ok(None);
    };
    let policy = rbac::Community {
        id: scope,
        owner,
        active: true,
    };
    let audience: Vec<Uuid> = sqlx::query_scalar(
        "SELECT m.account_id FROM community_members m JOIN accounts a ON a.id=m.account_id
         WHERE m.community_id=$1 AND m.deleted_at IS NULL AND a.deleted_at IS NULL
         ORDER BY m.account_id FOR UPDATE OF m",
    )
    .bind(scope)
    .fetch_all(&mut **tx)
    .await?;
    let member = |account| rbac::Member {
        account,
        community: scope,
        active: audience.contains(&account),
    };
    if !member(actor).active {
        return Ok(None);
    }
    let rows: Vec<(Uuid, Option<String>, i64)> = sqlx::query_as(
        "SELECT id,system_kind,permissions FROM roles WHERE community_id=$1 AND deleted_at IS NULL ORDER BY id FOR UPDATE")
        .bind(scope).fetch_all(&mut **tx).await?;
    let roles: HashMap<_, _> = rows
        .into_iter()
        .filter_map(|(id, kind, permissions)| {
            let kind = match kind.as_deref() {
                Some("owner") => SystemKind::Owner,
                Some("mod") => SystemKind::Mod,
                Some("user") => SystemKind::User,
                _ => return None,
            };
            Some((
                id,
                rbac::Role {
                    id,
                    community: scope,
                    kind,
                    permissions,
                    active: true,
                },
            ))
        })
        .collect();
    let assignments: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT account_id,role_id FROM member_roles WHERE community_id=$1 ORDER BY account_id,role_id FOR UPDATE")
        .bind(scope).fetch_all(&mut **tx).await?;
    let assigned = |account| -> Option<Vec<rbac::Role>> {
        assignments
            .iter()
            .filter(|(a, _)| *a == account)
            .map(|(_, id)| roles.get(id).copied())
            .collect()
    };
    let Some(actor_roles) = assigned(actor) else {
        return Ok(None);
    };
    let mut events = Vec::new();
    let mut affected = Vec::new();
    let response = match request {
        C::UpdateCommunity {
            name: patch,
            settings,
            ..
        } => {
            if actor != owner
                || policy.permissions(member(actor), &actor_roles) & rbac::MANAGE_COMMUNITY == 0
            {
                return Ok(None);
            }
            let new_name = patch.as_ref().unwrap_or(&name);
            let new_approval = settings
                .as_ref()
                .and_then(|s| s.approval_required)
                .unwrap_or(approval);
            let changed = new_name != &name || new_approval != approval;
            if changed {
                (name, approval, version) = sqlx::query_as(
                    "UPDATE communities SET name=$2,approval_required=$3 WHERE id=$1 RETURNING name,approval_required,version")
                    .bind(scope).bind(new_name).bind(new_approval).fetch_one(&mut **tx).await?;
            }
            let community = chat_core::v2::Community {
                id: scope,
                name,
                settings: json!({"approval_required":approval}),
                version,
            };
            if changed {
                events.push(json!({"type":"event","kind":"community_upserted","entity":{"type":"community","key":scope},"version":version,"data":community}));
            }
            S::CommunityUpdated {
                request_id,
                community,
            }
        }
        C::SetMemberRoles {
            account_id,
            role_ids,
            ..
        } => {
            let Some(old) = assigned(*account_id) else {
                return Ok(None);
            };
            let Some(new) = role_ids
                .iter()
                .map(|id| roles.get(id).copied())
                .collect::<Option<Vec<_>>>()
            else {
                return Ok(None);
            };
            if !policy.can_change_roles(
                member(actor),
                &actor_roles,
                member(*account_id),
                &old,
                &new,
            ) || (actor != owner
                && old.iter().chain(&new).any(|r| {
                    r.kind == SystemKind::Mod
                        && old.iter().any(|o| o.id == r.id) != new.iter().any(|n| n.id == r.id)
                }))
            {
                return Ok(None);
            }
            let changed = replace_roles(tx, scope, *account_id, role_ids).await?;
            let membership = membership(tx, scope, *account_id).await?;
            if changed {
                affected.push(*account_id);
                events.push(membership_event(&membership));
            }
            S::MemberRolesUpdated {
                request_id,
                membership,
            }
        }
        C::RemoveMember { .. } | C::LeaveCommunity { .. } => {
            let target = match request {
                C::RemoveMember { account_id, .. } => *account_id,
                _ => actor,
            };
            let Some(target_roles) = assigned(target) else {
                return Ok(None);
            };
            let leaving = matches!(request, C::LeaveCommunity { .. });
            if !(if leaving {
                policy.can_leave(member(actor))
            } else {
                policy.can_remove(member(actor), &actor_roles, member(target), &target_roles)
            }) {
                return Ok(None);
            }
            replace_roles(tx, scope, target, &[]).await?;
            let version: i64 = sqlx::query_scalar(
                "UPDATE community_members SET deleted_at=now() WHERE community_id=$1 AND account_id=$2 RETURNING version")
                .bind(scope).bind(target).fetch_one(&mut **tx).await?;
            affected = audience.clone();
            events.push(json!({"type":"event","kind":"membership_removed","entity":{"type":"membership","key":{"community_id":scope,"account_id":target}},"version":version,"data":{}}));
            if leaving {
                S::CommunityLeft {
                    request_id,
                    community_id: scope,
                }
            } else {
                S::MemberRemoved {
                    request_id,
                    community_id: scope,
                    account_id: target,
                }
            }
        }
        C::TransferOwnership {
            target_account_id: target,
            ..
        } => {
            if !policy.can_transfer(member(actor), member(*target)) {
                return Ok(None);
            }
            let Some(target_roles) = assigned(*target) else {
                return Ok(None);
            };
            let Some(owner_role) = roles.values().find(|r| r.kind == SystemKind::Owner) else {
                return Ok(None);
            };
            let Some(mod_role) = roles.values().find(|r| r.kind == SystemKind::Mod) else {
                return Ok(None);
            };
            let has_user = |roles: &[rbac::Role]| roles.iter().any(|r| r.kind == SystemKind::User);
            if !has_user(&actor_roles)
                || !has_user(&target_roles)
                || !actor_roles.iter().any(|r| r.kind == SystemKind::Owner)
                || target_roles.iter().any(|r| r.kind == SystemKind::Owner)
            {
                return Ok(None);
            }
            // The assignment trigger versions the membership. Swapping the
            // old Owner assignment for Mod is one row change when Mod isn't
            // already assigned; otherwise only remove Owner.
            if actor_roles.iter().any(|r| r.kind == SystemKind::Mod) {
                sqlx::query("DELETE FROM member_roles WHERE community_id=$1 AND account_id=$2 AND role_id=$3")
                    .bind(scope).bind(actor).bind(owner_role.id).execute(&mut **tx).await?;
            } else {
                sqlx::query("UPDATE member_roles SET role_id=$4 WHERE community_id=$1 AND account_id=$2 AND role_id=$3")
                    .bind(scope).bind(actor).bind(owner_role.id).bind(mod_role.id).execute(&mut **tx).await?;
            }
            sqlx::query(
                "INSERT INTO member_roles(community_id,account_id,role_id) VALUES($1,$2,$3)",
            )
            .bind(scope)
            .bind(target)
            .bind(owner_role.id)
            .execute(&mut **tx)
            .await?;
            let version: i64 = sqlx::query_scalar(
                "UPDATE communities SET owner_account_id=$2 WHERE id=$1 RETURNING version",
            )
            .bind(scope)
            .bind(target)
            .fetch_one(&mut **tx)
            .await?;
            let owners: Vec<Uuid> = sqlx::query_scalar(
                "SELECT mr.account_id FROM member_roles mr JOIN community_members m USING(community_id,account_id)
                 JOIN accounts a ON a.id=m.account_id WHERE mr.community_id=$1 AND mr.role_id=$2
                 AND m.deleted_at IS NULL AND a.deleted_at IS NULL")
                .bind(scope).bind(owner_role.id).fetch_all(&mut **tx).await?;
            anyhow::ensure!(owners == [*target], "invalid owner mirror");
            for account in [actor, *target] {
                events.push(membership_event(&membership(tx, scope, account).await?));
            }
            events.push(json!({"type":"event","kind":"community_upserted","entity":{"type":"community","key":scope},"version":version,"data":{"id":scope,"name":name,"settings":{"approval_required":approval},"version":version}}));
            affected = vec![actor, *target];
            S::OwnershipTransferred {
                request_id,
                community_id: scope,
                owner_account_id: *target,
            }
        }
        _ => return Ok(None),
    };
    Ok(Some(CommunityMutation {
        response,
        events,
        affected,
        audience,
    }))
}

async fn replace_roles(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: Uuid,
    account: Uuid,
    ids: &[Uuid],
) -> sqlx::Result<bool> {
    let removed = sqlx::query(
        "DELETE FROM member_roles WHERE community_id=$1 AND account_id=$2 AND NOT(role_id=ANY($3))",
    )
    .bind(scope)
    .bind(account)
    .bind(ids)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    let added = sqlx::query(
        "INSERT INTO member_roles(community_id,account_id,role_id)
        SELECT $1,$2,id FROM unnest($3::uuid[]) id ORDER BY id ON CONFLICT DO NOTHING",
    )
    .bind(scope)
    .bind(account)
    .bind(ids)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    Ok(removed + added != 0)
}

async fn membership(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: Uuid,
    account: Uuid,
) -> sqlx::Result<chat_core::v2::Membership> {
    let (version, role_ids) = sqlx::query_as("SELECT version,ARRAY(SELECT role_id FROM member_roles
        WHERE community_id=$1 AND account_id=$2 ORDER BY role_id) FROM community_members WHERE community_id=$1 AND account_id=$2")
        .bind(scope).bind(account).fetch_one(&mut **tx).await?;
    Ok(chat_core::v2::Membership {
        community_id: scope,
        account_id: account,
        role_ids,
        version,
    })
}

fn membership_event(membership: &chat_core::v2::Membership) -> serde_json::Value {
    serde_json::json!({"type":"event","kind":"membership_upserted","entity":{"type":"membership","key":{
        "community_id":membership.community_id,"account_id":membership.account_id}},"version":membership.version,"data":membership})
}

use crate::auth::{self, AuthError};
use serde_json::{Value, json};

const ACTIVE_INVITE: &str = "i.revoked_at IS NULL AND (i.expires_at IS NULL OR i.expires_at > clock_timestamp()) AND (i.max_uses IS NULL OR i.uses_count < i.max_uses)";
const INVITE_FIELDS: &str = "jsonb_build_object('id',i.id,'community_id',i.community_id,'kind',i.kind,'created_by_account_id',i.created_by_account_id,'target_account_id',i.target_account_id,'max_uses',i.max_uses,'uses_count',i.uses_count,'expires_at',i.expires_at,'created_at',i.created_at)";

#[derive(Clone)]
pub enum InviteIdentity {
    Link(Vec<u8>),
    Direct(Uuid, Uuid),
}

impl InviteIdentity {
    pub fn link(token: &str) -> Result<Self, AuthError> {
        use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
        if URL_SAFE_NO_PAD
            .decode(token)
            .ok()
            .filter(|v| v.len() == 16)
            .is_none()
        {
            return Err(AuthError::InvalidInvite);
        }
        Ok(Self::Link(auth::token_hash(token)))
    }

    pub async fn discover(
        &self,
        pool: &PgPool,
        redeemable: bool,
    ) -> Result<(Uuid, Uuid, Value), AuthError> {
        let (digest, id, recipient) = self.parts();
        let query = format!("SELECT i.community_id,i.id,jsonb_build_object('community_name',g.name,'approval_required',g.approval_required)
            FROM invitations i JOIN communities g ON g.id=i.community_id
            WHERE g.deleted_at IS NULL AND (($1::bytea IS NOT NULL AND i.kind='link' AND i.token_hash=$1)
            OR (i.kind='direct' AND i.id=$2 AND i.target_account_id=$3)) {}",
            if redeemable { format!("AND {ACTIVE_INVITE}") } else { String::new() });
        sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(digest)
            .bind(id)
            .bind(recipient)
            .fetch_optional(pool)
            .await?
            .ok_or(AuthError::InvalidInvite)
    }

    fn parts(&self) -> (Option<&[u8]>, Option<Uuid>, Option<Uuid>) {
        match self {
            Self::Link(digest) => (Some(digest), None, None),
            Self::Direct(id, recipient) => (None, Some(*id), Some(*recipient)),
        }
    }
}

#[derive(Clone)]
pub enum InviteOperation {
    Create {
        kind: String,
        username: Option<String>,
        digest: Option<Vec<u8>>,
        expires: Option<i32>,
        max_uses: Option<i32>,
    },
    Revoke(Uuid),
    Decline(Uuid),
    Accept {
        id: Uuid,
        identity: InviteIdentity,
    },
    Register {
        id: Uuid,
        identity: InviteIdentity,
        original: String,
        normalized: String,
        hash: String,
        device: String,
    },
    Review {
        id: Uuid,
        approve: bool,
    },
}

pub struct InviteMutation {
    pub response: Value,
    pub session: Option<(Uuid, String)>,
    pub affected: Vec<Uuid>,
    pub audience: Vec<Uuid>,
    pub events: Vec<InviteEvent>,
}

pub enum InviteEvent {
    Join(chat_core::v2::JoinRequest),
    Membership(chat_core::v2::Membership),
    User(chat_core::v2::User),
}

pub async fn invite_list(
    pool: &PgPool,
    actor: Uuid,
    scope: Option<Uuid>,
    requests: bool,
) -> Result<Value, AuthError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    let result = if let Some(scope) = scope {
        let permissions = policy_access(&mut *tx, actor)
            .await?
            .community_permissions
            .get(&scope)
            .copied()
            .ok_or(AuthError::Forbidden)?;
        let reviewer = permissions & crate::rbac::APPROVE_MEMBERS != 0;
        if requests {
            if !reviewer {
                return Err(AuthError::Forbidden);
            }
            let ids: Vec<Uuid> = sqlx::query_scalar("SELECT j.id FROM join_requests j JOIN accounts a ON a.id=j.account_id WHERE j.community_id=$1 AND j.status='pending' AND j.deleted_at IS NULL AND a.deleted_at IS NULL ORDER BY j.id").bind(scope).fetch_all(&mut *tx).await?;
            let mut rows = Vec::new();
            for id in ids {
                rows.push(join_request(&mut tx, id).await?);
            }
            json!(rows)
        } else {
            let query = format!(
                "SELECT {INVITE_FIELDS} FROM invitations i WHERE i.community_id=$1 AND ($2 OR i.created_by_account_id=$3) AND {ACTIVE_INVITE} ORDER BY i.id"
            );
            json!(
                sqlx::query_scalar::<_, Value>(sqlx::AssertSqlSafe(query))
                    .bind(scope)
                    .bind(reviewer)
                    .bind(actor)
                    .fetch_all(&mut *tx)
                    .await?
            )
        }
    } else {
        let query = format!(
            "SELECT {INVITE_FIELDS} || jsonb_build_object('community_name',g.name) FROM invitations i JOIN communities g ON g.id=i.community_id JOIN accounts a ON a.id=i.target_account_id WHERE i.kind='direct' AND i.target_account_id=$1 AND g.deleted_at IS NULL AND a.deleted_at IS NULL AND {ACTIVE_INVITE} ORDER BY i.id"
        );
        json!(
            sqlx::query_scalar::<_, Value>(sqlx::AssertSqlSafe(query))
                .bind(actor)
                .fetch_all(&mut *tx)
                .await?
        )
    };
    tx.commit().await?;
    Ok(result)
}

async fn join_request(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: Uuid,
) -> Result<chat_core::v2::JoinRequest, AuthError> {
    let (
        community_id,
        account_id,
        username,
        display_name,
        status,
        created_at,
        reviewed_at,
        version,
    ) = sqlx::query_as(
        r#"SELECT j.community_id,j.account_id,coalesce(a.username,''),a.display_name,j.status,
        to_char(j.created_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),
        to_char(j.reviewed_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),j.version
        FROM join_requests j JOIN accounts a ON a.id=j.account_id WHERE j.id=$1"#,
    )
    .bind(id)
    .fetch_one(&mut **tx)
    .await?;
    Ok(chat_core::v2::JoinRequest {
        id,
        community_id,
        account_id,
        username,
        display_name,
        status,
        created_at,
        reviewed_at,
        version,
    })
}

// The common order with slice 3 is community scope, membership rows (including
// tombstones) by account ID, active roles by ID, then assignments by account
// and role ID. Invitations additionally lock involved existing account rows
// by ID, then the scoped invite or join request. New account/session and all
// membership/assignment FK writes finish before the access barrier.
pub async fn mutate_invite(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: Uuid,
    actor: Uuid,
    operation: &InviteOperation,
) -> Result<InviteMutation, AuthError> {
    let approval: bool = sqlx::query_scalar("SELECT approval_required FROM communities WHERE id=$1 AND deleted_at IS NULL FOR NO KEY UPDATE")
        .bind(scope).fetch_optional(&mut **tx).await?.ok_or_else(|| match operation {
            InviteOperation::Accept { .. } | InviteOperation::Register { .. } => AuthError::InvalidInvite,
            _ => AuthError::NotFound,
        })?;
    let _: Vec<Uuid> = sqlx::query_scalar("SELECT account_id FROM community_members WHERE community_id=$1 ORDER BY account_id FOR UPDATE").bind(scope).fetch_all(&mut **tx).await?;
    let _: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM roles WHERE community_id=$1 AND deleted_at IS NULL ORDER BY id FOR UPDATE",
    )
    .bind(scope)
    .fetch_all(&mut **tx)
    .await?;
    let _: Vec<(Uuid, Uuid)> = sqlx::query_as("SELECT account_id,role_id FROM member_roles WHERE community_id=$1 ORDER BY account_id,role_id FOR UPDATE")
        .bind(scope).fetch_all(&mut **tx).await?;
    let members: Vec<Uuid> = sqlx::query_scalar("SELECT m.account_id FROM community_members m JOIN accounts a ON a.id=m.account_id WHERE m.community_id=$1 AND m.deleted_at IS NULL AND a.deleted_at IS NULL ORDER BY m.account_id").bind(scope).fetch_all(&mut **tx).await?;
    let registering = matches!(operation, InviteOperation::Register { .. });
    if !registering {
        // Auth transactions lock accounts before sessions and never acquire a
        // community scope. Acquire involved account rows in ID order before
        // invite/request writes, so account liveness stays stable through commit.
        let username = match operation {
            InviteOperation::Create { username, .. } => username.as_deref(),
            _ => None,
        };
        let request_id = match operation {
            InviteOperation::Review { id, .. } => Some(*id),
            _ => None,
        };
        let active: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM accounts WHERE deleted_at IS NULL AND
             (id=$1 OR username_lower=$2 OR id=(SELECT account_id FROM join_requests
              WHERE id=$3 AND community_id=$4 AND deleted_at IS NULL))
             ORDER BY id FOR NO KEY UPDATE",
        )
        .bind(actor)
        .bind(username)
        .bind(request_id)
        .bind(scope)
        .fetch_all(&mut **tx)
        .await?;
        if !active.contains(&actor) {
            return Err(AuthError::Forbidden);
        }
    }
    let access = policy_access(&mut **tx, actor).await?;
    let mask = access
        .community_permissions
        .get(&scope)
        .copied()
        .unwrap_or_default();
    let reviewer = mask & crate::rbac::APPROVE_MEMBERS != 0;
    let creator = mask & crate::rbac::CREATE_INVITE != 0;
    let mut result = InviteMutation {
        response: Value::Null,
        session: None,
        affected: vec![],
        audience: vec![],
        events: vec![],
    };
    let mut applicant = actor;
    let mut join = false;
    match operation {
        InviteOperation::Create {
            kind,
            username,
            digest,
            expires,
            max_uses,
        } => {
            if !creator {
                return Err(AuthError::Forbidden);
            }
            let target: Option<Uuid> = if let Some(username) = username {
                let id = sqlx::query_scalar(
                    "SELECT id FROM accounts WHERE username_lower=$1 AND deleted_at IS NULL",
                )
                .bind(username)
                .fetch_optional(&mut **tx)
                .await?
                .ok_or(AuthError::NotFound)?;
                if members.contains(&id) {
                    return Err(AuthError::Conflict);
                }
                Some(id)
            } else {
                None
            };
            let id = Uuid::now_v7();
            sqlx::query("INSERT INTO invitations(id,community_id,created_by_account_id,kind,target_account_id,token_hash,max_uses,expires_at) VALUES($1,$2,$3,$4,$5,$6,$7,CASE WHEN $8 = 0 THEN NULL ELSE clock_timestamp()+make_interval(secs=>$8::float8) END)")
                .bind(id).bind(scope).bind(actor).bind(kind).bind(target).bind(digest).bind(max_uses).bind(expires.map(|v| v as f64).unwrap_or(0.0)).execute(&mut **tx).await?;
            let query = format!("SELECT {INVITE_FIELDS} FROM invitations i WHERE id=$1");
            result.response = sqlx::query_scalar(sqlx::AssertSqlSafe(query))
                .bind(id)
                .fetch_one(&mut **tx)
                .await?;
        }
        InviteOperation::Revoke(id) | InviteOperation::Decline(id) => {
            let decline = matches!(operation, InviteOperation::Decline(_));
            if !decline && !creator && !reviewer {
                return Err(AuthError::Forbidden);
            }
            let changed = sqlx::query("UPDATE invitations SET revoked_at=coalesce(revoked_at,clock_timestamp()) WHERE id=$1 AND community_id=$2 AND (($3 AND kind='direct' AND target_account_id=$4) OR (NOT $3 AND ($5 OR created_by_account_id=$4)))")
                .bind(id).bind(scope).bind(decline).bind(actor).bind(reviewer).execute(&mut **tx).await?.rows_affected();
            if changed == 0 {
                return Err(AuthError::NotFound);
            }
        }
        InviteOperation::Review { id, approve } => {
            if !reviewer {
                return Err(AuthError::Forbidden);
            }
            let (target, status): (Uuid,String) = sqlx::query_as("SELECT j.account_id,j.status FROM join_requests j JOIN accounts a ON a.id=j.account_id WHERE j.id=$1 AND j.community_id=$2 AND j.deleted_at IS NULL AND a.deleted_at IS NULL FOR UPDATE OF j").bind(id).bind(scope).fetch_optional(&mut **tx).await?.ok_or(AuthError::NotFound)?;
            if status != "pending" {
                return Err(AuthError::Conflict);
            }
            applicant = target;
            sqlx::query("UPDATE join_requests SET status=$2,reviewed_by_account_id=$3,reviewed_at=clock_timestamp() WHERE id=$1")
                .bind(id).bind(if *approve {"approved"} else {"rejected"}).bind(actor).execute(&mut **tx).await?;
            result
                .events
                .push(InviteEvent::Join(join_request(tx, *id).await?));
            join = *approve && !members.contains(&applicant);
        }
        InviteOperation::Accept { id, identity }
        | InviteOperation::Register { id, identity, .. } => {
            let (digest, direct_id, recipient) = identity.parts();
            if recipient.is_some_and(|recipient| recipient != actor)
                || direct_id.is_some_and(|direct_id| direct_id != *id)
                || (registering && digest.is_none())
            {
                return Err(AuthError::InvalidInvite);
            }
            let known: Option<Uuid> = sqlx::query_scalar("SELECT id FROM invitations WHERE id=$1 AND community_id=$2 AND ((kind='link' AND token_hash=$3) OR (kind='direct' AND target_account_id=$4)) FOR UPDATE")
                .bind(id).bind(scope).bind(digest).bind(recipient).fetch_optional(&mut **tx).await?;
            if known.is_none() {
                return Err(AuthError::InvalidInvite);
            }
            if !registering {
                if members.contains(&actor) {
                    result.response = json!({"status":"member"});
                    return Ok(result);
                }
                let pending: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM join_requests WHERE community_id=$1 AND account_id=$2 AND status='pending' AND deleted_at IS NULL)").bind(scope).bind(actor).fetch_one(&mut **tx).await?;
                if pending {
                    result.response = json!({"status":"pending"});
                    return Ok(result);
                }
            }
            let query = format!(
                "UPDATE invitations i SET uses_count=uses_count+1 WHERE id=$1 AND community_id=$2 AND ((kind='link' AND token_hash=$3) OR (kind='direct' AND target_account_id=$4)) AND {ACTIVE_INVITE}"
            );
            if sqlx::query(sqlx::AssertSqlSafe(query))
                .bind(id)
                .bind(scope)
                .bind(digest)
                .bind(recipient)
                .execute(&mut **tx)
                .await?
                .rows_affected()
                == 0
            {
                return Err(AuthError::InvalidInvite);
            }
            if let InviteOperation::Register {
                original,
                normalized,
                hash,
                device,
                ..
            } = operation
            {
                auth::insert_account(tx, actor, original, normalized, hash).await?;
                result.session = Some(auth::create_session_tx(tx, actor, device).await?);
            }
            if approval {
                let request = Uuid::now_v7();
                sqlx::query("INSERT INTO join_requests(id,community_id,account_id,invitation_id,status) VALUES($1,$2,$3,$4,'pending')").bind(request).bind(scope).bind(actor).bind(id).execute(&mut **tx).await?;
                result
                    .events
                    .push(InviteEvent::Join(join_request(tx, request).await?));
                result.response = json!({"status":"pending"});
            } else {
                join = true;
                result.response = json!({"status":"member"});
            }
        }
    }
    if join {
        let user: Uuid = sqlx::query_scalar("SELECT id FROM roles WHERE community_id=$1 AND system_kind='user' AND deleted_at IS NULL").bind(scope).fetch_one(&mut **tx).await?;
        sqlx::query("INSERT INTO community_members(community_id,account_id) VALUES($1,$2) ON CONFLICT(community_id,account_id) DO UPDATE SET deleted_at=NULL,joined_at=clock_timestamp()").bind(scope).bind(applicant).execute(&mut **tx).await?;
        replace_roles(tx, scope, applicant, &[user]).await?;
        result.events.push(InviteEvent::Membership(
            membership(tx, scope, applicant).await?,
        ));
        let (display_name, version) =
            sqlx::query_as("SELECT display_name,version FROM accounts WHERE id=$1")
                .bind(applicant)
                .fetch_one(&mut **tx)
                .await?;
        result.events.push(InviteEvent::User(chat_core::v2::User {
            account_id: applicant,
            display_name,
            version,
        }));
        result.affected = members.clone();
        result.affected.push(applicant);
    }
    if !result.events.is_empty() {
        if join {
            result.audience = members;
        } else {
            // Set-based reviewer lookup: owner plus Mod-role members, in one
            // query instead of a full policy_access per member.
            let reviewers: Vec<Uuid> = sqlx::query_scalar(
                "SELECT DISTINCT m.account_id
                 FROM community_members m
                 JOIN accounts a ON a.id = m.account_id
                 WHERE m.community_id = $1
                   AND m.deleted_at IS NULL
                   AND a.deleted_at IS NULL
                   AND (
                     m.account_id = (SELECT owner_account_id FROM communities WHERE id = m.community_id AND deleted_at IS NULL)
                     OR EXISTS (
                       SELECT 1 FROM member_roles mr
                       JOIN roles r ON r.id = mr.role_id AND r.community_id = mr.community_id AND r.deleted_at IS NULL
                       WHERE mr.account_id = m.account_id AND mr.community_id = m.community_id AND r.system_kind = 'mod'
                     )
                   )
                 ORDER BY m.account_id"
            )
            .bind(scope)
            .fetch_all(&mut **tx)
            .await?;
            result.audience.extend(reviewers);
        }
        result.audience.push(applicant);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn membership_versions_and_purge(pool: PgPool) -> sqlx::Result<()> {
        let account = Uuid::now_v7();
        let community = Uuid::now_v7();
        let channel = Uuid::now_v7();
        sqlx::query("INSERT INTO accounts (id, display_name) VALUES ($1, 'Ada')")
            .bind(account)
            .execute(&pool)
            .await?;
        crate::store::fixture_community(&pool, community, "local").await?;
        sqlx::query("INSERT INTO conversations (kind,id,community_id,name) VALUES ('channel',$1, $2, 'general')")
            .bind(channel)
            .bind(community)
            .execute(&pool)
            .await?;
        let first: i64 = sqlx::query_scalar(
            "INSERT INTO community_members (community_id, account_id) VALUES ((SELECT community_id FROM conversations WHERE id = $1),$2) RETURNING version",
        )
        .bind(channel)
        .bind(account)
        .fetch_one(&pool)
        .await?;
        let removed: i64 = sqlx::query_scalar("UPDATE community_members SET deleted_at = now() WHERE community_id = (SELECT community_id FROM conversations WHERE id = $1) AND account_id = $2 RETURNING version")
            .bind(channel).bind(account).fetch_one(&pool).await?;
        assert!(removed > first);
        assert!(access_for_account(&pool, account).await?.is_none());
        purge_deleted(&pool).await?;
        let readded: i64 = sqlx::query_scalar("INSERT INTO community_members (community_id, account_id) VALUES ((SELECT community_id FROM conversations WHERE id = $1),$2) ON CONFLICT (community_id, account_id) DO UPDATE SET deleted_at = NULL RETURNING version")
            .bind(channel).bind(account).fetch_one(&pool).await?;
        assert!(readded > removed);
        assert!(access_for_account(&pool, account).await?.is_some());
        sqlx::query("UPDATE community_members SET deleted_at = now() - interval '31 days' WHERE community_id = (SELECT community_id FROM conversations WHERE id = $1) AND account_id = $2")
            .bind(channel).bind(account).execute(&pool).await?;
        purge_deleted(&pool).await?;
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM community_members")
            .fetch_one(&pool)
            .await?;
        assert_eq!(count, 0);
        Ok(())
    }
}

#[cfg(test)]
mod conversation_schema_tests {
    use super::*;

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn conversation_constraints(pool: PgPool) -> anyhow::Result<()> {
        let community = Uuid::now_v7();
        fixture_community(&pool, community, "local").await?;
        let category = Uuid::now_v7();
        let channel = Uuid::now_v7();
        let thread = Uuid::now_v7();
        let message = Uuid::now_v7();
        let account: Uuid =
            sqlx::query_scalar("SELECT owner_account_id FROM communities WHERE id=$1")
                .bind(community)
                .fetch_one(&pool)
                .await?;
        let other = Uuid::now_v7();
        let dm = Uuid::now_v7();
        sqlx::query("INSERT INTO categories (id,community_id,name) VALUES ($1,$2,'Category')")
            .bind(category)
            .bind(community)
            .execute(&pool)
            .await?;
        assert!(
            sqlx::query("INSERT INTO categories (id,community_id,name) VALUES ($1,$2,'CATEGORY')")
                .bind(Uuid::now_v7())
                .bind(community)
                .execute(&pool)
                .await
                .is_err()
        );
        let version: i64 = sqlx::query_scalar("INSERT INTO conversations (id,kind,community_id,category_id,name) VALUES ($1,'channel',$2,$3,'General') RETURNING version").bind(channel).bind(community).bind(category).fetch_one(&pool).await?;
        assert!(sqlx::query("INSERT INTO conversations (id,kind,community_id,name) VALUES ($1,'channel',$2,'GENERAL')").bind(Uuid::now_v7()).bind(community).execute(&pool).await.is_err());
        let changed: i64 = sqlx::query_scalar(
            "UPDATE conversations SET name='Renamed' WHERE id=$1 RETURNING version",
        )
        .bind(channel)
        .fetch_one(&pool)
        .await?;
        assert!(changed > version);
        assert!(
            sqlx::query("UPDATE conversations SET id=$2 WHERE id=$1")
                .bind(channel)
                .bind(Uuid::now_v7())
                .execute(&pool)
                .await
                .is_err()
        );
        let insert_thread = "INSERT INTO conversations (id,kind,community_id,parent_id,parent_message_id,name) VALUES ($1,'thread',$2,$3,$4,'Thread')";
        sqlx::query(insert_thread)
            .bind(thread)
            .bind(community)
            .bind(channel)
            .bind(message)
            .execute(&pool)
            .await?;
        assert!(
            sqlx::query(insert_thread)
                .bind(Uuid::now_v7())
                .bind(community)
                .bind(channel)
                .bind(message)
                .execute(&pool)
                .await
                .is_err()
        );
        assert!(
            sqlx::query(insert_thread)
                .bind(Uuid::now_v7())
                .bind(community)
                .bind(thread)
                .bind(Uuid::now_v7())
                .execute(&pool)
                .await
                .is_err()
        );
        assert!(
            sqlx::query(insert_thread)
                .bind(Uuid::now_v7())
                .bind(None::<Uuid>)
                .bind(channel)
                .bind(Uuid::now_v7())
                .execute(&pool)
                .await
                .is_err()
        );
        sqlx::query("UPDATE categories SET deleted_at=now() WHERE id=$1")
            .bind(category)
            .execute(&pool)
            .await?;
        assert!(sqlx::query("INSERT INTO conversations (id,kind,community_id,category_id,name) VALUES ($1,'channel',$2,$3,'Other')").bind(Uuid::now_v7()).bind(community).bind(category).execute(&pool).await.is_err());
        let insert_dm =
            "INSERT INTO conversations (id,kind,dm_pair_a,dm_pair_b) VALUES ($1,'dm',$2,$3)";
        sqlx::query(insert_dm)
            .bind(dm)
            .bind(account.min(other))
            .bind(account.max(other))
            .execute(&pool)
            .await?;
        assert!(
            sqlx::query(insert_dm)
                .bind(Uuid::now_v7())
                .bind(account.max(other))
                .bind(account.min(other))
                .execute(&pool)
                .await
                .is_err()
        );
        assert!(
            sqlx::query(insert_dm)
                .bind(Uuid::now_v7())
                .bind(account.min(other))
                .bind(account.max(other))
                .execute(&pool)
                .await
                .is_err()
        );
        assert!(
            sqlx::query(
                "INSERT INTO conversation_participants (conversation_id,account_id) VALUES ($1,$2)"
            )
            .bind(channel)
            .bind(account)
            .execute(&pool)
            .await
            .is_err()
        );
        let scope = "INSERT INTO role_scopes (id,community_id,role_id,scope_type,scope_id,permissions) SELECT $1,community_id,id,$2,$3,1 FROM roles WHERE community_id=$4 AND system_kind='user'";
        sqlx::query(scope)
            .bind(Uuid::now_v7())
            .bind("channel")
            .bind(channel)
            .bind(community)
            .execute(&pool)
            .await?;
        sqlx::query(scope)
            .bind(Uuid::now_v7())
            .bind("category")
            .bind(category)
            .bind(community)
            .execute(&pool)
            .await?;
        assert!(
            sqlx::query(scope)
                .bind(Uuid::now_v7())
                .bind("channel")
                .bind(thread)
                .bind(community)
                .execute(&pool)
                .await
                .is_err()
        );
        assert!(
            sqlx::query(scope)
                .bind(Uuid::now_v7())
                .bind("category")
                .bind(channel)
                .bind(community)
                .execute(&pool)
                .await
                .is_err()
        );
        Ok(())
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn policy_and_purge(pool: PgPool) -> anyhow::Result<()> {
        let community = Uuid::now_v7();
        fixture_community(&pool, community, "local").await?;
        let member = Uuid::now_v7();
        let peer = Uuid::now_v7();
        let category = Uuid::now_v7();
        let channel = Uuid::now_v7();
        let dm = Uuid::now_v7();
        let thread = Uuid::now_v7();
        sqlx::query("INSERT INTO accounts (id,display_name) VALUES ($1,'Member'),($2,'Peer')")
            .bind(member)
            .bind(peer)
            .execute(&pool)
            .await?;
        sqlx::query("INSERT INTO community_members (community_id,account_id) VALUES ($1,$2)")
            .bind(community)
            .bind(member)
            .execute(&pool)
            .await?;
        sqlx::query("INSERT INTO categories (id,community_id,name,access_mode) VALUES ($1,$2,'Private','scoped')")
            .bind(category).bind(community).execute(&pool).await?;
        sqlx::query("INSERT INTO conversations (id,kind,community_id,category_id,name) VALUES ($1,'channel',$2,$3,'General')")
            .bind(channel).bind(community).bind(category).execute(&pool).await?;
        assert!(!policy_access(&pool, member).await?.visible(channel));
        sqlx::query("INSERT INTO role_scopes (id,community_id,role_id,scope_type,scope_id,permissions)
            SELECT $1,community_id,id,'category',$2,$3 FROM roles WHERE community_id=$4 AND system_kind='user'")
            .bind(Uuid::now_v7()).bind(category).bind(crate::rbac::VIEW_CHANNEL | crate::rbac::SEND_MESSAGES).bind(community).execute(&pool).await?;
        assert!(policy_access(&pool, member).await?.can_send(channel));
        sqlx::query(
            "INSERT INTO conversations (id,kind,dm_pair_a,dm_pair_b) VALUES ($1,'dm',$2,$3)",
        )
        .bind(dm)
        .bind(member.min(peer))
        .bind(member.max(peer))
        .execute(&pool)
        .await?;
        sqlx::query("INSERT INTO conversation_participants (conversation_id,account_id) VALUES ($1,$2),($1,$3)")
            .bind(dm).bind(member).bind(peer).execute(&pool).await?;
        sqlx::query("INSERT INTO conversations (id,kind,parent_id,parent_message_id,name) VALUES ($1,'thread',$2,$3,'Thread')")
            .bind(thread).bind(dm).bind(Uuid::now_v7()).execute(&pool).await?;
        let policy = policy_access(&pool, peer).await?;
        assert!(policy.community_permissions.is_empty());
        assert!(policy.visible(dm) && policy.can_send(dm));
        assert!(!policy.visible(thread) && !policy.visible(channel));
        assert!(policy.peers.contains(&member));
        sqlx::query(
            "UPDATE conversations SET deleted_at=now()-interval '31 days' WHERE id IN ($1,$2)",
        )
        .bind(dm)
        .bind(thread)
        .execute(&pool)
        .await?;
        purge_deleted(&pool).await?;
        assert!(
            sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM conversations WHERE id=$1)")
                .bind(dm)
                .fetch_one(&pool)
                .await?
        );
        assert!(
            !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM conversations WHERE id=$1)"
            )
            .bind(thread)
            .fetch_one(&pool)
            .await?
        );
        sqlx::query("UPDATE conversation_participants SET deleted_at=now()-interval '31 days' WHERE conversation_id=$1")
            .bind(dm).execute(&pool).await?;
        purge_deleted(&pool).await?;
        assert!(
            !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM conversations WHERE id=$1)"
            )
            .bind(dm)
            .fetch_one(&pool)
            .await?
        );
        assert!(!policy_access(&pool, peer).await?.peers.contains(&member));
        Ok(())
    }
}
