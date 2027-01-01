#![forbid(unsafe_code)]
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

pub mod rbac;
pub use v2::{AccountTarget, Patch};

pub fn valid_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > 64
        || trimmed.chars().any(|c| c.is_ascii_control())
    {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

#[cfg(test)]
#[test]
fn name_validation() {
    assert_eq!(
        valid_name("\u{2003} Café \u{2003}").as_deref(),
        Some("Café")
    );
    assert_eq!(valid_name(&"界".repeat(64)), Some("界".repeat(64)));
    assert_eq!(valid_name(&"界".repeat(65)), None);
    assert_eq!(valid_name(" \u{2003}"), None);
    for control in (0..=31).chain([127]) {
        assert_eq!(valid_name(&format!("a{}b", char::from(control))), None);
    }
}
