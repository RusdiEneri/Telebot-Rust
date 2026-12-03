use std::time::Duration;

use chrono::Utc;
use sqlx::{Row, SqlitePool};
use teloxide::prelude::*;
use teloxide::types::{ChatId, MessageId, ParseMode, ThreadId};
use tokio::sync::watch;
use tracing::{debug, warn};

use crate::bot::handlers::redact_telegram_token;
use crate::bot::streaming::markdown_to_telegram_html;
use crate::tools::feed::parse_feed_entries;
use crate::tools::web_fetch::fetch_public_text;

pub fn spawn_background_workers(
    pool: SqlitePool,
    bot: Bot,
    max_feed_bytes: usize,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    tokio::spawn(async move {
        let mut reminder_tick = tokio::time::interval(Duration::from_secs(15));
        let mut feed_tick = tokio::time::interval(Duration::from_secs(300));
        // Lewati tick instan pertama pada feed agar startup tidak langsung membanjiri network.
        feed_tick.tick().await;

        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        debug!("background scheduler berhenti");
                        break;
                    }
                }
                _ = reminder_tick.tick() => {
                    if let Err(e) = process_due_reminders(&pool, &bot).await {
                        warn!(error = %redact_telegram_token(&e), "gagal memproses reminders");
                    }
                }
                _ = feed_tick.tick() => {
                    if let Err(e) = process_feeds(&pool, &bot, max_feed_bytes).await {
                        warn!(error = %redact_telegram_token(&e), "gagal memproses feeds");
                    }
                }
            }
        }
    });
}

async fn process_due_reminders(pool: &SqlitePool, bot: &Bot) -> Result<(), String> {
    let now_str = Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();
    let rows = sqlx::query(
        "SELECT id, chat_id, thread_id, message FROM reminders WHERE sent = 0 AND due_at <= ? ORDER BY due_at ASC LIMIT 20",
    )
    .bind(&now_str)
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;

    for row in rows {
        let id: i64 = row.try_get("id").unwrap_or(0);
        let chat_id: i64 = row.try_get("chat_id").unwrap_or(0);
        let thread_id: Option<i32> = row.try_get("thread_id").unwrap_or(None);
        let message: String = row.try_get("message").unwrap_or_default();

        let text = markdown_to_telegram_html(&format!("⏰ **Pengingat:**\n{message}"));
        let mut req = bot
            .send_message(ChatId(chat_id), text)
            .parse_mode(ParseMode::Html);
        if let Some(tid) = thread_id {
            req = req.message_thread_id(ThreadId(MessageId(tid)));
        }

        if let Err(e) = req.await {
            warn!(reminder_id = id, error = %redact_telegram_token(&e.to_string()), "gagal mengirim pengingat");
            continue;
        }

        let _ = sqlx::query("UPDATE reminders SET sent = 1 WHERE id = ?")
            .bind(id)
            .execute(pool)
            .await;
    }

    Ok(())
}

async fn process_feeds(
    pool: &SqlitePool,
    bot: &Bot,
    max_feed_bytes: usize,
) -> Result<(), String> {
    let rows = sqlx::query("SELECT id, chat_id, thread_id, url, last_entry_id FROM feeds")
        .fetch_all(pool)
        .await
        .map_err(|e| e.to_string())?;

    for row in rows {
        let id: i64 = row.try_get("id").unwrap_or(0);
        let chat_id: i64 = row.try_get("chat_id").unwrap_or(0);
        let thread_id: Option<i32> = row.try_get("thread_id").unwrap_or(None);
        let url: String = row.try_get("url").unwrap_or_default();
        let last_entry_id: Option<String> = row.try_get("last_entry_id").unwrap_or(None);

        let Ok((status, xml)) = fetch_public_text(&url, max_feed_bytes, 10).await else {
            continue;
        };
        if !status.is_success() {
            continue;
        }

        let entries = parse_feed_entries(&xml, 5);
        let Some(latest) = entries.first() else {
            continue;
        };
        if last_entry_id.as_deref() == Some(latest.id.as_str()) {
            continue;
        }

        let msg = format!(
            "📰 **Update Feed Terbaru**\n**{}**\n{}",
            latest.title, latest.link
        );
        let html = markdown_to_telegram_html(&msg);
        let mut req = bot
            .send_message(ChatId(chat_id), html)
            .parse_mode(ParseMode::Html);
        if let Some(tid) = thread_id {
            req = req.message_thread_id(ThreadId(MessageId(tid)));
        }

        if req.await.is_ok() {
            let _ = sqlx::query("UPDATE feeds SET last_entry_id = ? WHERE id = ?")
                .bind(&latest.id)
                .bind(id)
                .execute(pool)
                .await;
        }
    }

    Ok(())
}

