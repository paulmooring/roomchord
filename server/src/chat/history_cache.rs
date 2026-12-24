use chat_core::v2::Message;
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
};
use uuid::Uuid;

pub(super) const GAP_REFRESH_THRESHOLD: i64 = 500;

#[derive(Default)]
pub struct CachedConversation {
    messages: BTreeMap<i64, Message>,
    last_seq: i64,
}

#[derive(Clone, Default)]
pub struct HistoryCache {
    entries: Arc<Mutex<HashMap<Uuid, CachedConversation>>>,
}

impl HistoryCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_cached(&self, conversation: Uuid) -> bool {
        self.min_seq(conversation).is_some()
    }

    pub fn insert_messages(&self, conversation: Uuid, messages: Vec<Message>) {
        let mut entries = self.entries.lock().unwrap();
        let entry = entries.entry(conversation).or_default();
        for message in messages {
            entry.last_seq = entry.last_seq.max(message.seq);
            entry.messages.insert(message.seq, message);
        }
    }

    pub fn update_last_seq(&self, conversation: Uuid, seq: i64) {
        let mut entries = self.entries.lock().unwrap();
        let entry = entries.entry(conversation).or_default();
        entry.last_seq = entry.last_seq.max(seq);
    }

    pub fn get_page(
        &self,
        conversation: Uuid,
        before: Option<i64>,
        after: Option<i64>,
        limit: usize,
    ) -> Option<Vec<Message>> {
        let entries = self.entries.lock().unwrap();
        let entry = entries.get(&conversation)?;
        if entry.messages.is_empty() {
            return None;
        }
        let rows = entry.messages.values().filter(|message| {
            before.is_none_or(|seq| message.seq < seq) && after.is_none_or(|seq| message.seq > seq)
        });
        Some(if after.is_some() {
            rows.take(limit).cloned().collect()
        } else {
            let mut page: Vec<_> = rows.rev().take(limit).cloned().collect();
            if before.is_none() {
                page.reverse();
            }
            page
        })
    }

    pub fn min_seq(&self, conversation: Uuid) -> Option<i64> {
        let entries = self.entries.lock().unwrap();
        entries
            .get(&conversation)?
            .messages
            .first_key_value()
            .map(|(&seq, _)| seq)
    }

    pub fn max_seq(&self, conversation: Uuid) -> Option<i64> {
        let entries = self.entries.lock().unwrap();
        entries
            .get(&conversation)?
            .messages
            .last_key_value()
            .map(|(&seq, _)| seq)
    }

    pub fn clear(&self, conversation: Uuid) {
        self.entries.lock().unwrap().remove(&conversation);
    }
}
