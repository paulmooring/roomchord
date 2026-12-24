use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const VERSION: u32 = 1;
pub const MAX_BODY_BYTES: usize = 4096;

#[derive(Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    Open {
        version: u32,
        token: String,
        after: i64,
    },
    Send {
        request_id: Uuid,
        body: String,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct Message {
    pub id: Uuid,
    pub sequence: i64,
    pub author: String,
    pub body: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Ready { channel: String },
    Messages { messages: Vec<Message> },
    Ack { request_id: Uuid },
    Rejected { request_id: Uuid, reason: String },
    Error { reason: String },
}

pub fn valid_body(body: &str) -> bool {
    !body.trim().is_empty() && body.len() <= MAX_BODY_BYTES && !body.contains('\0')
}

mod client;
pub use client::Client;

pub mod v2;
pub use v2::BrowserClient;
