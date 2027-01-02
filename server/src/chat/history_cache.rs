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
            if entry
                .messages
                .get(&message.seq)
                .is_none_or(|current| message.version > current.version)
            {
                entry.messages.insert(message.seq, message);
            }
        }
        while entry.messages.len() > MAX_CACHED_MESSAGES {
            entry.messages.pop_first();
        }
        state.evict();
    }

    #[allow(dead_code)]
    pub fn apply_edit(&self, conversation: Uuid, message: &Message) {
        let mut state = self.state.lock().unwrap();
        if let Some(current) = state
            .entries
            .get_mut(&conversation)
            .and_then(|entry| entry.messages.get_mut(&message.seq))
            && current.message_id == message.message_id
            && message.version > current.version
        {
            *current = message.clone();
        }
    }

    #[allow(dead_code)]
    pub fn apply_delete(
        &self,
        conversation: Uuid,
        message_id: Uuid,
        seq: i64,
        deleted_at: &str,
        version: i64,
    ) {
        let mut state = self.state.lock().unwrap();
        if let Some(current) = state
            .entries
            .get_mut(&conversation)
            .and_then(|entry| entry.messages.get_mut(&seq))
            && current.message_id == message_id
            && version > current.version
        {
            current.body.clear();
            current.reactions.clear();
            current.pinned = false;
            current.deleted_at = Some(deleted_at.to_owned());
            current.version = version;
        }
    }

    pub fn reconcile_page(&self, conversation: Uuid, rows: &mut [Message]) {
        self.reconcile(conversation, rows, false);
    }

    pub fn refresh_page(&self, conversation: Uuid, rows: &mut [Message]) {
        self.reconcile(conversation, rows, true);
    }

    fn reconcile(&self, conversation: Uuid, rows: &mut [Message], refresh: bool) {
        let mut state = self.state.lock().unwrap();
        let entry = state.touch(conversation);
        for row in rows.iter_mut() {
            if let Some(current) = entry.messages.get(&row.seq)
                && current.version >= row.version
            {
                *row = current.clone();
            } else {
                entry.messages.insert(row.seq, row.clone());
            }
            entry.last_seq = entry.last_seq.max(row.seq);
        }
        if refresh {
            entry
                .messages
                .retain(|seq, _| rows.iter().any(|row| row.seq == *seq));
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
        self.clear_conversation(conversation);
    }

    pub fn clear_conversation(&self, conversation: Uuid) {
        self.state.lock().unwrap().entries.remove(&conversation);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(conversation: Uuid, version: i64) -> Message {
        Message {
            message_id: Uuid::now_v7(),
            conversation_id: conversation,
            seq: 1,
            author_account_id: Uuid::now_v7(),
            body: "original".into(),
            created_at: "2026-12-30T00:00:00Z".into(),
            edited_at: None,
            deleted_at: None,
            version,
            author_display_name: None,
            reactions: Default::default(),
            pinned: false,
        }
    }

    #[test]
    fn edits_and_deletes_survive_stale_pages_and_events() {
        let cache = HistoryCache::new();
        let conversation = Uuid::now_v7();
        let original = message(conversation, 1);
        let mut edited = original.clone();
        edited.version = 2;
        edited.body = "edited".into();
        cache.apply_edit(conversation, &edited);
        assert!(!cache.is_cached(conversation));
        cache.insert_messages(conversation, vec![original.clone()]);
        cache.apply_edit(conversation, &edited);
        let mut page = vec![original.clone()];
        cache.reconcile_page(conversation, &mut page);
        assert_eq!(page[0].body, "edited");
        assert_eq!(page[0].version, 2);
        cache.apply_delete(
            conversation,
            original.message_id,
            1,
            "2026-12-30T00:01:00Z",
            3,
        );
        cache.apply_edit(conversation, &edited);
        cache.insert_messages(conversation, vec![original]);
        cache.refresh_page(conversation, &mut page);
        assert_eq!(page[0].version, 3);
        assert!(page[0].body.is_empty());
        assert!(page[0].deleted_at.is_some());
        cache.clear_conversation(conversation);
        assert!(!cache.is_cached(conversation));
    }
}
