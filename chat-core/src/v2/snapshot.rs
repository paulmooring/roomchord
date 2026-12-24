use super::*;
use std::collections::BTreeMap;

type Key = (String, String);

#[derive(Default)]
pub struct SnapshotState {
    pub account: Option<Account>,
    entities: BTreeMap<Key, Value>,
    versions: BTreeMap<Key, i64>,
    last_seq: BTreeMap<Uuid, i64>,
}

impl SnapshotState {
    pub fn entities(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.entities
            .iter()
            .map(|((kind, _), value)| (kind.as_str(), value))
    }

    pub fn last_seq(&self, conversation: Uuid) -> Option<i64> {
        self.entities
            .contains_key(&("conversation".into(), conversation.to_string()))
            .then(|| self.last_seq.get(&conversation).copied())
            .flatten()
    }

    pub fn observe_seq(&mut self, conversation: Uuid, seq: i64) {
        let current = self.last_seq.entry(conversation).or_default();
        *current = (*current).max(seq);
    }

    fn upsert(&mut self, kind: &str, mut data: Value) -> Result<(), SnapshotError> {
        let key = entity_key(kind, &data)?;
        let version = data["version"].as_i64().ok_or(SnapshotError)?;
        let sequence = if kind == "conversation" {
            let seq = data
                .as_object_mut()
                .ok_or(SnapshotError)?
                .remove("last_seq")
                .and_then(|value| value.as_i64())
                .ok_or(SnapshotError)?;
            Some((uuid(&data["id"])?, seq))
        } else {
            None
        };
        if self.versions.get(&key).is_none_or(|known| version > *known) {
            self.versions.insert(key.clone(), version);
            self.entities.insert(key, data);
        }
        if let Some((conversation, seq)) = sequence {
            self.observe_seq(conversation, seq);
        }
        Ok(())
    }

    fn add_lists(&mut self, lists: SnapshotLists) -> Result<(), SnapshotError> {
        macro_rules! add {
            ($field:ident, $kind:literal) => {
                for entity in lists.$field {
                    self.upsert(
                        $kind,
                        serde_json::to_value(entity).map_err(|_| SnapshotError)?,
                    )?;
                }
            };
        }
        add!(communities, "community");
        add!(conversations, "conversation");
        add!(participants, "participant");
        add!(memberships, "membership");
        add!(roles, "role");
        add!(read_states, "read_state");
        add!(users, "user");
        Ok(())
    }

    fn event(&mut self, message: ServerMessage) -> Result<(), SnapshotError> {
        let ServerMessage::Event {
            kind,
            entity,
            version,
            data,
        } = message
        else {
            return Ok(());
        };
        let (expected, removed) = match kind {
            EventKind::CommunityUpserted => ("community", false),
            EventKind::ConversationUpserted => ("conversation", false),
            EventKind::ConversationRemoved => ("conversation", true),
            EventKind::ParticipantUpserted => ("participant", false),
            EventKind::ParticipantRemoved => ("participant", true),
            EventKind::MembershipUpserted => ("membership", false),
            EventKind::MembershipRemoved => ("membership", true),
            EventKind::RoleUpserted => ("role", false),
            EventKind::RoleRemoved => ("role", true),
            EventKind::ReadStateUpserted => ("read_state", false),
            EventKind::UserUpserted => ("user", false),
            EventKind::UserRemoved => ("user", true),
            EventKind::MessageCreated => {
                let data = data.ok_or(SnapshotError)?;
                self.observe_seq(
                    uuid(&data["conversation_id"])?,
                    data["seq"].as_i64().ok_or(SnapshotError)?,
                );
                return Ok(());
            }
            _ => return Ok(()),
        };
        let entity = entity.ok_or(SnapshotError)?;
        if entity.kind != expected {
            return Err(SnapshotError);
        }
        let key = wire_key(expected, &entity.key)?;
        let version = version.ok_or(SnapshotError)?;
        if removed {
            if self.versions.get(&key).is_none_or(|known| version > *known) {
                self.versions.insert(key.clone(), version);
                self.entities.remove(&key);
            }
        } else {
            let data = data.ok_or(SnapshotError)?;
            if entity_key(expected, &data)? != key || data["version"].as_i64() != Some(version) {
                return Err(SnapshotError);
            }
            self.upsert(expected, data)?;
        }
        Ok(())
    }
}

fn uuid(value: &Value) -> Result<Uuid, SnapshotError> {
    serde_json::from_value(value.clone()).map_err(|_| SnapshotError)
}

fn entity_key(kind: &str, data: &Value) -> Result<Key, SnapshotError> {
    let key = match kind {
        "participant" | "membership" => data.clone(),
        "read_state" => data["conversation_id"].clone(),
        "user" => data["account_id"].clone(),
        _ => data["id"].clone(),
    };
    wire_key(kind, &key)
}

fn wire_key(kind: &str, key: &Value) -> Result<Key, SnapshotError> {
    let id = match kind {
        "participant" => format!(
            "{}/{}",
            uuid(&key["conversation_id"])?,
            uuid(&key["account_id"])?
        ),
        "membership" => format!(
            "{}/{}",
            uuid(&key["community_id"])?,
            uuid(&key["account_id"])?
        ),
        "read_state" if key.is_object() => uuid(&key["conversation_id"])?.to_string(),
        _ => uuid(key)?.to_string(),
    };
    Ok((kind.into(), id))
}

#[derive(Debug, PartialEq, Eq)]
pub struct SnapshotError;

struct Staged {
    id: Uuid,
    next_index: usize,
    state: SnapshotState,
    events: Vec<ServerMessage>,
}

/// Rust-owned v2 state reducer. A protocol error requires reconnecting.
#[derive(Default)]
pub struct SnapshotReducer {
    pub state: SnapshotState,
    staged: Option<Staged>,
}

impl SnapshotReducer {
    pub fn disconnected(&mut self) {
        self.staged = None;
    }

    pub fn receive(&mut self, message: ServerMessage) -> Result<(), SnapshotError> {
        let result = self.apply(message);
        if result.is_err() {
            self.disconnected();
        }
        result
    }

    fn apply(&mut self, message: ServerMessage) -> Result<(), SnapshotError> {
        match message {
            ServerMessage::SnapshotBegin {
                snapshot_id,
                account,
            } => {
                self.staged = Some(Staged {
                    id: snapshot_id,
                    next_index: 0,
                    state: SnapshotState {
                        account: Some(account),
                        ..Default::default()
                    },
                    events: vec![],
                });
            }
            ServerMessage::SnapshotChunk {
                snapshot_id,
                index,
                lists,
            } => {
                let stage = self.staged.as_mut().ok_or(SnapshotError)?;
                if stage.id != snapshot_id || stage.next_index != index {
                    return Err(SnapshotError);
                }
                stage.state.add_lists(lists)?;
                stage.next_index += 1;
            }
            ServerMessage::SnapshotEnd {
                snapshot_id,
                chunk_count,
            } => {
                let mut stage = self.staged.take().ok_or(SnapshotError)?;
                if stage.id != snapshot_id || stage.next_index != chunk_count {
                    return Err(SnapshotError);
                }
                for event in stage.events {
                    stage.state.event(event)?;
                }
                self.state = stage.state;
            }
            ServerMessage::SnapshotAborted { snapshot_id } => {
                if self
                    .staged
                    .as_ref()
                    .is_some_and(|stage| stage.id == snapshot_id)
                {
                    self.disconnected();
                }
            }
            ServerMessage::Event { .. } => {
                if let Some(stage) = &mut self.staged {
                    stage.events.push(message);
                } else {
                    self.state.event(message)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn replacement_and_tombstones() {
        let mut client = SnapshotReducer::default();
        let id = Uuid::from_u128(1);
        let snapshot = Uuid::from_u128(2);
        let account = json!({"account_id":id,"username":"ada","display_name":"Ada","is_instance_owner":false});
        let begin = || json!({"type":"snapshot_begin","snapshot_id":snapshot,"account":account});
        let chunk = || json!({"type":"snapshot_chunk","snapshot_id":snapshot,"index":0,"conversations":[{"id":id,"kind":"channel","version":1,"last_seq":7}]});
        let end = |count| json!({"type":"snapshot_end","snapshot_id":snapshot,"chunk_count":count});
        let upsert = || json!({"type":"event","kind":"conversation_upserted","entity":{"type":"conversation","key":id},"version":2,"data":{"id":id,"kind":"channel","version":2,"last_seq":9}});
        let removal = json!({"type":"event","kind":"conversation_removed","entity":{"type":"conversation","key":id},"version":3,"data":{}});
        let apply = |client: &mut SnapshotReducer, value| {
            client.receive(serde_json::from_value(value).unwrap())
        };
        apply(&mut client, begin()).unwrap();
        apply(&mut client, chunk()).unwrap();
        assert_eq!(client.state.entities().count(), 0);
        apply(&mut client, end(1)).unwrap();
        assert_eq!(client.state.last_seq(id), Some(7));
        apply(&mut client, removal).unwrap();
        apply(&mut client, upsert()).unwrap();
        assert_eq!(client.state.entities().count(), 0);
        apply(&mut client, begin()).unwrap();
        apply(&mut client, chunk()).unwrap();
        assert!(apply(&mut client, end(0)).is_err());
        apply(&mut client, upsert()).unwrap();
        assert_eq!(client.state.entities().count(), 0);
        apply(&mut client, begin()).unwrap();
        apply(&mut client, chunk()).unwrap();
        apply(&mut client, end(1)).unwrap();
        assert_eq!(client.state.last_seq(id), Some(7));
        apply(&mut client, upsert()).unwrap();
        assert_eq!(client.state.last_seq(id), Some(9));
    }
    #[test]
    fn message_before_conversation_upsert_preserves_watermark() {
        let mut client = SnapshotReducer::default();
        let id = Uuid::now_v7();
        let message =
            json!({"type":"event","kind":"message_created","data":{"conversation_id":id,"seq":1}});
        client
            .receive(serde_json::from_value(message).unwrap())
            .unwrap();
        assert_eq!(client.state.last_seq(id), None);
        let upsert = json!({"type":"event","kind":"conversation_upserted","entity":{"type":"conversation","key":id},"version":1,"data":{"id":id,"kind":"channel","version":1,"last_seq":0}});
        client
            .receive(serde_json::from_value(upsert).unwrap())
            .unwrap();
        assert_eq!(client.state.last_seq(id), Some(1));
    }

    #[test]
    fn independent_entity_versions_and_sequence_max() {
        let id = Uuid::from_u128(1);
        let account = Uuid::from_u128(2);
        let events = [
            json!({"type":"event","kind":"conversation_upserted","entity":{"type":"conversation","key":id},"version":9,"data":{"id":id,"kind":"channel","version":9,"last_seq":12}}),
            json!({"type":"event","kind":"read_state_upserted","entity":{"type":"read_state","key":{"conversation_id":id,"account_id":account}},"version":2,"data":{"conversation_id":id,"read_seq":4,"version":2}}),
            json!({"type":"event","kind":"community_upserted","entity":{"type":"community","key":id},"version":8,"data":{"id":id,"name":"Local","settings":{},"version":8}}),
            json!({"type":"event","kind":"membership_upserted","entity":{"type":"membership","key":{"community_id":id,"account_id":account}},"version":1,"data":{"community_id":id,"account_id":account,"role_ids":[],"version":1}}),
        ];
        for reverse in [false, true] {
            let mut client = SnapshotReducer::default();
            let mut ordered = events.clone();
            if reverse {
                ordered.reverse();
            }
            for event in ordered {
                client
                    .receive(serde_json::from_value(event).unwrap())
                    .unwrap();
            }
            assert_eq!(client.state.entities().count(), 4);
            client.state.observe_seq(id, 15);
            client
                .receive(serde_json::from_value(events[0].clone()).unwrap())
                .unwrap();
            assert_eq!(client.state.last_seq(id), Some(15));
        }
    }
}
