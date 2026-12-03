use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use schemars::JsonSchema;
use serde::Deserialize;
use sqlx::{Row, SqlitePool};

use crate::domain::error::ToolError;
use crate::domain::tool::{Tool, ToolContext, ToolOutput};
use crate::tools::schema_for_tool;

pub struct ReminderTool {
    pool: SqlitePool,
}

impl ReminderTool {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReminderAction {
    Create,
    List,
    Cancel,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ReminderArgs {
    /// Action: create, list, or cancel.
    pub action: ReminderAction,
    /// Reminder message text (required for create).
    pub message: Option<String>,
    /// Delay in seconds from now (optional for create, e.g. 300 for 5 minutes).
    pub delay_seconds: Option<i64>,
    /// ISO-8601 UTC timestamp (optional alternative to delay_seconds, e.g. "2026-12-03T09:00:00Z").
    pub due_at_iso: Option<String>,
    /// Reminder ID (required for cancel).
    pub id: Option<i64>,
}

#[async_trait]
impl Tool for ReminderTool {
    fn name(&self) -> &str {
        "reminder"
    }

    fn description(&self) -> &str {
        "Creates, lists, or cancels scheduled reminders for the current chat."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        schema_for_tool::<ReminderArgs>()
    }

    async fn execute(
        &self,
        ctx: &ToolContext,
        args: serde_json::Value,
    ) -> Result<ToolOutput, ToolError> {
        let parsed: ReminderArgs = serde_json::from_value(args)
            .map_err(|e| ToolError::InvalidArguments(e.to_string()))?;

        match parsed.action {
            ReminderAction::Create => {
                let msg = parsed
                    .message
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| ToolError::InvalidArguments("field 'message' wajib".into()))?;

                let due_dt: DateTime<Utc> = if let Some(secs) = parsed.delay_seconds {
                    if secs <= 0 {
                        return Err(ToolError::InvalidArguments(
                            "delay_seconds harus > 0".into(),
                        ));
                    }
                    Utc::now() + Duration::seconds(secs)
                } else if let Some(iso) = parsed.due_at_iso.as_deref() {
                    DateTime::parse_from_rfc3339(iso.trim())
                        .map(|d| d.with_timezone(&Utc))
                        .map_err(|e| {
                            ToolError::InvalidArguments(format!("due_at_iso tidak valid: {e}"))
                        })?
                } else {
                    return Err(ToolError::InvalidArguments(
                        "isi 'delay_seconds' atau 'due_at_iso'".into(),
                    ));
                };

                let due_str = due_dt.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();
                let res = sqlx::query(
                    "INSERT INTO reminders (chat_id, thread_id, user_id, message, due_at) VALUES (?, ?, ?, ?, ?)",
                )
                .bind(ctx.chat_id)
                .bind(ctx.thread_id)
                .bind(ctx.user_id as i64)
                .bind(msg)
                .bind(&due_str)
                .execute(&self.pool)
                .await
                .map_err(|e| ToolError::ExecutionFailed(e.to_string()))?;

                Ok(ToolOutput::ok(format!(
                    "Pengingat #{} dijadwalkan pada {due_str}: {msg}",
                    res.last_insert_rowid()
                )))
            }
            ReminderAction::List => {
                let rows = sqlx::query(
                    "SELECT id, message, due_at FROM reminders WHERE chat_id = ? AND sent = 0 ORDER BY due_at ASC LIMIT 20",
                )
                .bind(ctx.chat_id)
                .fetch_all(&self.pool)
                .await
                .map_err(|e| ToolError::ExecutionFailed(e.to_string()))?;

                if rows.is_empty() {
                    return Ok(ToolOutput::ok("Tidak ada pengingat aktif."));
                }
                let lines: Vec<String> = rows
                    .into_iter()
                    .map(|r| {
                        let id: i64 = r.try_get("id").unwrap_or(0);
                        let due: String = r.try_get("due_at").unwrap_or_default();
                        let msg: String = r.try_get("message").unwrap_or_default();
                        format!("#{id} [{due}] {msg}")
                    })
                    .collect();
                Ok(ToolOutput::ok(lines.join("\n")))
            }
            ReminderAction::Cancel => {
                let id = parsed
                    .id
                    .ok_or_else(|| ToolError::InvalidArguments("field 'id' wajib".into()))?;
                let res = sqlx::query(
                    "DELETE FROM reminders WHERE id = ? AND chat_id = ? AND sent = 0",
                )
                .bind(id)
                .bind(ctx.chat_id)
                .execute(&self.pool)
                .await
                .map_err(|e| ToolError::ExecutionFailed(e.to_string()))?;
                Ok(ToolOutput::ok(format!(
                    "Pengingat #{id} dibatalkan ({} baris dihapus).",
                    res.rows_affected()
                )))
            }
        }
    }
}

