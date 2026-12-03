use sqlx::{Row, SqlitePool};

use crate::domain::error::MemoryError;
use crate::domain::message::{ChatMessage, Role, ToolCall};

#[derive(Clone)]
pub struct SqliteMemoryRepo {
    pool: SqlitePool,
}

impl SqliteMemoryRepo {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    pub async fn fetch_recent(
        &self,
        chat_id: i64,
        limit: usize,
    ) -> Result<Vec<ChatMessage>, MemoryError> {
        let rows = sqlx::query(
            r#"
            SELECT role, content, tool_calls_json, tool_call_id
            FROM messages
            WHERE chat_id = ?
            ORDER BY id DESC
            LIMIT ?
            "#,
        )
        .bind(chat_id)
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| MemoryError::Database(e.to_string()))?;

        let mut out = Vec::with_capacity(rows.len());
        for row in rows.into_iter().rev() {
            let role_str: String = row
                .try_get("role")
                .map_err(|e| MemoryError::Database(e.to_string()))?;
            let role = Role::from_db_str(&role_str).ok_or_else(|| {
                MemoryError::Serialization(format!("role tidak dikenal di DB: {role_str}"))
            })?;
            let content: Option<String> = row
                .try_get("content")
                .map_err(|e| MemoryError::Database(e.to_string()))?;
            let tool_calls_json: Option<String> = row
                .try_get("tool_calls_json")
                .map_err(|e| MemoryError::Database(e.to_string()))?;
            let tool_call_id: Option<String> = row
                .try_get("tool_call_id")
                .map_err(|e| MemoryError::Database(e.to_string()))?;

            let tool_calls: Option<Vec<ToolCall>> = match tool_calls_json {
                Some(raw) => Some(
                    serde_json::from_str(&raw)
                        .map_err(|e| MemoryError::Serialization(e.to_string()))?,
                ),
                None => None,
            };

            out.push(ChatMessage {
                role,
                content,
                tool_calls,
                tool_call_id,
            });
        }

        Ok(out)
    }

    pub async fn append_messages(
        &self,
        chat_id: i64,
        messages: &[ChatMessage],
    ) -> Result<(), MemoryError> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| MemoryError::Database(e.to_string()))?;

        sqlx::query(
            r#"
            INSERT INTO sessions (chat_id) VALUES (?)
            ON CONFLICT(chat_id) DO UPDATE SET
                updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
            "#,
        )
        .bind(chat_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| MemoryError::Database(e.to_string()))?;

        for msg in messages {
            let tool_calls_json = match &msg.tool_calls {
                Some(calls) => Some(
                    serde_json::to_string(calls)
                        .map_err(|e| MemoryError::Serialization(e.to_string()))?,
                ),
                None => None,
            };

            sqlx::query(
                r#"
                INSERT INTO messages (chat_id, role, content, tool_calls_json, tool_call_id)
                VALUES (?, ?, ?, ?, ?)
                "#,
            )
            .bind(chat_id)
            .bind(msg.role.as_str())
            .bind(&msg.content)
            .bind(tool_calls_json)
            .bind(&msg.tool_call_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| MemoryError::Database(e.to_string()))?;
        }

        tx.commit()
            .await
            .map_err(|e| MemoryError::Database(e.to_string()))?;
        Ok(())
    }

    pub async fn clear(&self, chat_id: i64) -> Result<(), MemoryError> {
        sqlx::query("DELETE FROM sessions WHERE chat_id = ?")
            .bind(chat_id)
            .execute(&self.pool)
            .await
            .map_err(|e| MemoryError::Database(e.to_string()))?;
        Ok(())
    }
}

