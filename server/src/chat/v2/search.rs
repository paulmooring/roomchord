use super::*;
use chat_core::v2::SearchMatch;

const PAGE_SIZE: usize = 30;

#[derive(Debug, PartialEq, Eq)]
struct Query {
    terms: String,
    author: Option<String>,
    channel: Option<String>,
}

fn parse(input: &str) -> Option<Query> {
    if input.len() > 512 {
        return None;
    }
    let mut result = Query {
        terms: String::new(),
        author: None,
        channel: None,
    };
    let mut quoted = false;
    let mut token = String::new();
    for ch in input.chars().chain(std::iter::once(' ')) {
        if ch == '"' {
            quoted = !quoted;
        }
        if ch.is_whitespace() && !quoted {
            if token.is_empty() {
                continue;
            }
            if let Some(value) = token.strip_prefix("from:") {
                let value = value.strip_prefix('@')?;
                if value.is_empty() || result.author.is_some() {
                    return None;
                }
                result.author = Some(value.to_lowercase());
            } else if let Some(value) = token.strip_prefix("channel:") {
                let value = value.strip_prefix('#')?;
                if value.is_empty() || result.channel.is_some() {
                    return None;
                }
                result.channel = Some(value.trim_matches('"').to_lowercase());
            } else {
                if !result.terms.is_empty() {
                    result.terms.push(' ');
                }
                result.terms.push_str(&token);
            }
            token.clear();
        } else {
            token.push(ch);
        }
    }
    if quoted || (result.terms.is_empty() && result.author.is_none() && result.channel.is_none()) {
        return None;
    }
    Some(result)
}

#[derive(sqlx::FromRow)]
struct Row {
    message_id: Uuid,
    conversation_id: Uuid,
    parent_id: Option<Uuid>,
    label: String,
    seq: i64,
    version: i64,
    author: String,
    created_at: String,
    snippet: String,
}

pub(super) async fn search(
    chat: &Chat,
    account: Uuid,
    request_id: Uuid,
    input: &str,
    include_private: bool,
    before: Option<Uuid>,
) -> Result<ServerMessage> {
    let Some(query) = parse(input) else {
        return Ok(error(ErrorCode::BadRequest, Some(request_id)));
    };
    let policy = store::policy_access(&chat.pool, account).await?;
    let visible: Vec<Uuid> = policy.visible_conversation_ids.iter().copied().collect();
    let mut rows = sqlx::query_as::<_, Row>(r#"
        SELECT m.id AS message_id, m.conversation_id, c.parent_id,
            COALESCE(p.name, CASE WHEN p.kind='dm' THEN 'Direct message' ELSE 'Group DM' END) AS label,
            m.sequence AS seq, m.version, a.display_name AS author, to_char(m.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS created_at,
            CASE WHEN $2='' THEN left(m.body,500)
                ELSE left(ts_headline('simple', m.body, websearch_to_tsquery('simple',$2),
                    'MaxWords=35, MinWords=15, StartSel=⟦, StopSel=⟧'),500) END AS snippet
        FROM messages m
        JOIN conversations c ON c.id=m.conversation_id AND c.deleted_at IS NULL
        JOIN conversations p ON p.id=COALESCE(c.parent_id,c.id) AND p.deleted_at IS NULL
        JOIN accounts a ON a.id=m.account_id
        WHERE p.id=ANY($1) AND m.deleted_at IS NULL
          AND (p.kind='channel' OR $3 AND p.kind IN ('dm','group_dm'))
          AND ($2='' OR to_tsvector('simple',m.body) @@ websearch_to_tsquery('simple',$2))
          AND ($4::text IS NULL OR a.username_lower=$4)
          AND ($5::text IS NULL OR p.kind='channel' AND lower(p.name)=$5)
          AND ($6::uuid IS NULL OR m.id<$6)
        ORDER BY m.id DESC LIMIT $7
    "#).bind(&visible).bind(&query.terms).bind(include_private).bind(&query.author).bind(&query.channel).bind(before).bind((PAGE_SIZE+1) as i64).fetch_all(&chat.pool).await?;
    let more = rows.len() > PAGE_SIZE;
    rows.truncate(PAGE_SIZE);
    let next = if more {
        rows.last().map(|row| row.message_id)
    } else {
        None
    };
    let matches = rows
        .into_iter()
        .map(|row| SearchMatch {
            message_id: row.message_id,
            conversation_id: row.conversation_id,
            parent_id: row.parent_id,
            label: row.label,
            seq: row.seq,
            version: row.version,
            author: row.author,
            created_at: row.created_at,
            snippet: row.snippet,
        })
        .collect();
    Ok(ServerMessage::SearchResults {
        request_id,
        matches,
        next,
    })
}

pub(super) async fn pins(
    chat: &Chat,
    account: Uuid,
    request_id: Uuid,
    conversation: Uuid,
) -> Result<ServerMessage> {
    let policy = store::policy_access(&chat.pool, account).await?;
    let parent: Option<Uuid> = sqlx::query_scalar(
        "SELECT coalesce(parent_id,id) FROM conversations WHERE id=$1 AND deleted_at IS NULL",
    )
    .bind(conversation)
    .fetch_optional(&chat.pool)
    .await?;
    if !parent.is_some_and(|id| policy.visible(id)) {
        return Ok(error(ErrorCode::Forbidden, Some(request_id)));
    }
    let rows = sqlx::query_as::<_, Row>(r#"
        SELECT m.id AS message_id, m.conversation_id, c.parent_id, coalesce(c.name,'Private conversation') AS label,
            m.sequence AS seq, m.version, a.display_name AS author,
            to_char(m.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"') AS created_at, left(m.body,500) AS snippet
        FROM messages m JOIN conversations c ON c.id=m.conversation_id AND c.deleted_at IS NULL
        JOIN accounts a ON a.id=m.account_id
        WHERE m.conversation_id=$1 AND m.pinned AND m.deleted_at IS NULL ORDER BY m.sequence DESC LIMIT 50
    "#).bind(conversation).fetch_all(&chat.pool).await?;
    let matches = rows
        .into_iter()
        .map(|row| SearchMatch {
            message_id: row.message_id,
            conversation_id: row.conversation_id,
            parent_id: row.parent_id,
            label: row.label,
            seq: row.seq,
            version: row.version,
            author: row.author,
            created_at: row.created_at,
            snippet: row.snippet,
        })
        .collect();
    Ok(ServerMessage::PinsListed {
        request_id,
        conversation_id: conversation,
        matches,
    })
}

pub(super) async fn mention_candidates(
    chat: &Chat,
    account: Uuid,
    request_id: Uuid,
    conversation_id: Uuid,
    query: String,
) -> Result<ServerMessage> {
    use chat_core::v2::MentionCandidate;
    if query.len() > 64 {
        return Ok(error(ErrorCode::BadRequest, Some(request_id)));
    }
    let mut tx = chat.pool.begin().await?;
    let Some(parent) = store::access_conversation(&mut *tx, conversation_id).await? else {
        return Ok(error(ErrorCode::Forbidden, Some(request_id)));
    };
    if !store::policy_access(&mut *tx, account)
        .await?
        .visible(parent)
    {
        return Ok(error(ErrorCode::Forbidden, Some(request_id)));
    }
    let audience = store::audience(&mut tx, parent).await?;
    let candidates:Vec<(Uuid,String,String)>=sqlx::query_as("SELECT id,username,display_name FROM accounts WHERE id=ANY($1) AND deleted_at IS NULL AND username IS NOT NULL AND username_lower NOT IN ('here','channel') AND (strpos(lower(username),lower($2))>0 OR strpos(lower(display_name),lower($2))>0 OR $2='') ORDER BY username_lower LIMIT 100")
        .bind(audience).bind(&query).fetch_all(&mut *tx).await?;
    let mut users = vec![];
    for (account_id, username, display_name) in candidates {
        if store::policy_access(&mut *tx, account_id)
            .await?
            .visible(parent)
        {
            users.push(MentionCandidate {
                account_id,
                username,
                display_name,
            });
        }
        if users.len() == 12 {
            break;
        }
    }
    tx.commit().await?;
    Ok(ServerMessage::MentionCandidates {
        request_id,
        conversation_id,
        query,
        users,
    })
}

pub(super) async fn locate(
    chat: &Chat,
    account: Uuid,
    request_id: Uuid,
    conversation_id: Uuid,
    message_id: Uuid,
) -> Result<ServerMessage> {
    let Some(parent) = store::access_conversation(&chat.pool, conversation_id).await? else {
        return Ok(error(ErrorCode::Forbidden, Some(request_id)));
    };
    if !store::policy_access(&chat.pool, account)
        .await?
        .visible(parent)
    {
        return Ok(error(ErrorCode::Forbidden, Some(request_id)));
    }
    let seq: Option<i64> = sqlx::query_scalar(
        "SELECT sequence FROM messages WHERE id=$1 AND conversation_id=$2 AND deleted_at IS NULL",
    )
    .bind(message_id)
    .bind(conversation_id)
    .fetch_optional(&chat.pool)
    .await?;
    let Some(seq) = seq else {
        return Ok(error(ErrorCode::NotFound, Some(request_id)));
    };
    let mut before = messages::history_v2(
        &chat.pool,
        conversation_id,
        Some(seq.saturating_add(1)),
        None,
        4,
    )
    .await?;
    before.truncate(4);
    before.reverse();
    let mut after = messages::history_v2(&chat.pool, conversation_id, None, Some(seq), 4).await?;
    after.truncate(4);
    before.append(&mut after);
    let response = ServerMessage::LocatedMessage {
        request_id,
        conversation_id,
        message_id,
        messages: before,
    };
    // The surrounding window is small, but rich metadata and escaped bodies still count towards the frame limit.
    let ServerMessage::LocatedMessage { mut messages, .. } = response else {
        unreachable!()
    };
    loop {
        let candidate = ServerMessage::LocatedMessage {
            request_id,
            conversation_id,
            message_id,
            messages: messages.clone(),
        };
        if serde_json::to_vec(&candidate)?.len() <= v2::MAX_FRAME_BYTES {
            return Ok(candidate);
        }
        if messages.last().is_some_and(|row| row.seq > seq) {
            messages.pop();
        } else if messages.first().is_some_and(|row| row.seq < seq) {
            messages.remove(0);
        } else {
            return Ok(error(ErrorCode::Internal, Some(request_id)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn combined_filters_and_quoted_terms() {
        assert_eq!(
            parse("from:@Paul channel:#general my \"cool search\"").unwrap(),
            Query {
                terms: "my \"cool search\"".into(),
                author: Some("paul".into()),
                channel: Some("general".into())
            }
        );
        for input in [
            "",
            "from:paul",
            "channel:#",
            "from:@a from:@b",
            "\"unclosed",
        ] {
            assert!(parse(input).is_none(), "{input}");
        }
    }
}
