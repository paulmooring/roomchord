use super::*;
use crate::chat::access::AccessRegistry;
use std::collections::BTreeSet;

fn tokens(body: &str) -> BTreeSet<String> {
    let mut tokens = BTreeSet::new();
    let mut code = false;
    let mut escaped = false;
    let mut boundary = true;
    let mut chars = body.chars().peekable();
    while let Some(ch) = chars.next() {
        if escaped {
            escaped = false;
            boundary = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '`' {
            while chars.peek() == Some(&'`') {
                chars.next();
            }
            code = !code;
            boundary = true;
            continue;
        }
        if !code && boundary && ch == '@' {
            let mut username = String::new();
            while chars
                .peek()
                .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
            {
                username.push(chars.next().unwrap());
            }
            if !username.is_empty() && username.len() <= 32 {
                tokens.insert(username.to_ascii_lowercase());
            }
            if tokens.len() >= 20 {
                break;
            }
        }
        boundary = ch.is_whitespace() || matches!(ch, '(' | '[' | '{' | '>' | ',');
    }
    tokens
}

pub(super) async fn resolve(
    tx: &mut Transaction<'_, Postgres>,
    registry: &AccessRegistry,
    parent: Uuid,
    message: &chat_core::v2::Message,
) -> Result<Vec<Uuid>> {
    let names = tokens(&message.body);
    sqlx::query("UPDATE message_mentions SET active=false WHERE message_id=$1")
        .bind(message.message_id)
        .execute(&mut **tx)
        .await?;
    if names.is_empty() {
        return Ok(vec![]);
    }
    let audience = store::audience(tx, parent).await?;
    let named: Vec<String> = names
        .iter()
        .filter(|name| name.as_str() != "here" && name.as_str() != "channel")
        .cloned()
        .collect();
    let explicit: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM accounts WHERE id=ANY($1) AND username_lower=ANY($2) AND deleted_at IS NULL")
        .bind(&audience).bind(&named).fetch_all(&mut **tx).await?;
    let mut notified = vec![];
    for recipient in audience {
        if recipient == message.author_account_id
            || !(explicit.contains(&recipient)
                || names.contains("channel")
                || names.contains("here") && registry.connected(recipient))
        {
            continue;
        }
        if !store::policy_access(&mut **tx, recipient)
            .await?
            .visible(parent)
        {
            continue;
        }
        let inserted = sqlx::query("INSERT INTO message_mentions(message_id,account_id) VALUES($1,$2) ON CONFLICT DO NOTHING")
            .bind(message.message_id).bind(recipient).execute(&mut **tx).await?.rows_affected() == 1;
        if inserted {
            notified.push(recipient);
        } else {
            sqlx::query(
                "UPDATE message_mentions SET active=true WHERE message_id=$1 AND account_id=$2",
            )
            .bind(message.message_id)
            .bind(recipient)
            .execute(&mut **tx)
            .await?;
        }
    }
    Ok(notified)
}

pub(super) fn publish(
    events: &broadcast::Sender<BusEvent>,
    xid: u64,
    conversation: Uuid,
    parent: Uuid,
    message: Uuid,
    seq: i64,
    audience: Vec<Uuid>,
) {
    if audience.is_empty() {
        return;
    }
    let _ = events.send(BusEvent {xid, routing: super::super::snapshot::Audience::Conversation {entity:conversation,access:parent},audience,
        message:json!({"type":"event","kind":"message_mentioned","entity":{"type":"conversation","key":conversation},"data":{"conversation_id":conversation,"message_id":message,"seq":seq}})});
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ignores_email_urls_escaped_and_code() {
        assert_eq!(
            tokens("@paul @HERE email@ada.test https://example.test/@bob `@code` \\@ignored @paul"),
            BTreeSet::from(["here".into(), "paul".into()])
        );
    }
}
