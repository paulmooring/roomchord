//! Memory-only pending sends. Platform adapters supply a suspend-aware elapsed
//! clock (CLOCK_BOOTTIME on Linux) and a wall-clock reading (Date.now in browsers).
use super::{ClientMessage, ErrorCode, RequestStatus, ServerMessage};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

const RETRY_MS: u64 = 60 * 60 * 1000;

#[derive(Clone, Copy)]
pub struct RetryClock {
    pub elapsed_ms: u64,
    pub wall_ms: u64,
}

impl RetryClock {
    pub(super) fn expired(self, now: Self) -> bool {
        now.elapsed_ms
            .checked_sub(self.elapsed_ms)
            .is_none_or(|ms| ms >= RETRY_MS)
            || now
                .wall_ms
                .checked_sub(self.wall_ms)
                .is_none_or(|ms| ms >= RETRY_MS)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Delivery {
    NotSent,
    Pending,
    Unknown,
    Rejected,
    Sent { message_id: Uuid, seq: i64 },
}

struct Pending {
    conversation_id: Uuid,
    body: String,
    first_attempt: Option<RetryClock>,
    delivery: Delivery,
}

impl Pending {
    fn frame(&self, request_id: Uuid) -> ClientMessage {
        ClientMessage::SendMessage {
            request_id,
            conversation_id: self.conversation_id,
            body: self.body.clone(),
        }
    }
}

#[derive(Default)]
pub struct PendingRequests {
    sends: BTreeMap<Uuid, Pending>,
}

impl PendingRequests {
    pub fn retain_targets(&mut self, targets: &BTreeSet<Uuid>) {
        self.sends
            .retain(|_, pending| targets.contains(&pending.conversation_id));
    }

    pub(super) fn reconcile_cursor(&mut self, conversation_id: Uuid, cursor: i64) {
        self.sends.retain(|_, pending| {
            pending.conversation_id != conversation_id
                || !matches!(pending.delivery, Delivery::Sent { seq, .. } if seq <= cursor)
        });
    }

    pub(super) fn frame_for(&self, id: Uuid, now: RetryClock) -> Option<ClientMessage> {
        let pending = self.sends.get(&id)?;
        (matches!(pending.delivery, Delivery::NotSent | Delivery::Pending)
            && pending
                .first_attempt
                .is_none_or(|first| !first.expired(now)))
        .then(|| pending.frame(id))
    }

    pub fn delivery_view_for(&self, conversation_id: Uuid) -> Vec<serde_json::Value> {
        self.sends
            .iter()
            .filter(|(_, pending)| pending.conversation_id == conversation_id)
            .map(|(id, pending)| {
                serde_json::json!({
                    "id": id, "body": pending.body,
                    "status": match pending.delivery {
                        Delivery::NotSent => "Not sent",
                        Delivery::Pending => "Pending",
                        Delivery::Unknown => "Delivery unknown",
                        Delivery::Rejected => "Rejected",
                        Delivery::Sent { .. } => "Sent",
                    }
                })
            })
            .collect()
    }

    pub fn queue(&mut self, conversation_id: Uuid, body: String) -> Option<Uuid> {
        if !crate::valid_body(&body) {
            return None;
        }
        let id = Uuid::now_v7();
        self.sends.insert(
            id,
            Pending {
                conversation_id,
                body,
                first_attempt: None,
                delivery: Delivery::NotSent,
            },
        );
        Some(id)
    }

    /// Call only after actual transport hand-off, including uncertain hand-off.
    pub fn handed_off(&mut self, id: Uuid, now: RetryClock) {
        if let Some(pending) = self.sends.get_mut(&id) {
            pending.first_attempt.get_or_insert(now);
            if pending.delivery == Delivery::NotSent {
                pending.delivery = Delivery::Pending;
            }
        }
    }

    pub fn target(&self, id: Uuid) -> Option<Uuid> {
        self.sends.get(&id).map(|pending| pending.conversation_id)
    }

    pub fn delivery(&self, id: Uuid) -> Option<&Delivery> {
        self.sends.get(&id).map(|pending| &pending.delivery)
    }

    pub fn tick(&mut self, now: RetryClock) -> Vec<Uuid> {
        let mut expired = Vec::new();
        for (&id, pending) in &mut self.sends {
            if pending.delivery == Delivery::Pending
                && pending
                    .first_attempt
                    .is_some_and(|first| first.expired(now))
            {
                pending.delivery = Delivery::Unknown;
                expired.push(id);
            }
        }
        expired
    }

    /// Called when connected, with fresh time. Status lookups never imply
    /// non-delivery, even if the server has no row.
    pub fn reconnect(&mut self, now: RetryClock) -> Vec<ClientMessage> {
        self.tick(now);
        let mut frames = Vec::new();
        let mut status = Vec::new();
        for (&id, pending) in &self.sends {
            match pending.delivery {
                Delivery::NotSent | Delivery::Pending => frames.push(pending.frame(id)),
                Delivery::Unknown => status.push(id),
                Delivery::Sent { .. } | Delivery::Rejected => {}
            }
        }
        for batch in status.chunks(100) {
            frames.push(ClientMessage::RequestStatus {
                request_id: Uuid::now_v7(),
                request_ids: batch.to_vec(),
            });
        }
        frames
    }

    pub fn receive(&mut self, response: &ServerMessage) {
        match response {
            ServerMessage::Ack {
                request_id,
                message_id,
                seq,
            } => {
                if let Some(pending) = self.sends.get_mut(request_id) {
                    pending.delivery = Delivery::Sent {
                        message_id: *message_id,
                        seq: *seq,
                    };
                }
            }
            ServerMessage::Error {
                request_id: Some(id),
                error,
            } if !error.retryable => {
                if let Some(pending) = self.sends.get_mut(id)
                    && pending.delivery == Delivery::Pending
                {
                    pending.delivery = if matches!(
                        error.code,
                        ErrorCode::BadRequest
                            | ErrorCode::MessageTooLarge
                            | ErrorCode::Forbidden
                            | ErrorCode::NotFound
                            | ErrorCode::Conflict
                            | ErrorCode::NotReady
                    ) {
                        Delivery::Rejected
                    } else {
                        Delivery::Unknown
                    };
                }
            }
            ServerMessage::RequestStatus { results, .. } => {
                for result in results {
                    if let (RequestStatus::Completed, Some(response)) =
                        (&result.status, &result.response)
                        && matches!(response.as_ref(), ServerMessage::Ack { request_id, .. } if *request_id == result.request_id)
                    {
                        self.receive(response);
                    }
                }
            }
            _ => {}
        }
    }

    /// UI must warn that sending again may create a duplicate before calling.
    pub fn send_again(&mut self, id: Uuid) -> Option<Uuid> {
        let pending = self.sends.get(&id)?;
        if pending.delivery != Delivery::Unknown {
            return None;
        }
        self.queue(pending.conversation_id, pending.body.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clock(ms: u64) -> RetryClock {
        RetryClock {
            elapsed_ms: ms,
            wall_ms: ms,
        }
    }

    #[test]
    fn wall_clock_expiry_batches_status_and_completed_ack() {
        let mut queue = PendingRequests::default();
        let conversation = Uuid::now_v7();
        let ids: Vec<_> = (0..101)
            .map(|_| {
                let id = queue.queue(conversation, "same body".into()).unwrap();
                queue.handed_off(id, clock(0));
                id
            })
            .collect();
        let offline = queue.queue(conversation, "offline".into()).unwrap();
        let frames = queue.reconnect(RetryClock {
            elapsed_ms: 1,
            wall_ms: RETRY_MS,
        });
        assert!(
            matches!(frames[0], ClientMessage::SendMessage { request_id, .. } if request_id == offline)
        );
        let sizes: Vec<_> = frames
            .iter()
            .filter_map(|frame| match frame {
                ClientMessage::RequestStatus { request_ids, .. } => Some(request_ids.len()),
                _ => None,
            })
            .collect();
        assert_eq!(sizes, [100, 1]);
        let id = ids[0];
        let message_id = Uuid::now_v7();
        queue.receive(&ServerMessage::RequestStatus {
            request_id: Uuid::now_v7(),
            results: vec![super::super::StatusResult {
                request_id: id,
                status: RequestStatus::Completed,
                response: Some(Box::new(ServerMessage::Ack {
                    request_id: id,
                    message_id,
                    seq: 1,
                })),
            }],
        });
        assert_eq!(
            queue.delivery(id),
            Some(&Delivery::Sent { message_id, seq: 1 })
        );
        assert_eq!(queue.delivery(ids[1]), Some(&Delivery::Unknown));
        assert_eq!(queue.delivery(offline), Some(&Delivery::NotSent));
    }

    #[test]
    fn definitive_rejection_and_ack_reconcile_without_duplicate_delivery_rows() {
        let mut queue = PendingRequests::default();
        let conversation = Uuid::now_v7();
        let rejected = queue.queue(conversation, "rejected text".into()).unwrap();
        queue.handed_off(rejected, clock(1));
        queue.receive(&ServerMessage::Error {
            request_id: Some(rejected),
            error: super::super::ProtocolError::new(ErrorCode::Forbidden, "forbidden"),
        });
        assert_eq!(queue.delivery(rejected), Some(&Delivery::Rejected));
        assert!(queue.send_again(rejected).is_none());
        let accepted = queue.queue(conversation, "accepted text".into()).unwrap();
        queue.receive(&ServerMessage::Ack {
            request_id: accepted,
            message_id: Uuid::now_v7(),
            seq: 7,
        });
        queue.reconcile_cursor(conversation, 6);
        assert!(queue.delivery(accepted).is_some());
        queue.reconcile_cursor(conversation, 7);
        assert!(queue.delivery(accepted).is_none());
        assert_eq!(
            queue.delivery_view_for(conversation)[0]["body"],
            "rejected text"
        );
    }

    #[test]
    fn retry_only_within_window() {
        let mut queue = PendingRequests::default();
        let id = queue.queue(Uuid::now_v7(), "hello".into()).unwrap();
        assert!(
            matches!(queue.reconnect(clock(0))[0], ClientMessage::SendMessage { request_id, .. } if request_id == id)
        );
        assert_eq!(queue.delivery(id), Some(&Delivery::NotSent));
        queue.handed_off(id, clock(10));
        assert!(
            matches!(queue.reconnect(clock(RETRY_MS + 9))[0], ClientMessage::SendMessage { request_id, .. } if request_id == id)
        );
        assert!(matches!(
            queue.reconnect(clock(RETRY_MS + 10))[0],
            ClientMessage::RequestStatus { .. }
        ));
        assert_eq!(queue.delivery(id), Some(&Delivery::Unknown));
        let new_id = queue.send_again(id).unwrap();
        assert_ne!(new_id, id);
        queue.receive(&ServerMessage::RequestStatus {
            request_id: Uuid::now_v7(),
            results: vec![super::super::StatusResult {
                request_id: id,
                status: RequestStatus::NotFound,
                response: None,
            }],
        });
        assert_eq!(queue.delivery(id), Some(&Delivery::Unknown));
        let message_id = Uuid::now_v7();
        queue.receive(&ServerMessage::Ack {
            request_id: id,
            message_id,
            seq: 1,
        });
        assert_eq!(
            queue.delivery(id),
            Some(&Delivery::Sent { message_id, seq: 1 })
        );
    }
}

#[cfg(test)]
#[test]
fn delivery_views_and_retention_are_conversation_local() {
    let mut pending = PendingRequests::default();
    let a = Uuid::now_v7();
    let b = Uuid::now_v7();
    let c = Uuid::now_v7();
    let id = pending.queue(a, "a".into()).unwrap();
    pending.queue(b, "b".into()).unwrap();
    let revoked = pending.queue(c, "c".into()).unwrap();
    pending.retain_targets(&BTreeSet::from([a, b]));
    assert_eq!(pending.delivery_view_for(a)[0]["id"], id.to_string());
    assert_eq!(pending.delivery_view_for(b)[0]["body"], "b");
    assert!(pending.delivery(revoked).is_none());
    assert!(pending.delivery_view_for(c).is_empty());
}
