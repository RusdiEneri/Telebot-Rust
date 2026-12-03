use std::collections::VecDeque;

use async_trait::async_trait;
use dashmap::DashMap;
use sqlx::SqlitePool;

use crate::domain::error::MemoryError;
use crate::domain::memory::MemoryStore;
use crate::domain::message::{ChatMessage, Role};
use crate::memory::sqlite::SqliteMemoryRepo;

pub mod sqlite;

pub struct HybridMemoryStore {
    cache: DashMap<i64, VecDeque<ChatMessage>>,
    repo: SqliteMemoryRepo,
    max_ram_turns: usize,
}

impl HybridMemoryStore {
    pub fn new(pool: SqlitePool, max_ram_turns: usize) -> Self {
        Self {
            cache: DashMap::new(),
            repo: SqliteMemoryRepo::new(pool),
            max_ram_turns: max_ram_turns.max(1),
        }
    }

    fn trim_orphan_tool_prefix(messages: &mut VecDeque<ChatMessage>) {
        while let Some(front) = messages.front() {
            if front.role == Role::Tool {
                messages.pop_front();
            } else {
                break;
            }
        }
    }

    fn enforce_cap(&self, queue: &mut VecDeque<ChatMessage>) {
        while queue.len() > self.max_ram_turns {
            queue.pop_front();
        }
        Self::trim_orphan_tool_prefix(queue);
    }
}

#[async_trait]
impl MemoryStore for HybridMemoryStore {
    async fn get_history(
        &self,
        chat_id: i64,
        limit: usize,
    ) -> Result<Vec<ChatMessage>, MemoryError> {
        if let Some(cached) = self.cache.get(&chat_id) {
            return Ok(slice_preserving_tool_groups(&cached, limit));
        }

        let fetch_cap = self.max_ram_turns.max(limit);
        let loaded = self.repo.fetch_recent(chat_id, fetch_cap).await?;
        let mut queue: VecDeque<ChatMessage> = loaded.into();
        self.enforce_cap(&mut queue);

        let result = slice_preserving_tool_groups(&queue, limit);
        self.cache.insert(chat_id, queue);
        Ok(result)
    }

    async fn append_messages(
        &self,
        chat_id: i64,
        messages: &[ChatMessage],
    ) -> Result<(), MemoryError> {
        if messages.is_empty() {
            return Ok(());
        }
        self.repo.append_messages(chat_id, messages).await?;

        let mut entry = self.cache.entry(chat_id).or_default();
        for msg in messages {
            entry.push_back(msg.clone());
        }
        self.enforce_cap(&mut entry);
        Ok(())
    }

    async fn clear(&self, chat_id: i64) -> Result<(), MemoryError> {
        self.cache.remove(&chat_id);
        self.repo.clear(chat_id).await
    }
}

/// Mengambil maksimal `limit` pesan terbaru sambil menjaga agar pasangan
/// `Assistant(tool_calls)` dan seluruh `Role::Tool` pengikutnya tidak terpotong.
fn slice_preserving_tool_groups(queue: &VecDeque<ChatMessage>, limit: usize) -> Vec<ChatMessage> {
    if limit == 0 || queue.is_empty() {
        return Vec::new();
    }
    let total = queue.len();
    let mut start = total.saturating_sub(limit);
    while start < total {
        if queue.get(start).is_some_and(|m| m.role == Role::Tool) {
            start += 1;
        } else {
            break;
        }
    }
    queue.iter().skip(start).cloned().collect()
}

