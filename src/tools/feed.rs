use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use sqlx::{Row, SqlitePool};

use crate::domain::error::ToolError;
use crate::domain::tool::{Tool, ToolContext, ToolOutput};
use crate::tools::schema_for_tool;
use crate::tools::web_fetch::fetch_public_text;

pub struct FeedTool {
    pool: SqlitePool,
    max_output_bytes: usize,
}

impl FeedTool {
    pub fn new(pool: SqlitePool, max_output_bytes: usize) -> Self {
        Self {
            pool,
            max_output_bytes,
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FeedAction {
    Subscribe,
    List,
    Unsubscribe,
    FetchNow,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct FeedArgs {
    /// Action: subscribe, list, unsubscribe, or fetch_now.
    pub action: FeedAction,
    /// Public RSS/Atom feed URL (required for subscribe and fetch_now).
    pub url: Option<String>,
    /// Feed ID (required for unsubscribe).
    pub id: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct FeedEntry {
    pub id: String,
    pub title: String,
    pub link: String,
}

#[async_trait]
impl Tool for FeedTool {
    fn name(&self) -> &str {
        "feed_reader"
    }

    fn description(&self) -> &str {
        "Subscribes to, lists, unsubscribes from, or immediately fetches RSS/Atom feeds (YouTube, blogs, news)."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        schema_for_tool::<FeedArgs>()
    }

    async fn execute(
        &self,
        ctx: &ToolContext,
        args: serde_json::Value,
    ) -> Result<ToolOutput, ToolError> {
        let parsed: FeedArgs = serde_json::from_value(args)
            .map_err(|e| ToolError::InvalidArguments(e.to_string()))?;

        match parsed.action {
            FeedAction::Subscribe => {
                let url = parsed
                    .url
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| ToolError::InvalidArguments("field 'url' wajib".into()))?;

                let (status, xml) = fetch_public_text(url, self.max_output_bytes, 10).await?;
                if !status.is_success() {
                    return Err(ToolError::ExecutionFailed(format!(
                        "gagal mengakses feed ({status})"
                    )));
                }
                let entries = parse_feed_entries(&xml, 1);
                let latest_id = entries.first().map(|e| e.id.clone());

                sqlx::query(
                    r#"
                    INSERT INTO feeds (chat_id, thread_id, url, last_entry_id)
                    VALUES (?, ?, ?, ?)
                    ON CONFLICT(chat_id, url) DO UPDATE SET thread_id = excluded.thread_id
                    "#,
                )
                .bind(ctx.chat_id)
                .bind(ctx.thread_id)
                .bind(url)
                .bind(latest_id)
                .execute(&self.pool)
                .await
                .map_err(|e| ToolError::ExecutionFailed(e.to_string()))?;

                Ok(ToolOutput::ok(format!("Berhasil subscribe feed: {url}")))
            }
            FeedAction::List => {
                let rows = sqlx::query(
                    "SELECT id, url, last_entry_id FROM feeds WHERE chat_id = ? ORDER BY id ASC",
                )
                .bind(ctx.chat_id)
                .fetch_all(&self.pool)
                .await
                .map_err(|e| ToolError::ExecutionFailed(e.to_string()))?;

                if rows.is_empty() {
                    return Ok(ToolOutput::ok("Belum ada langganan feed di chat ini."));
                }
                let lines: Vec<String> = rows
                    .into_iter()
                    .map(|r| {
                        let id: i64 = r.try_get("id").unwrap_or(0);
                        let url: String = r.try_get("url").unwrap_or_default();
                        format!("#{id} — {url}")
                    })
                    .collect();
                Ok(ToolOutput::ok(lines.join("\n")))
            }
            FeedAction::Unsubscribe => {
                let id = parsed
                    .id
                    .ok_or_else(|| ToolError::InvalidArguments("field 'id' wajib".into()))?;
                let res = sqlx::query("DELETE FROM feeds WHERE id = ? AND chat_id = ?")
                    .bind(id)
                    .bind(ctx.chat_id)
                    .execute(&self.pool)
                    .await
                    .map_err(|e| ToolError::ExecutionFailed(e.to_string()))?;
                Ok(ToolOutput::ok(format!(
                    "Feed #{id} dihapus ({} baris).",
                    res.rows_affected()
                )))
            }
            FeedAction::FetchNow => {
                let url = parsed
                    .url
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| ToolError::InvalidArguments("field 'url' wajib".into()))?;

                let (status, xml) = fetch_public_text(url, self.max_output_bytes, 10).await?;
                if !status.is_success() {
                    return Err(ToolError::ExecutionFailed(format!(
                        "gagal mengakses feed ({status})"
                    )));
                }
                let entries = parse_feed_entries(&xml, 5);
                if entries.is_empty() {
                    return Ok(ToolOutput::ok("Tidak ditemukan item RSS/Atom pada URL ini."));
                }
                let formatted: Vec<String> = entries
                    .into_iter()
                    .map(|e| format!("- {} ({})", e.title, e.link))
                    .collect();
                Ok(ToolOutput::ok(formatted.join("\n")))
            }
        }
    }
}

pub fn parse_feed_entries(xml: &str, max_items: usize) -> Vec<FeedEntry> {
    let mut entries = Vec::new();

    // RSS <item>...</item>
    for block in xml.split("<item").skip(1) {
        if entries.len() >= max_items {
            break;
        }
        let Some(end) = block.find("</item>") else {
            continue;
        };
        let chunk = &block[..end];
        let title = extract_tag(chunk, "title").unwrap_or_else(|| "Tanpa Judul".into());
        let link = extract_tag(chunk, "link").unwrap_or_default();
        let guid = extract_tag(chunk, "guid").unwrap_or_else(|| {
            if !link.is_empty() {
                link.clone()
            } else {
                title.clone()
            }
        });
        entries.push(FeedEntry {
            id: guid,
            title,
            link,
        });
    }

    if !entries.is_empty() {
        return entries;
    }

    // Atom <entry>...</entry>
    for block in xml.split("<entry").skip(1) {
        if entries.len() >= max_items {
            break;
        }
        let Some(end) = block.find("</entry>") else {
            continue;
        };
        let chunk = &block[..end];
        let title = extract_tag(chunk, "title").unwrap_or_else(|| "Tanpa Judul".into());
        let link = extract_atom_link(chunk)
            .or_else(|| extract_tag(chunk, "link"))
            .unwrap_or_default();
        let id = extract_tag(chunk, "id").unwrap_or_else(|| {
            if !link.is_empty() {
                link.clone()
            } else {
                title.clone()
            }
        });
        entries.push(FeedEntry { id, title, link });
    }

    entries
}

fn extract_tag(chunk: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}");
    let start = chunk.find(&open)?;
    let after_open = &chunk[start + open.len()..];
    let gt = after_open.find('>')?;
    let body_start = &after_open[gt + 1..];
    let close = format!("</{tag}>");
    let end = body_start.find(&close)?;
    let raw = body_start[..end].trim();
    let cleaned = raw
        .strip_prefix("<![CDATA[")
        .and_then(|s| s.strip_suffix("]]>"))
        .unwrap_or(raw)
        .trim();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned.to_string())
    }
}

fn extract_atom_link(chunk: &str) -> Option<String> {
    let idx = chunk.find("<link")?;
    let rest = &chunk[idx..];
    let end = rest.find('>')?;
    let tag = &rest[..end];
    let href_idx = tag.find("href=")?;
    let after_eq = &tag[href_idx + 5..];
    let quote = after_eq.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let inner = &after_eq[1..];
    let close = inner.find(quote)?;
    Some(inner[..close].to_string())
}

#[cfg(test)]
mod tests {
    use super::parse_feed_entries;

    #[test]
    fn parses_rss_and_atom_entries() {
        let rss = r#"<rss><channel><item><title><![CDATA[Rilis Baru]]></title><link>https://example.com/1</link><guid>g1</guid></item></channel></rss>"#;
        let items = parse_feed_entries(rss, 5);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "Rilis Baru");
        assert_eq!(items[0].link, "https://example.com/1");

        let atom = r#"<feed><entry><title>Atom Post</title><link href="https://example.com/a"/><id>a1</id></entry></feed>"#;
        let a_items = parse_feed_entries(atom, 5);
        assert_eq!(a_items.len(), 1);
        assert_eq!(a_items[0].title, "Atom Post");
        assert_eq!(a_items[0].link, "https://example.com/a");
    }
}
