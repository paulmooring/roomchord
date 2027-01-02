use super::*;
use crate::chat::{
    access::{AccessBarrier, AccessRegistry, Completion, ScopeKey},
    snapshot::Audience,
};

struct PendingEvent {
    message: Value,
    routing: Audience,
}

struct AdminMutation {
    response: ServerMessage,
    events: Vec<PendingEvent>,
    clear_cache: Vec<Uuid>,
}

enum AdminFailure {
    Code(chat_core::v2::ErrorCode),
}

impl From<sqlx::Error> for AdminFailure {
    fn from(error: sqlx::Error) -> Self {
        if let Some(db) = error.as_database_error()
            && db.code().as_deref() == Some("23505")
            && matches!(
                db.constraint(),
                Some("categories_active_name" | "conversations_active_channel_name")
            )
        {
            return Self::Code(chat_core::v2::ErrorCode::Conflict);
        }
        tracing::warn!(%error, "admin mutation database error");
        Self::Code(chat_core::v2::ErrorCode::Internal)
    }
}

impl From<serde_json::Error> for AdminFailure {
    fn from(error: serde_json::Error) -> Self {
        tracing::warn!(%error, "admin event serialization failed");
        Self::Code(chat_core::v2::ErrorCode::Internal)
    }
}

impl From<store::MutationError> for AdminFailure {
    fn from(error: store::MutationError) -> Self {
        match error {
            store::MutationError::Conflict => Self::Code(chat_core::v2::ErrorCode::Conflict),
            store::MutationError::NotFound => Self::Code(chat_core::v2::ErrorCode::NotFound),
            store::MutationError::Forbidden => Self::Code(chat_core::v2::ErrorCode::Forbidden),
            store::MutationError::Invalid => Self::Code(chat_core::v2::ErrorCode::BadRequest),
            store::MutationError::Database(error) => error.into(),
        }
    }
}

fn entity_event(kind: &str, entity_type: &str, key: Value, version: i64, data: Value) -> Value {
    json!({
        "type": "event",
        "kind": kind,
        "entity": {"type": entity_type, "key": key},
        "version": version,
        "data": data,
    })
}

fn upsert_event(kind: &str, entity_type: &str, id: Uuid, version: i64, data: Value) -> Value {
    entity_event(kind, entity_type, json!(id), version, data)
}

fn removed_event(kind: &str, entity_type: &str, id: Uuid, version: i64) -> Value {
    entity_event(kind, entity_type, json!(id), version, json!({}))
}

async fn lock_category(
    tx: &mut Transaction<'_, Postgres>,
    community: Uuid,
    id: Uuid,
) -> std::result::Result<(), AdminFailure> {
    sqlx::query_scalar::<_, Uuid>("SELECT id FROM categories WHERE id=$1 AND community_id=$2 AND deleted_at IS NULL FOR UPDATE")
        .bind(id).bind(community).fetch_optional(&mut **tx).await?
        .ok_or(AdminFailure::Code(chat_core::v2::ErrorCode::NotFound))?;
    Ok(())
}

async fn category_authority(
    tx: &mut Transaction<'_, Postgres>,
    community: Uuid,
    id: Uuid,
    policy: &store::PolicyAccess,
) -> std::result::Result<crate::rbac::Permissions, AdminFailure> {
    lock_category(tx, community, id).await?;
    Ok(policy.category_permissions.get(&id).copied().unwrap_or(0))
}

async fn lock_channel(
    tx: &mut Transaction<'_, Postgres>,
    community: Uuid,
    id: Uuid,
) -> std::result::Result<Option<Uuid>, AdminFailure> {
    sqlx::query_scalar("SELECT category_id FROM conversations WHERE id=$1 AND community_id=$2 AND kind='channel' AND deleted_at IS NULL FOR UPDATE")
        .bind(id).bind(community).fetch_optional(&mut **tx).await?
        .ok_or(AdminFailure::Code(chat_core::v2::ErrorCode::NotFound))
}

async fn lock_scopes(tx: &mut Transaction<'_, Postgres>, kind: &str, id: Uuid) -> sqlx::Result<()> {
    sqlx::query("SELECT id FROM role_scopes WHERE scope_type=$1 AND scope_id=$2 AND deleted_at IS NULL ORDER BY id FOR UPDATE")
        .bind(kind).bind(id).fetch_all(&mut **tx).await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn apply_admin(
    tx: &mut Transaction<'_, Postgres>,
    account: Uuid,
    owner: Uuid,
    community_id: Uuid,
    community_mask: crate::rbac::Permissions,
    policy: &store::PolicyAccess,
    request_id: Uuid,
    request: &ClientMessage,
) -> std::result::Result<AdminMutation, AdminFailure> {
    use crate::rbac;
    use chat_core::v2::ErrorCode;

    match request {
        ClientMessage::CreateCategory {
            name,
            position,
            access_mode,
            ..
        } => {
            if community_mask & rbac::MANAGE_CHANNELS == 0 {
                return Err(AdminFailure::Code(ErrorCode::Forbidden));
            }
            let name = name.trim();
            let category = store::create_category(
                tx,
                community_id,
                name,
                position.unwrap_or(0),
                access_mode.as_deref().unwrap_or("community"),
            )
            .await?;
            let data = serde_json::to_value(&category)?;
            let entity = category.id;
            let event = upsert_event(
                "category_upserted",
                "category",
                category.id,
                category.version,
                data,
            );
            Ok(AdminMutation {
                response: ServerMessage::CategoryCreated {
                    request_id,
                    category,
                },
                events: vec![PendingEvent {
                    message: event,
                    routing: Audience::Category {
                        community: community_id,
                        entity,
                    },
                }],
                clear_cache: Vec::new(),
            })
        }
        ClientMessage::UpdateCategory {
            category_id,
            name,
            position,
            access_mode,
            ..
        } => {
            lock_category(tx, community_id, *category_id).await?;
            if matches!(name, Some(None)) {
                return Err(AdminFailure::Code(ErrorCode::BadRequest));
            }
            if policy
                .category_permissions
                .get(category_id)
                .copied()
                .unwrap_or(0)
                & rbac::MANAGE_CHANNELS
                == 0
            {
                return Err(AdminFailure::Code(ErrorCode::Forbidden));
            }
            let Some(change) = store::update_category(
                tx,
                *category_id,
                name.as_ref().and_then(Option::as_deref).map(|s| s.trim()),
                *position,
                access_mode.as_deref(),
            )
            .await?
            else {
                return Err(AdminFailure::Code(ErrorCode::NotFound));
            };
            let category = change.category;
            let mut events = Vec::new();
            if change.changed {
                let data = serde_json::to_value(&category)?;
                events.push(PendingEvent {
                    message: upsert_event(
                        "category_upserted",
                        "category",
                        category.id,
                        category.version,
                        data,
                    ),
                    routing: Audience::Category {
                        community: community_id,
                        entity: category.id,
                    },
                });
            }
            Ok(AdminMutation {
                response: ServerMessage::CategoryUpdated {
                    request_id,
                    category,
                },
                events,
                clear_cache: Vec::new(),
            })
        }
        ClientMessage::DeleteCategory { category_id, .. } => {
            if community_mask & rbac::MANAGE_CHANNELS == 0 {
                return Err(AdminFailure::Code(ErrorCode::Forbidden));
            }
            lock_category(tx, community_id, *category_id).await?;
            sqlx::query("SELECT id FROM conversations WHERE category_id=$1 AND kind='channel' AND deleted_at IS NULL ORDER BY id FOR UPDATE")
                .bind(category_id).fetch_all(&mut **tx).await?;
            lock_scopes(tx, "category", *category_id).await?;
            let Some(deletion) = store::delete_category(tx, *category_id).await? else {
                return Err(AdminFailure::Code(ErrorCode::NotFound));
            };
            let mut events = vec![PendingEvent {
                message: removed_event(
                    "category_removed",
                    "category",
                    deletion.category_id,
                    deletion.version,
                ),
                routing: Audience::Category {
                    community: deletion.community_id,
                    entity: deletion.category_id,
                },
            }];
            for conversation in deletion.moved_channels {
                let data = serde_json::to_value(&conversation)?;
                events.push(PendingEvent {
                    message: upsert_event(
                        "conversation_upserted",
                        "conversation",
                        conversation.id,
                        conversation.version,
                        data,
                    ),
                    routing: Audience::Conversation {
                        entity: conversation.id,
                        access: conversation.id,
                    },
                });
            }
            for scope in deletion.removed_role_scopes {
                events.push(PendingEvent {
                    message: removed_event(
                        "role_scope_removed",
                        "role_scope",
                        scope.id,
                        scope.version,
                    ),
                    routing: Audience::RoleScope {
                        community: deletion.community_id,
                        entity: scope.id,
                    },
                });
            }
            Ok(AdminMutation {
                response: ServerMessage::CategoryDeleted {
                    request_id,
                    category_id: deletion.category_id,
                },
                events,
                clear_cache: Vec::new(),
            })
        }
        ClientMessage::CreateChannel {
            name,
            category_id,
            position,
            access_mode,
            ..
        } => {
            if community_mask & rbac::MANAGE_CHANNELS == 0 {
                return Err(AdminFailure::Code(ErrorCode::Forbidden));
            }
            if let Some(id) = category_id {
                lock_category(tx, community_id, *id).await?;
            }
            let name = name.trim();
            let conversation = store::create_conversation(
                tx,
                Some(community_id),
                "channel",
                Some(name),
                *category_id,
                position.unwrap_or(0),
                access_mode.as_deref().unwrap_or("community"),
                Some(account),
            )
            .await?;
            let data = serde_json::to_value(&conversation)?;
            let entity = conversation.id;
            let event = upsert_event(
                "conversation_upserted",
                "conversation",
                conversation.id,
                conversation.version,
                data,
            );
            Ok(AdminMutation {
                response: ServerMessage::ChannelCreated {
                    request_id,
                    conversation,
                },
                events: vec![PendingEvent {
                    message: event,
                    routing: Audience::Conversation {
                        entity,
                        access: entity,
                    },
                }],
                clear_cache: Vec::new(),
            })
        }
        ClientMessage::UpdateChannel {
            conversation_id,
            description,
            name,
            category_id,
            position,
            access_mode,
            archived,
            ..
        } => {
            let authority = policy
                .channel_permissions
                .get(conversation_id)
                .copied()
                .ok_or(AdminFailure::Code(ErrorCode::NotFound))?;
            if authority & rbac::MANAGE_CHANNELS == 0 {
                return Err(AdminFailure::Code(ErrorCode::Forbidden));
            }
            // Lock destination categories before the channel row.
            let destination = if let Some(Some(id)) = category_id {
                Some(category_authority(tx, community_id, *id, policy).await?)
            } else {
                None
            };
            let old_category = lock_channel(tx, community_id, *conversation_id).await?;
            if let Some(new_category) = category_id
                && *new_category != old_category
                && community_mask & rbac::MANAGE_CHANNELS == 0
            {
                let old_authority = old_category
                    .and_then(|id| policy.category_permissions.get(&id).copied())
                    .unwrap_or(community_mask);
                if old_authority & destination.unwrap_or(community_mask) & rbac::MANAGE_CHANNELS
                    == 0
                {
                    return Err(AdminFailure::Code(ErrorCode::Forbidden));
                }
            }
            // The current wire type represents Patch::Absent/Null/Value
            // as None/Some(None)/Some(Some(id)), respectively.
            let patch = store::ConversationPatch {
                description: description.as_deref().map(str::trim),
                name: name.as_deref().map(str::trim),
                category_id: *category_id,
                position: *position,
                access_mode: access_mode.as_deref(),
                archived: *archived,
            };
            let Some(change) = store::update_conversation(tx, *conversation_id, &patch).await?
            else {
                return Err(AdminFailure::Code(ErrorCode::NotFound));
            };
            let conversation = change.conversation;
            let mut events = Vec::new();
            if change.changed {
                let data = serde_json::to_value(&conversation)?;
                events.push(PendingEvent {
                    message: upsert_event(
                        "conversation_upserted",
                        "conversation",
                        conversation.id,
                        conversation.version,
                        data,
                    ),
                    routing: Audience::Conversation {
                        entity: conversation.id,
                        access: conversation.id,
                    },
                });
            }
            Ok(AdminMutation {
                response: ServerMessage::ChannelUpdated {
                    request_id,
                    conversation,
                },
                events,
                clear_cache: Vec::new(),
            })
        }
        ClientMessage::DeleteChannel {
            conversation_id, ..
        } => {
            if community_mask & rbac::MANAGE_CHANNELS == 0 {
                return Err(AdminFailure::Code(ErrorCode::Forbidden));
            }
            lock_channel(tx, community_id, *conversation_id).await?;
            sqlx::query("SELECT id FROM conversations WHERE parent_id=$1 AND deleted_at IS NULL ORDER BY id FOR UPDATE")
                .bind(conversation_id).fetch_all(&mut **tx).await?;
            lock_scopes(tx, "channel", *conversation_id).await?;
            let Some(deletion) = store::delete_conversation(tx, *conversation_id).await? else {
                return Err(AdminFailure::Code(ErrorCode::NotFound));
            };
            let mut events = vec![PendingEvent {
                message: removed_event(
                    "conversation_removed",
                    "conversation",
                    deletion.conversation_id,
                    deletion.version,
                ),
                routing: Audience::Conversation {
                    entity: deletion.conversation_id,
                    access: deletion.conversation_id,
                },
            }];
            let mut clear_cache = vec![deletion.conversation_id];
            for (thread_id, version) in deletion.deleted_threads {
                clear_cache.push(thread_id);
                events.push(PendingEvent {
                    message: removed_event(
                        "conversation_removed",
                        "conversation",
                        thread_id,
                        version,
                    ),
                    routing: Audience::Conversation {
                        entity: thread_id,
                        access: deletion.conversation_id,
                    },
                });
            }
            for scope in deletion.removed_role_scopes {
                events.push(PendingEvent {
                    message: removed_event(
                        "role_scope_removed",
                        "role_scope",
                        scope.id,
                        scope.version,
                    ),
                    routing: Audience::RoleScope {
                        community: deletion.community_id.unwrap_or(community_id),
                        entity: scope.id,
                    },
                });
            }
            Ok(AdminMutation {
                response: ServerMessage::ChannelDeleted {
                    request_id,
                    conversation_id: deletion.conversation_id,
                },
                events,
                clear_cache,
            })
        }
        ClientMessage::SetRoleScope {
            role_id,
            scope_type,
            scope_id,
            permissions,
            ..
        } => {
            let scope_type = match scope_type.as_str() {
                "channel" | "conversation" => "channel",
                "category" => "category",
                _ => return Err(AdminFailure::Code(ErrorCode::BadRequest)),
            };
            let Some(permissions_mask) = store::parse_permission_names(permissions) else {
                return Err(AdminFailure::Code(ErrorCode::BadRequest));
            };
            if permissions_mask & !rbac::CHANNEL_BITS != 0 {
                return Err(AdminFailure::Code(ErrorCode::BadRequest));
            }
            let authority = if scope_type == "category" {
                category_authority(tx, community_id, *scope_id, policy).await?
            } else {
                lock_channel(tx, community_id, *scope_id).await?;
                policy
                    .channel_permissions
                    .get(scope_id)
                    .copied()
                    .unwrap_or(0)
            };
            if authority & rbac::MANAGE_CHANNELS == 0 {
                return Err(AdminFailure::Code(ErrorCode::Forbidden));
            }
            let Some((system_kind, role_permissions)): Option<(Option<String>, i64)> = sqlx::query_as(
                "SELECT system_kind,permissions FROM roles WHERE id=$1 AND community_id=$2 AND deleted_at IS NULL FOR UPDATE",
            )
            .bind(role_id)
            .bind(community_id)
            .fetch_optional(&mut **tx)
            .await?
            else {
                return Err(AdminFailure::Code(ErrorCode::NotFound));
            };
            if system_kind.as_deref() == Some("owner") {
                return Err(AdminFailure::Code(ErrorCode::BadRequest));
            }
            type ScopeRow = (Uuid, Uuid, Uuid, String, Uuid, i64, i64, bool);
            let existing: Option<ScopeRow> = sqlx::query_as(
                "SELECT id,community_id,role_id,scope_type,scope_id,permissions,version,deleted_at IS NOT NULL
                 FROM role_scopes WHERE role_id=$1 AND scope_type=$2 AND scope_id=$3 FOR UPDATE",
            )
            .bind(role_id)
            .bind(scope_type)
            .bind(scope_id)
            .fetch_optional(&mut **tx)
            .await?;
            let active = existing.as_ref().filter(|row| !row.7);
            let old_mask = active.map(|row| row.5).unwrap_or(0);
            let community = rbac::Community {
                id: community_id,
                owner,
                active: true,
            };
            let actor = rbac::Member {
                account,
                community: community_id,
                active: true,
            };
            let role = rbac::Role {
                id: *role_id,
                community: community_id,
                kind: if system_kind.as_deref() == Some("mod") {
                    rbac::SystemKind::Mod
                } else {
                    rbac::SystemKind::User
                },
                permissions: role_permissions,
                active: true,
            };
            if !community.can_set_role_scope(
                actor,
                &[],
                &role,
                authority,
                old_mask,
                permissions_mask,
            ) {
                return Err(AdminFailure::Code(ErrorCode::Forbidden));
            }
            if permissions_mask == 0 {
                if let Some(row) = active {
                    let version: i64 = sqlx::query_scalar(
                        "UPDATE role_scopes SET deleted_at=now(),version=nextval('entity_version_seq')
                         WHERE id=$1 RETURNING version",
                    )
                    .bind(row.0)
                    .fetch_one(&mut **tx)
                    .await?;
                    let role_scope = chat_core::v2::RoleScope {
                        id: row.0,
                        community_id: row.1,
                        role_id: row.2,
                        scope_type: row.3.clone(),
                        scope_id: row.4,
                        permissions: Vec::new(),
                        version,
                    };
                    let event = removed_event(
                        "role_scope_removed",
                        "role_scope",
                        role_scope.id,
                        role_scope.version,
                    );
                    return Ok(AdminMutation {
                        response: ServerMessage::RoleScopeUpdated {
                            request_id,
                            role_scope,
                        },
                        events: vec![PendingEvent {
                            message: event,
                            routing: Audience::RoleScope {
                                community: community_id,
                                entity: row.0,
                            },
                        }],
                        clear_cache: Vec::new(),
                    });
                }
                if let Some(row) = existing {
                    let role_scope = chat_core::v2::RoleScope {
                        id: row.0,
                        community_id: row.1,
                        role_id: row.2,
                        scope_type: row.3,
                        scope_id: row.4,
                        permissions: Vec::new(),
                        version: row.6,
                    };
                    return Ok(AdminMutation {
                        response: ServerMessage::RoleScopeUpdated {
                            request_id,
                            role_scope,
                        },
                        events: Vec::new(),
                        clear_cache: Vec::new(),
                    });
                }
                return Ok(AdminMutation {
                    response: ServerMessage::RoleScopeUpdated {
                        request_id,
                        role_scope: chat_core::v2::RoleScope {
                            id: Uuid::now_v7(),
                            community_id,
                            role_id: *role_id,
                            scope_type: scope_type.to_owned(),
                            scope_id: *scope_id,
                            permissions: Vec::new(),
                            version: 0,
                        },
                    },
                    events: Vec::new(),
                    clear_cache: Vec::new(),
                });
            }
            if let Some(row) = active
                && row.5 == permissions_mask
            {
                let role_scope = chat_core::v2::RoleScope {
                    id: row.0,
                    community_id: row.1,
                    role_id: row.2,
                    scope_type: row.3.clone(),
                    scope_id: row.4,
                    permissions: rbac::names(row.5).into_iter().map(str::to_owned).collect(),
                    version: row.6,
                };
                return Ok(AdminMutation {
                    response: ServerMessage::RoleScopeUpdated {
                        request_id,
                        role_scope,
                    },
                    events: Vec::new(),
                    clear_cache: Vec::new(),
                });
            }
            let row: (Uuid, Uuid, Uuid, String, Uuid, i64, i64) = sqlx::query_as(
                "INSERT INTO role_scopes (id,community_id,role_id,scope_type,scope_id,permissions,version)
                 VALUES ($1,$2,$3,$4,$5,$6,nextval('entity_version_seq'))
                 ON CONFLICT (role_id,scope_type,scope_id) DO UPDATE
                 SET permissions=EXCLUDED.permissions,deleted_at=NULL
                 RETURNING id,community_id,role_id,scope_type,scope_id,permissions,version",
            )
            .bind(Uuid::now_v7())
            .bind(community_id)
            .bind(role_id)
            .bind(scope_type)
            .bind(scope_id)
            .bind(permissions_mask)
            .fetch_one(&mut **tx)
            .await?;
            let role_scope = chat_core::v2::RoleScope {
                id: row.0,
                community_id: row.1,
                role_id: row.2,
                scope_type: row.3,
                scope_id: row.4,
                permissions: rbac::names(row.5).into_iter().map(str::to_owned).collect(),
                version: row.6,
            };
            let data = serde_json::to_value(&role_scope)?;
            let entity_id = role_scope.id;
            let event = upsert_event(
                "role_scope_upserted",
                "role_scope",
                entity_id,
                role_scope.version,
                data,
            );
            Ok(AdminMutation {
                response: ServerMessage::RoleScopeUpdated {
                    request_id,
                    role_scope,
                },
                events: vec![PendingEvent {
                    message: event,
                    routing: Audience::RoleScope {
                        community: community_id,
                        entity: entity_id,
                    },
                }],
                clear_cache: Vec::new(),
            })
        }
        _ => Err(AdminFailure::Code(ErrorCode::BadRequest)),
    }
}

impl RequestLayer {
    pub(in crate::chat) async fn handle_channel_category(
        &self,
        registry: AccessRegistry,
        account: Uuid,
        request: ClientMessage,
    ) -> Result<RequestOutcome> {
        let request_id = mutation_request_id(&request)?;
        let layer = self.clone();
        tokio::spawn(async move {
            layer
                .execute_admin(registry, account, request_id, request)
                .await
        })
        .await?
    }

    async fn execute_admin(
        &self,
        registry: AccessRegistry,
        account: Uuid,
        request_id: Uuid,
        request: ClientMessage,
    ) -> Result<RequestOutcome> {
        let mut payload = serde_json::to_value(&request)?;
        payload.as_object_mut().unwrap().remove("request_id");
        let hash = Sha256::digest(serde_json::to_vec(&payload)?);
        for _ in 0..3 {
            let mut connection = self.pool.acquire().await?;
            let mut tx = connection.begin().await?;
            configure_transaction(&mut tx).await?;
            if let Some((stored_hash, stored)) =
                reserve(&mut tx, account, request_id, hash.as_slice()).await?
            {
                let outcome = if stored_hash != hash.as_slice() {
                    RequestOutcome::Conflict { request_id }
                } else if let Some(target) = Target::stored(&stored, request_id)
                    && target.visible(&store::policy_access(&mut *tx, account).await?)
                {
                    RequestOutcome::Duplicate {
                        request_id,
                        response: stored["response"].clone(),
                    }
                } else {
                    RequestOutcome::Forbidden
                };
                tx.rollback().await?;
                return Ok(outcome);
            }
            sqlx::query("SET LOCAL lock_timeout = '4s'")
                .execute(&mut *tx)
                .await?;
            let community_id = match &request {
                ClientMessage::CreateCategory { community_id, .. }
                | ClientMessage::CreateChannel { community_id, .. }
                | ClientMessage::SetRoleScope { community_id, .. } => *community_id,
                ClientMessage::UpdateCategory { category_id, .. }
                | ClientMessage::DeleteCategory { category_id, .. } => {
                    let Some(community_id): Option<Uuid> =
                        sqlx::query_scalar("SELECT community_id FROM categories WHERE id=$1")
                            .bind(category_id)
                            .fetch_optional(&mut *tx)
                            .await?
                    else {
                        // An unresolved ID has no community against which to
                        // authorize the caller. Match the outsider response.
                        tx.rollback().await?;
                        return Ok(RequestOutcome::Forbidden);
                    };
                    community_id
                }
                ClientMessage::UpdateChannel {
                    conversation_id, ..
                }
                | ClientMessage::DeleteChannel {
                    conversation_id, ..
                } => {
                    let Some(community_id): Option<Uuid> = sqlx::query_scalar(
                        "SELECT community_id FROM conversations WHERE id=$1 AND kind='channel'",
                    )
                    .bind(conversation_id)
                    .fetch_optional(&mut *tx)
                    .await?
                    else {
                        // An unresolved ID has no community against which to
                        // authorize the caller. Match the outsider response.
                        tx.rollback().await?;
                        return Ok(RequestOutcome::Forbidden);
                    };
                    community_id
                }
                _ => {
                    tx.rollback().await?;
                    return Ok(RequestOutcome::Rejected {
                        request_id,
                        code: chat_core::v2::ErrorCode::BadRequest,
                    });
                }
            };
            let owner: Option<Uuid> = sqlx::query_scalar(
                "SELECT owner_account_id FROM communities WHERE id=$1 AND deleted_at IS NULL FOR NO KEY UPDATE",
            )
            .bind(community_id)
            .fetch_optional(&mut *tx)
            .await?;
            let Some(owner) = owner else {
                tx.rollback().await?;
                return Ok(RequestOutcome::Forbidden);
            };
            let audience: Vec<Uuid> = sqlx::query_scalar(
                "SELECT m.account_id FROM community_members m JOIN accounts a ON a.id=m.account_id
                 WHERE m.community_id=$1 AND m.deleted_at IS NULL AND a.deleted_at IS NULL
                 ORDER BY m.account_id",
            )
            .bind(community_id)
            .fetch_all(&mut *tx)
            .await?;
            let policy = store::policy_access(&mut *tx, account).await?;
            let Some(community_mask) = policy.community_permissions.get(&community_id).copied()
            else {
                tx.rollback().await?;
                return Ok(RequestOutcome::Forbidden);
            };
            let access_change = match &request {
                ClientMessage::CreateCategory { .. } => false,
                ClientMessage::UpdateCategory {
                    category_id,
                    access_mode,
                    ..
                } => {
                    let old: Option<String> = sqlx::query_scalar(
                        "SELECT access_mode FROM categories WHERE id=$1 AND deleted_at IS NULL",
                    )
                    .bind(category_id)
                    .fetch_optional(&mut *tx)
                    .await?;
                    access_mode
                        .as_ref()
                        .is_some_and(|mode| old.as_ref() != Some(mode))
                }
                ClientMessage::UpdateChannel {
                    conversation_id,
                    category_id,
                    access_mode,
                    archived,
                    ..
                } => {
                    let old: Option<(Option<Uuid>, String, bool)> = sqlx::query_as("SELECT category_id, access_mode, archived_at IS NOT NULL FROM conversations WHERE id=$1 AND deleted_at IS NULL")
                        .bind(conversation_id).fetch_optional(&mut *tx).await?;
                    old.is_some_and(|(category, mode, was_archived)| {
                        category_id.is_some_and(|new| new != category)
                            || access_mode.as_ref().is_some_and(|new| *new != mode)
                            || archived.is_some_and(|new| new != was_archived)
                    })
                }
                _ => true,
            };
            let mutation = match apply_admin(
                &mut tx,
                account,
                owner,
                community_id,
                community_mask,
                &policy,
                request_id,
                &request,
            )
            .await
            {
                Ok(mutation) => mutation,
                Err(AdminFailure::Code(code)) => {
                    tx.rollback().await?;
                    return Ok(RequestOutcome::Rejected { request_id, code });
                }
            };
            let target_conversation = match &mutation.response {
                ServerMessage::ChannelCreated { conversation, .. }
                | ServerMessage::ChannelUpdated { conversation, .. } => Some(conversation.id),
                ServerMessage::ChannelDeleted {
                    conversation_id, ..
                } => Some(*conversation_id),
                _ => None,
            };
            let response = serde_json::to_value(mutation.response)?;
            let envelope = match target_conversation {
                Some(conversation_id) => {
                    json!({"conversation_id":conversation_id,"access_conversation_id":conversation_id,"response":response})
                }
                None => json!({"community_id":community_id,"response":response}),
            };
            sqlx::query(
                "UPDATE request_dedup SET response=$3 WHERE account_id=$1 AND request_id=$2",
            )
            .bind(account)
            .bind(request_id)
            .bind(envelope)
            .execute(&mut *tx)
            .await?;
            let xid: String = sqlx::query_scalar("SELECT pg_current_xact_id()::text")
                .fetch_one(&mut *tx)
                .await?;
            let xid = xid.parse()?;
            if access_change && !mutation.events.is_empty() {
                let mut entries = match registry.lock_affected(audience.clone()).await? {
                    AccessBarrier::Stale(entry) => {
                        tx.rollback().await?;
                        drop(connection);
                        drop(entry.read().await?);
                        continue;
                    }
                    AccessBarrier::Ready(entries) => entries,
                };
                let mut completion = Completion::mark(
                    &self.pool,
                    ScopeKey::Community(community_id),
                    &mut entries,
                    self.events.clone(),
                    audience.clone(),
                    xid,
                );
                tx.commit().await?;
                for &conversation in &mutation.clear_cache {
                    self.cache.clear(conversation);
                }
                #[cfg(test)]
                if let Some(gate) = &self.after_commit {
                    gate.acquire().await?.forget();
                }
                tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    completion.refresh(&mut connection, &mut entries),
                )
                .await??;
                drop(entries);
            } else {
                tx.commit().await?;
            }
            drop(connection);
            for event in mutation.events {
                let _ = self.events.send(BusEvent {
                    xid,
                    routing: event.routing,
                    audience: audience.clone(),
                    message: event.message,
                });
            }
            return Ok(RequestOutcome::Inserted {
                request_id,
                response,
            });
        }
        anyhow::bail!("access change retry limit exceeded")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::test_support::{
        Slice2Client, activate_fixture_owner, chat, mutation_reply, wt_ticket,
    };

    struct Fixture {
        chat: crate::chat::Chat,
        community: Uuid,
        owner: Uuid,
        moderator: Uuid,
        member: Uuid,
        outsider: Uuid,
        owner_role: Uuid,
        mod_role: Uuid,
        user_role: Uuid,
    }

    impl Fixture {
        async fn new(pool: PgPool) -> Self {
            let community = Uuid::now_v7();
            store::fixture_community(&pool, community, "local")
                .await
                .unwrap();
            let owner = sqlx::query_scalar("SELECT owner_account_id FROM communities WHERE id=$1")
                .bind(community)
                .fetch_one(&pool)
                .await
                .unwrap();
            activate_fixture_owner(&pool, community, owner).await;
            let moderator = Uuid::now_v7();
            let member = Uuid::now_v7();
            let outsider = Uuid::now_v7();
            for (account, kind) in [(moderator, "mod"), (member, "user"), (outsider, "")] {
                sqlx::query("INSERT INTO accounts(id,display_name) VALUES($1,$2)")
                    .bind(account)
                    .bind(kind.to_owned() + " account")
                    .execute(&pool)
                    .await
                    .unwrap();
                if !kind.is_empty() {
                    sqlx::query(
                        "INSERT INTO community_members(community_id,account_id) VALUES($1,$2)",
                    )
                    .bind(community)
                    .bind(account)
                    .execute(&pool)
                    .await
                    .unwrap();
                    sqlx::query("INSERT INTO member_roles(community_id,account_id,role_id) SELECT $1,$2,id FROM roles WHERE community_id=$1 AND system_kind IN ('user',$3) ON CONFLICT DO NOTHING")
                        .bind(community).bind(account).bind(kind).execute(&pool).await.unwrap();
                }
            }
            let role = |kind: &'static str| {
                let pool = pool.clone();
                async move {
                    sqlx::query_scalar(
                        "SELECT id FROM roles WHERE community_id=$1 AND system_kind=$2",
                    )
                    .bind(community)
                    .bind(kind)
                    .fetch_one(&pool)
                    .await
                    .unwrap()
                }
            };
            Self {
                chat: chat(pool.clone()),
                community,
                owner,
                moderator,
                member,
                outsider,
                owner_role: role("owner").await,
                mod_role: role("mod").await,
                user_role: role("user").await,
            }
        }

        async fn connect(&self, account: Uuid) -> Slice2Client {
            let (_, ticket) = wt_ticket(&self.chat, account, 3600).await;
            let mut client = Slice2Client::connect(self.chat.clone(), &ticket, false).await;
            client.finish_snapshot().await;
            client
        }
    }

    async fn request(client: &mut Slice2Client, mut payload: Value, expected: &str) -> Value {
        payload["request_id"] = json!(Uuid::now_v7());
        let reply = mutation_reply(client, payload).await;
        if matches!(
            expected,
            "forbidden" | "conflict" | "bad_request" | "not_found"
        ) {
            assert_eq!(reply["code"], expected, "{reply}");
        } else {
            assert_eq!(reply["type"], expected, "{reply}");
        }
        reply
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn category_channel_crud_and_dedup(pool: PgPool) {
        let f = Fixture::new(pool).await;
        let mut owner = f.connect(f.owner).await;
        let mut moderator = f.connect(f.moderator).await;
        let mut member = f.connect(f.member).await;
        let mut outsider = f.connect(f.outsider).await;
        let create =
            json!({"type":"create_category","community_id":f.community,"name":"  Rooms  "});
        for client in [&mut member, &mut outsider] {
            request(client, create.clone(), "forbidden").await;
        }
        let category =
            request(&mut moderator, create.clone(), "category_created").await["category"].clone();
        let cat = &category["id"];
        assert_eq!(category["name"], "Rooms");
        request(
            &mut owner,
            json!({"type":"create_category","community_id":f.community,"name":"rooms"}),
            "conflict",
        )
        .await;
        let unchanged = request(
            &mut owner,
            json!({"type":"update_category","category_id":cat}),
            "category_updated",
        )
        .await;
        assert_eq!(unchanged["category"], category);
        request(
            &mut moderator,
            json!({"type":"update_category","category_id":cat,"position":5}),
            "category_updated",
        )
        .await;
        for client in [&mut member, &mut outsider] {
            request(
                client,
                json!({"type":"update_category","category_id":cat,"name":"forbidden"}),
                "forbidden",
            )
            .await;
        }

        let create = json!({"type":"create_channel","community_id":f.community,"name":"general"});
        let channel =
            request(&mut owner, create.clone(), "channel_created").await["conversation"].clone();
        let id = &channel["id"];
        request(
            &mut moderator,
            json!({"type":"create_channel","community_id":f.community,"name":"GENERAL"}),
            "conflict",
        )
        .await;
        request(
            &mut owner,
            json!({"type":"update_channel","conversation_id":id,"category_id":Uuid::now_v7()}),
            "not_found",
        )
        .await;
        let moved = request(&mut moderator, json!({"type":"update_channel","conversation_id":id,"category_id":cat,"position":7,"archived":true}), "channel_updated").await;
        assert_eq!(moved["conversation"]["category_id"], *cat);
        assert!(!moved["conversation"]["archived_at"].is_null());
        let absent =
            json!({"type":"update_channel","request_id":Uuid::now_v7(),"conversation_id":id});
        let reply = mutation_reply(&mut moderator, absent.clone()).await;
        assert_eq!(reply["conversation"], moved["conversation"]);
        assert_eq!(mutation_reply(&mut moderator, absent.clone()).await, reply);
        let mut null = absent.clone();
        null["category_id"] = Value::Null;
        assert_eq!(
            mutation_reply(&mut moderator, null).await["code"],
            "idempotency_conflict"
        );
        let mut value = absent.clone();
        value["category_id"] = cat.clone();
        assert_eq!(
            mutation_reply(&mut moderator, value).await["code"],
            "idempotency_conflict"
        );
        let moved_back = request(&mut moderator, json!({"type":"update_channel","conversation_id":id,"category_id":null,"name":"renamed","archived":false}), "channel_updated").await;
        assert!(moved_back["conversation"]["category_id"].is_null());
        assert!(moved_back["conversation"]["archived_at"].is_null());
        for client in [&mut member, &mut outsider] {
            request(
                client,
                json!({"type":"delete_channel","conversation_id":id}),
                "forbidden",
            )
            .await;
        }
        request(
            &mut moderator,
            json!({"type":"delete_channel","conversation_id":id}),
            "channel_deleted",
        )
        .await;
        request(
            &mut owner,
            json!({"type":"create_channel","community_id":f.community,"name":"RENAMED"}),
            "channel_created",
        )
        .await;
        request(&mut owner, create, "channel_created").await;
        request(
            &mut owner,
            json!({"type":"delete_category","category_id":cat}),
            "category_deleted",
        )
        .await;
        request(
            &mut owner,
            json!({"type":"create_category","community_id":f.community,"name":"rooms"}),
            "category_created",
        )
        .await;
        request(
            &mut outsider,
            json!({"type":"update_category","category_id":cat}),
            "forbidden",
        )
        .await;
        request(
            &mut owner,
            json!({"type":"update_category","category_id":cat}),
            "not_found",
        )
        .await;
        // A completely unknown ID cannot identify a community: use the
        // outsider response even for an account with another membership.
        request(
            &mut owner,
            json!({"type":"update_category","category_id":Uuid::now_v7()}),
            "forbidden",
        )
        .await;
        request(
            &mut outsider,
            json!({"type":"update_channel","conversation_id":Uuid::now_v7()}),
            "forbidden",
        )
        .await;
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn scoped_access_and_cascades(pool: PgPool) {
        let f = Fixture::new(pool.clone()).await;
        let mut owner = f.connect(f.owner).await;
        let mut moderator = f.connect(f.moderator).await;
        let mut member = f.connect(f.member).await;
        let cat = request(
            &mut owner,
            json!({"type":"create_category","community_id":f.community,"name":"Private"}),
            "category_created",
        )
        .await["category"]["id"]
            .clone();
        let channel = request(&mut owner, json!({"type":"create_channel","community_id":f.community,"name":"private","category_id":cat}), "channel_created").await["conversation"].clone();
        let id = &channel["id"];
        let channel_id: Uuid = serde_json::from_value(id.clone()).unwrap();
        let scope = |role: Uuid, kind: &str, id: &Value, permissions: Value| json!({"type":"set_role_scope","community_id":f.community,"role_id":role,"scope_type":kind,"scope_id":id,"permissions":permissions});
        let send = json!({"type":"send_message","conversation_id":id,"body":"hello"});
        request(&mut member, send.clone(), "ack").await;
        request(
            &mut owner,
            json!({"type":"update_category","category_id":cat,"access_mode":"scoped"}),
            "category_updated",
        )
        .await;
        request(&mut member, send.clone(), "forbidden").await;
        request(&mut owner, send.clone(), "ack").await;
        request(
            &mut owner,
            scope(f.owner_role, "category", &cat, json!(["view_channel"])),
            "bad_request",
        )
        .await;
        request(
            &mut owner,
            scope(f.user_role, "category", &cat, json!(["manage_roles"])),
            "bad_request",
        )
        .await;
        request(
            &mut owner,
            scope(f.user_role, "category", &cat, json!(["view_channel"])),
            "role_scope_updated",
        )
        .await;
        assert!(
            store::policy_access(&pool, f.member)
                .await
                .unwrap()
                .visible(channel_id)
        );
        request(&mut member, send.clone(), "forbidden").await;
        request(
            &mut owner,
            scope(f.user_role, "channel", id, json!(["send_messages"])),
            "role_scope_updated",
        )
        .await;
        request(&mut member, send.clone(), "ack").await;
        request(
            &mut owner,
            scope(
                f.mod_role,
                "category",
                &cat,
                json!(["manage_channels", "view_channel"]),
            ),
            "role_scope_updated",
        )
        .await;
        request(
            &mut moderator,
            scope(
                f.user_role,
                "category",
                &cat,
                json!(["view_channel", "send_messages"]),
            ),
            "forbidden",
        )
        .await;
        // A User with scoped management cannot revoke a Mod-only grant they lack.
        request(
            &mut owner,
            scope(f.user_role, "channel", id, json!(["manage_channels"])),
            "role_scope_updated",
        )
        .await;
        request(
            &mut owner,
            scope(f.mod_role, "channel", id, json!(["send_messages"])),
            "role_scope_updated",
        )
        .await;
        request(
            &mut member,
            scope(f.mod_role, "channel", id, json!([])),
            "forbidden",
        )
        .await;
        request(
            &mut owner,
            scope(f.mod_role, "channel", id, json!([])),
            "role_scope_updated",
        )
        .await;
        request(
            &mut owner,
            scope(f.user_role, "channel", id, json!(["send_messages"])),
            "role_scope_updated",
        )
        .await;
        request(
            &mut moderator,
            scope(f.mod_role, "category", &cat, json!([])),
            "role_scope_updated",
        )
        .await;
        request(
            &mut moderator,
            json!({"type":"update_category","category_id":cat,"position":2}),
            "forbidden",
        )
        .await;
        request(
            &mut owner,
            scope(f.user_role, "channel", id, json!([])),
            "role_scope_updated",
        )
        .await;
        request(&mut member, send.clone(), "forbidden").await;
        request(
            &mut owner,
            scope(f.user_role, "channel", id, json!(["view_channel"])),
            "role_scope_updated",
        )
        .await;
        // Drain the earlier visibility changes before observing the cascade.
        let mut member = f.connect(f.member).await;
        let mut events = f.chat.events.subscribe();
        request(
            &mut owner,
            json!({"type":"delete_category","category_id":cat}),
            "category_deleted",
        )
        .await;
        loop {
            if member.next().await["type"] == "snapshot_begin" {
                member.finish_snapshot().await;
                break;
            }
        }
        let mut removed_category = false;
        let mut removed_scope = false;
        let mut moved_channel = false;
        while let Ok(event) = events.try_recv() {
            match event.message["kind"].as_str() {
                Some("category_removed") => removed_category = true,
                Some("role_scope_removed") => removed_scope = true,
                Some("conversation_upserted") => moved_channel = true,
                _ => {}
            }
        }
        assert!(removed_category && removed_scope && moved_channel);
        let (category, version): (Option<Uuid>, i64) =
            sqlx::query_as("SELECT category_id,version FROM conversations WHERE id=$1")
                .bind(channel_id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(category.is_none());
        assert!(version > channel["version"].as_i64().unwrap());
        request(&mut member, send.clone(), "ack").await;
        request(
            &mut owner,
            json!({"type":"update_channel","conversation_id":id,"access_mode":"scoped"}),
            "channel_updated",
        )
        .await;
        request(&mut member, send.clone(), "forbidden").await;
        request(
            &mut owner,
            json!({"type":"update_channel","conversation_id":id,"access_mode":"community"}),
            "channel_updated",
        )
        .await;
        request(&mut member, send.clone(), "ack").await;
        let thread = Uuid::now_v7();
        let mut tx = pool.begin().await.unwrap();
        let parent_message = messages::append_v2(&mut tx, channel_id, f.owner, "parent")
            .await
            .unwrap();
        sqlx::query("INSERT INTO conversations(id,kind,community_id,parent_id,parent_message_id,name) VALUES($1,'thread',$2,$3,$4,'thread')")
            .bind(thread).bind(f.community).bind(channel_id).bind(parent_message.message_id).execute(&mut *tx).await.unwrap();
        let thread_message = messages::append_v2(&mut tx, thread, f.owner, "thread reply")
            .await
            .unwrap();
        tx.commit().await.unwrap();
        f.chat
            .history_cache
            .insert_messages(channel_id, vec![parent_message]);
        f.chat
            .history_cache
            .insert_messages(thread, vec![thread_message]);
        request(
            &mut owner,
            json!({"type":"delete_channel","conversation_id":id}),
            "channel_deleted",
        )
        .await;
        request(&mut member, send, "forbidden").await;
        assert_eq!(f.chat.history_cache.min_seq(channel_id), None);
        assert_eq!(f.chat.history_cache.min_seq(thread), None);
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM conversations WHERE id IN ($1,$2) AND deleted_at IS NOT NULL",
        )
        .bind(channel_id)
        .bind(thread)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(count, 2);
        let scopes: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM role_scopes WHERE community_id=$1 AND deleted_at IS NULL",
        )
        .bind(f.community)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(scopes, 0);
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires the local PostgreSQL test database"]
    async fn scoped_channel_management_and_move_authority(pool: PgPool) {
        let f = Fixture::new(pool).await;
        let mut owner = f.connect(f.owner).await;
        let mut member = f.connect(f.member).await;
        let mut moderator = f.connect(f.moderator).await;
        let first = request(&mut owner, json!({"type":"create_category","community_id":f.community,"name":"first","access_mode":"scoped"}), "category_created").await["category"]["id"].clone();
        let second = request(&mut owner, json!({"type":"create_category","community_id":f.community,"name":"second","access_mode":"scoped"}), "category_created").await["category"]["id"].clone();
        let create = json!({"type":"create_channel","community_id":f.community,"category_id":first,"name":"scoped manager"});
        request(&mut moderator, create.clone(), "forbidden").await;
        // Community authority allows creation even when category authority
        // contains only visibility. The invisible first channel reply is denied.
        request(&mut owner, json!({"type":"set_role_scope","community_id":f.community,"role_id":f.mod_role,"scope_type":"category","scope_id":first,"permissions":["view_channel"]}), "role_scope_updated").await;
        request(&mut moderator, json!({"type":"create_channel","community_id":f.community,"category_id":first,"name":"visible to moderator"}), "channel_created").await;
        request(&mut moderator, json!({"type":"create_channel","community_id":f.community,"category_id":Uuid::now_v7(),"name":"missing category"}), "not_found").await;

        let grant = |category: &Value| json!({"type":"set_role_scope","community_id":f.community,"role_id":f.user_role,"scope_type":"category","scope_id":category,"permissions":["manage_channels","view_channel"]});
        let first_grant = request(&mut owner, grant(&first), "role_scope_updated").await;
        let mut events = f.chat.events.subscribe();
        let unchanged = request(&mut owner, grant(&first), "role_scope_updated").await;
        assert_eq!(unchanged["role_scope"], first_grant["role_scope"]);
        assert!(matches!(
            events.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
        request(&mut member, create, "forbidden").await;
        let channel = request(&mut owner, json!({"type":"create_channel","community_id":f.community,"category_id":first,"name":"managed channel"}), "channel_created").await["conversation"]["id"].clone();
        request(
            &mut member,
            json!({"type":"create_channel","community_id":f.community,"name":"uncategorized"}),
            "forbidden",
        )
        .await;
        let move_request =
            json!({"type":"update_channel","conversation_id":channel,"category_id":second});
        request(&mut member, move_request.clone(), "forbidden").await;
        request(&mut owner, grant(&second), "role_scope_updated").await;
        request(&mut member, move_request, "channel_updated").await;
        request(
            &mut member,
            json!({"type":"update_channel","conversation_id":channel,"category_id":null}),
            "forbidden",
        )
        .await;
        request(
            &mut member,
            json!({"type":"delete_channel","conversation_id":channel}),
            "forbidden",
        )
        .await;
        request(
            &mut owner,
            json!({"type":"update_channel","conversation_id":channel,"category_id":null}),
            "channel_updated",
        )
        .await;
    }
}
