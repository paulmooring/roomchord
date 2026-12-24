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
    reconnect: bool,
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
        self.ready = false;
        self.history = None;
    }

    pub fn send(&mut self, body: String, elapsed: f64, wall: f64) -> Option<String> {
        let target = self.conversation.filter(|_| self.ready)?;
        let id = self.pending.queue(target, body)?;
        let clock = clock(elapsed, wall);
        let frame = self.pending.reconnect(clock).into_iter().find(|frame| matches!(frame, ClientMessage::SendMessage { request_id, .. } if *request_id == id))?;
        Some(encode(&frame))
    }

    pub fn handed_off(&mut self, frame: &str, elapsed: f64, wall: f64) {
        if let Ok(ClientMessage::SendMessage { request_id, .. }) = serde_json::from_str(frame) {
            self.pending.handed_off(request_id, clock(elapsed, wall));
        }
    }

    pub fn tick(&mut self, elapsed: f64, wall: f64) -> String {
        let expired = self.pending.tick(clock(elapsed, wall));
        let frames: Vec<_> = if self.ready {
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
        let frame = self.pending.reconnect(clock(elapsed, wall)).into_iter().find(|frame|
            matches!(frame, ClientMessage::SendMessage { request_id, conversation_id, .. } if *request_id == id && Some(*conversation_id) == self.conversation))?;
        Some(encode(&frame))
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
        serde_json::json!({
            "channel": self.conversation.and_then(|id| self.reducer.state.entities().find_map(|(kind, item)| {
                (kind == "conversation" && item["id"] == id.to_string()).then(|| item["name"].as_str()).flatten()
            })).unwrap_or(""),
            "messages": messages, "ready": self.ready,
            "error": self.error, "deliveries": self.pending.delivery_view()
        }).to_string()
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
        self.pending.receive(&message);
        let completed = matches!(message, ServerMessage::SnapshotEnd { .. });
        match &message {
            ServerMessage::SnapshotBegin { .. }
            | ServerMessage::SnapshotAborted { .. }
            | ServerMessage::Event {
                kind: EventKind::ResyncRequired,
                ..
            } => {
                self.ready = false;
                self.history = None;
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
                self.error = error.message.clone();
                if request_id.is_none() || *request_id == self.history {
                    return Err(SnapshotError);
                }
            }
            _ => {}
        }
        self.reducer.receive(message)?;
        if completed {
            let previous = self.conversation;
            self.conversation = self.reducer.state.entities().find_map(|(kind, value)| {
                (kind == "conversation")
                    .then(|| serde_json::from_value(value["id"].clone()).ok())
                    .flatten()
            });
            let last = self
                .conversation
                .and_then(|id| self.reducer.state.last_seq(id))
                .unwrap_or(0);
            if previous != self.conversation || last < self.cursor || last - self.cursor > 500 {
                self.messages.clear();
                self.cursor = 0;
                self.latest = true;
            }
            self.ready = self.conversation.is_some();
            self.error.clear();
            outbound.extend(self.pending.reconnect(now).into_iter().filter(|frame| !matches!(frame, ClientMessage::SendMessage { conversation_id, .. } if Some(*conversation_id) != self.conversation)));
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
                "account_id":Uuid::now_v7(),"username":"ada","display_name":"Ada","is_instance_owner":false
            }}),
        );
        receive(
            client,
            json!({"type":"snapshot_chunk","snapshot_id":id,"index":0,"conversations":[{
                "id":conversation,"kind":"channel","community_id":null,"parent_id":null,"name":"general","version":1,"last_seq":last_seq
            }]}),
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
