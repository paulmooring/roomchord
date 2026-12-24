use chat_core::v2::Message;
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
};
use uuid::Uuid;

pub(super) const GAP_REFRESH_THRESHOLD: i64 = 500;
pub(super) const MAX_CACHED_CONVERSATIONS: usize = 64;
pub(super) const MAX_CACHED_MESSAGES: usize = 1000;

#[derive(Default)]
pub struct CachedConversation {
    messages: BTreeMap<i64, Message>,
    last_seq: i64,
    last_access: u64,
}

#[derive(Default)]
struct CacheState {
    entries: HashMap<Uuid, CachedConversation>,
    // Logical access time gives every access a distinct timestamp.
    clock: u64,
}

impl CacheState {
    fn touch(&mut self, conversation: Uuid) -> &mut CachedConversation {
        self.clock += 1;
        let entry = self.entries.entry(conversation).or_default();
        entry.last_access = self.clock;
        entry
    }

    fn evict(&mut self) {
        if self.entries.len() > MAX_CACHED_CONVERSATIONS {
            let oldest = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_access);
            if let Some((&conversation, _)) = oldest {
                self.entries.remove(&conversation);
            }
        }
    }
}

#[derive(Clone, Default)]
pub struct HistoryCache {
    state: Arc<Mutex<CacheState>>,
}

impl HistoryCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_cached(&self, conversation: Uuid) -> bool {
        self.min_seq(conversation).is_some()
    }

    pub fn insert_messages(&self, conversation: Uuid, messages: Vec<Message>) {
        let mut state = self.state.lock().unwrap();
        let entry = state.touch(conversation);
        for message in messages {
            entry.last_seq = entry.last_seq.max(message.seq);
            entry.messages.insert(message.seq, message);
        }
        while entry.messages.len() > MAX_CACHED_MESSAGES {
            entry.messages.pop_first();
        }
        state.evict();
    }

    pub fn update_last_seq(&self, conversation: Uuid, seq: i64) {
        let mut state = self.state.lock().unwrap();
        let entry = state.touch(conversation);
        entry.last_seq = entry.last_seq.max(seq);
        state.evict();
    }

    pub fn get_page(
        &self,
        conversation: Uuid,
        before: Option<i64>,
        after: Option<i64>,
        limit: usize,
    ) -> Option<Vec<Message>> {
        let mut state = self.state.lock().unwrap();
        if !state.entries.contains_key(&conversation) {
            return None;
        }
        let entry = state.touch(conversation);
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
        let state = self.state.lock().unwrap();
        state
            .entries
            .get(&conversation)?
            .messages
            .first_key_value()
            .map(|(&seq, _)| seq)
    }

    pub fn max_seq(&self, conversation: Uuid) -> Option<i64> {
        let state = self.state.lock().unwrap();
        state
            .entries
            .get(&conversation)?
            .messages
            .last_key_value()
            .map(|(&seq, _)| seq)
    }

    pub fn clear(&self, conversation: Uuid) {
        self.state.lock().unwrap().entries.remove(&conversation);
    }
}
