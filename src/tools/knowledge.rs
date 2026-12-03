use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use sqlx::{Row, SqlitePool};

use crate::domain::error::ToolError;
use crate::domain::tool::{Tool, ToolContext, ToolOutput};
use crate::tools::schema_for_tool;

pub struct KnowledgeTool {
    pool: SqlitePool,
}

impl KnowledgeTool {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum KnowledgeAction {
    Search,
    Add,
    List,
    Delete,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct KnowledgeArgs {
    /// Action: search, add, list, or delete.
    pub action: KnowledgeAction,
    /// Search query (for search).
    pub query: Option<String>,
    /// Document title (for add).
    pub title: Option<String>,
    /// Document content / FAQ answer / product info (for add).
    pub content: Option<String>,
    /// Comma-separated tags (optional, for add).
    pub tags: Option<String>,
    /// Document ID (for delete).
    pub id: Option<i64>,
}

#[async_trait]
impl Tool for KnowledgeTool {
    fn name(&self) -> &str {
        "knowledge_base"
    }

    fn description(&self) -> &str {
        "Searches, lists, adds, or deletes FAQ, product info, and policy documents in the Knowledge Base."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        schema_for_tool::<KnowledgeArgs>()
    }

    async fn execute(
        &self,
        ctx: &ToolContext,
        args: serde_json::Value,
    ) -> Result<ToolOutput, ToolError> {
        let parsed: KnowledgeArgs = serde_json::from_value(args)
            .map_err(|e| ToolError::InvalidArguments(e.to_string()))?;

        match parsed.action {
            KnowledgeAction::Search => {
                let raw_q = parsed.query.as_deref().unwrap_or("").trim();
                if raw_q.is_empty() {
                    return Err(ToolError::InvalidArguments(
                        "field 'query' wajib untuk search".into(),
                    ));
                }
                // Sanitasi query FTS5 agar simbol tanda baca tidak memicu syntax error.
                let fts_query: String = raw_q
                    .split_whitespace()
                    .map(|w| {
                        let clean: String =
                            w.chars().filter(|c| c.is_alphanumeric() || *c == '_').collect();
                        clean
                    })
                    .filter(|w| !w.is_empty())
                    .collect::<Vec<_>>()
                    .join(" OR ");

                if fts_query.is_empty() {
                    return Ok(ToolOutput::ok("Tidak ada hasil yang cocok."));
                }

                let rows = sqlx::query(
                    r#"
                    SELECT d.id, d.title, d.content, d.tags
                    FROM knowledge_fts f
                    JOIN knowledge_docs d ON d.id = f.rowid
                    WHERE knowledge_fts MATCH ?
                    ORDER BY bm25(knowledge_fts)
                    LIMIT 5
                    "#,
                )
                .bind(&fts_query)
                .fetch_all(&self.pool)
                .await
                .map_err(|e| ToolError::ExecutionFailed(e.to_string()))?;

                if rows.is_empty() {
                    return Ok(ToolOutput::ok("Tidak ada dokumen cocok di Knowledge Base."));
                }
                let mut lines = Vec::with_capacity(rows.len());
                for r in rows {
                    let id: i64 = r.try_get("id").unwrap_or(0);
                    let title: String = r.try_get("title").unwrap_or_default();
                    let content: String = r.try_get("content").unwrap_or_default();
                    let tags: String = r.try_get("tags").unwrap_or_default();
                    lines.push(format!("[#{id}] {title} (tags: {tags})\n{content}"));
                }
                Ok(ToolOutput::ok(lines.join("\n---\n")))
            }
            KnowledgeAction::Add => {
                if !ctx.is_admin {
                    return Err(ToolError::PermissionDenied(
                        "hanya admin yang boleh menambah dokumen Knowledge Base".into(),
                    ));
                }
                let title = parsed
                    .title
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| ToolError::InvalidArguments("field 'title' wajib".into()))?;
                let content = parsed
                    .content
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| ToolError::InvalidArguments("field 'content' wajib".into()))?;
                let tags = parsed.tags.as_deref().unwrap_or("").trim();

                let res = sqlx::query(
                    "INSERT INTO knowledge_docs (title, content, tags) VALUES (?, ?, ?)",
                )
                .bind(title)
                .bind(content)
                .bind(tags)
                .execute(&self.pool)
                .await
                .map_err(|e| ToolError::ExecutionFailed(e.to_string()))?;

                Ok(ToolOutput::ok(format!(
                    "Dokumen #{} '{}' ditambahkan ke Knowledge Base.",
                    res.last_insert_rowid(),
                    title
                )))
            }
            KnowledgeAction::List => {
                let rows = sqlx::query(
                    "SELECT id, title, tags FROM knowledge_docs ORDER BY id DESC LIMIT 20",
                )
                .fetch_all(&self.pool)
                .await
                .map_err(|e| ToolError::ExecutionFailed(e.to_string()))?;

                if rows.is_empty() {
                    return Ok(ToolOutput::ok("Knowledge Base masih kosong."));
                }
                let lines: Vec<String> = rows
                    .into_iter()
                    .map(|r| {
                        let id: i64 = r.try_get("id").unwrap_or(0);
                        let title: String = r.try_get("title").unwrap_or_default();
                        let tags: String = r.try_get("tags").unwrap_or_default();
                        format!("#{id} — {title} [{tags}]")
                    })
                    .collect();
                Ok(ToolOutput::ok(lines.join("\n")))
            }
            KnowledgeAction::Delete => {
                if !ctx.is_admin {
                    return Err(ToolError::PermissionDenied(
                        "hanya admin yang boleh menghapus dokumen Knowledge Base".into(),
                    ));
                }
                let id = parsed
                    .id
                    .ok_or_else(|| ToolError::InvalidArguments("field 'id' wajib".into()))?;
                let res = sqlx::query("DELETE FROM knowledge_docs WHERE id = ?")
                    .bind(id)
                    .execute(&self.pool)
                    .await
                    .map_err(|e| ToolError::ExecutionFailed(e.to_string()))?;
                Ok(ToolOutput::ok(format!(
                    "Deleted {} row(s) for id #{id}.",
                    res.rows_affected()
                )))
            }
        }
    }
}

