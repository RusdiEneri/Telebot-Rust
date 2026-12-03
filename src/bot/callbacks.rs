use std::sync::Arc;

use sqlx::{Row, SqlitePool};
use teloxide::prelude::*;
use teloxide::types::{InlineKeyboardButton, InlineKeyboardMarkup, ParseMode};

use crate::agent::AgentOrchestrator;
use crate::bot::commands::{main_menu_keyboard, BotCommand};
use crate::bot::streaming::markdown_to_telegram_html;
use crate::config::Config;
use teloxide::utils::command::BotCommands;

pub async fn handle_callback(
    bot: Bot,
    q: CallbackQuery,
    orchestrator: Arc<AgentOrchestrator>,
    config: Arc<Config>,
    pool: SqlitePool,
) -> anyhow::Result<()> {
    let user_id = q.from.id.0;
    if !orchestrator.is_allowed(user_id) {
        bot.answer_callback_query(q.id).text("Akses ditolak.").await?;
        return Ok(());
    }

    let Some(data) = q.data.as_deref() else {
        bot.answer_callback_query(q.id).await?;
        return Ok(());
    };

    if let Some(action) = data.strip_prefix("menu:") {
        let (chat_id, msg_id) = match q.regular_message() {
            Some(m) => (m.chat.id, m.id),
            None => {
                bot.answer_callback_query(q.id).await?;
                return Ok(());
            }
        };
        let reply_text = match action {
            "tools" => {
                let is_admin = orchestrator.is_admin(user_id);
                let lines: Vec<String> = orchestrator
                    .tool_definitions()
                    .into_iter()
                    .map(|t| format!("- `{}`: {}", t.name, t.description))
                    .collect();
                format!(
                    "**Tool aktif** (admin: {}):\n{}",
                    if is_admin { "ya" } else { "tidak" },
                    lines.join("\n")
                )
            }
            "status" => {
                let max_steps_str = if orchestrator.max_steps() == 0 {
                    "unlimited".to_string()
                } else {
                    orchestrator.max_steps().to_string()
                };
                format!(
                    "**Status Bot**\n- Model: `{}`\n- Max steps: `{}`\n- Admin: `{}`",
                    orchestrator.model_name(),
                    max_steps_str,
                    if orchestrator.is_admin(user_id) { "ya" } else { "tidak" }
                )
            }
            "reminders" => {
                let rows = sqlx::query(
                    "SELECT id, message, due_at FROM reminders WHERE chat_id = ? AND sent = 0 ORDER BY due_at ASC LIMIT 10",
                )
                .bind(chat_id.0)
                .fetch_all(&pool)
                .await
                .unwrap_or_default();
                if rows.is_empty() {
                    "Tidak ada pengingat aktif. Ketik saja misal: *\"Ingatkan saya 10 menit lagi cek server\"*.".to_string()
                } else {
                    let items: Vec<String> = rows
                        .into_iter()
                        .map(|r| {
                            let id: i64 = r.try_get("id").unwrap_or(0);
                            let due: String = r.try_get("due_at").unwrap_or_default();
                            let m: String = r.try_get("message").unwrap_or_default();
                            format!("- `#{id}` [{due}] {m}")
                        })
                        .collect();
                    format!("**Pengingat Aktif:**\n{}", items.join("\n"))
                }
            }
            "kb" => {
                let rows = sqlx::query("SELECT id, title FROM knowledge_docs ORDER BY id DESC LIMIT 10")
                    .fetch_all(&pool)
                    .await
                    .unwrap_or_default();
                if rows.is_empty() {
                    "Knowledge Base masih kosong. Admin dapat menambah FAQ/info produk lewat chat.".to_string()
                } else {
                    let items: Vec<String> = rows
                        .into_iter()
                        .map(|r| {
                            let id: i64 = r.try_get("id").unwrap_or(0);
                            let title: String = r.try_get("title").unwrap_or_default();
                            format!("- `#{id}` {title}")
                        })
                        .collect();
                    format!("**Dokumen Knowledge Base:**\n{}", items.join("\n"))
                }
            }
            "reset" => {
                orchestrator.reset_chat(chat_id.0).await?;
                "Riwayat percakapan chat ini telah direset.".to_string()
            }
            "help" => BotCommand::descriptions().to_string(),
            _ => format!("Menu tidak dikenal (rate limit: {}/menit).", config.rate_limit_per_minute),
        };

        bot.answer_callback_query(q.id).await?;
        bot.edit_message_text(chat_id, msg_id, markdown_to_telegram_html(&reply_text))
            .parse_mode(ParseMode::Html)
            .reply_markup(main_menu_keyboard())
            .await?;
        return Ok(());
    }

    // VoteBot / LikeBot: format callback "vote:<poll_key>:<option_idx>:<option_label>"
    if let Some(rest) = data.strip_prefix("vote:") {
        let parts: Vec<&str> = rest.splitn(3, ':').collect();
        if parts.len() == 3 {
            let poll_key = parts[0];
            let opt_idx: i64 = parts[1].parse().unwrap_or(0);
            let opt_label = parts[2];

            if let Some(msg) = q.regular_message() {
                sqlx::query(
                    r#"
                    INSERT INTO poll_votes (poll_key, chat_id, user_id, option_idx, option_label)
                    VALUES (?, ?, ?, ?, ?)
                    ON CONFLICT(poll_key, user_id) DO UPDATE SET
                        option_idx = excluded.option_idx,
                        option_label = excluded.option_label
                    "#,
                )
                .bind(poll_key)
                .bind(msg.chat.id.0)
                .bind(user_id as i64)
                .bind(opt_idx)
                .bind(opt_label)
                .execute(&pool)
                .await?;

                let counts = sqlx::query(
                    "SELECT option_idx, COUNT(*) AS cnt FROM poll_votes WHERE poll_key = ? GROUP BY option_idx",
                )
                .bind(poll_key)
                .fetch_all(&pool)
                .await?;

                let mut count_map = std::collections::HashMap::new();
                for r in counts {
                    let idx: i64 = r.try_get("option_idx").unwrap_or(0);
                    let cnt: i64 = r.try_get("cnt").unwrap_or(0);
                    count_map.insert(idx, cnt);
                }

                if let Some(markup) = msg.reply_markup() {
                    let new_rows: Vec<Vec<InlineKeyboardButton>> = markup
                        .inline_keyboard
                        .iter()
                        .map(|row| {
                            row.iter()
                                .map(|btn| {
                                    if let teloxide::types::InlineKeyboardButtonKind::CallbackData(cb) =
                                        &btn.kind
                                    {
                                        if let Some(r) = cb.strip_prefix("vote:") {
                                            let p: Vec<&str> = r.splitn(3, ':').collect();
                                            if p.len() == 3 {
                                                let idx: i64 = p[1].parse().unwrap_or(0);
                                                let c = count_map.get(&idx).copied().unwrap_or(0);
                                                return InlineKeyboardButton::callback(
                                                    format!("{} ({c})", p[2]),
                                                    cb.clone(),
                                                );
                                            }
                                        }
                                    }
                                    btn.clone()
                                })
                                .collect()
                        })
                        .collect();

                    let _ = bot
                        .edit_message_reply_markup(msg.chat.id, msg.id)
                        .reply_markup(InlineKeyboardMarkup::new(new_rows))
                        .await;
                }
            }
            bot.answer_callback_query(q.id)
                .text(format!("Suara Anda tercatat: {opt_label}"))
                .await?;
            return Ok(());
        }
    }

    bot.answer_callback_query(q.id).await?;
    Ok(())
}
