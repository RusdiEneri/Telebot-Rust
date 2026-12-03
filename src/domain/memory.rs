use async_trait::async_trait;

use crate::domain::error::MemoryError;
use crate::domain::message::ChatMessage;

#[async_trait]
pub trait MemoryStore: Send + Sync {
    async fn get_history(
        &self,
        chat_id: i64,
        limit: usize,
    ) -> Result<Vec<ChatMessage>, MemoryError>;

    async fn append_messages(
        &self,
        chat_id: i64,
        messages: &[ChatMessage],
    ) -> Result<(), MemoryError>;

    async fn clear(&self, chat_id: i64) -> Result<(), MemoryError>;
}

