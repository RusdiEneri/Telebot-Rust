use std::sync::Arc;

use sqlx::SqlitePool;
use teloxide::prelude::*;
use tokio::sync::mpsc;
use tracing::{error, warn};

use crate::agent::{AgentEvent, AgentOrchestrator};
use crate::bot::group::{
    is_likely_spam, load_group_settings, should_reply_in_group, BotIdentity,
};
use crate::bot::streaming::TelegramStreamSink;
use crate::config::Config;
use crate::security::UserRateLimiter;

#[allow(clippy::too_many_arguments)]
pub async fn handle_message(
    bot: Bot,
    msg: Message,
    text: String,
    orchestrator: Arc<AgentOrchestrator>,
    rate_limiter: Arc<UserRateLimiter>,
    config: Arc<Config>,
    pool: SqlitePool,
    bot_identity: Arc<BotIdentity>,
) -> anyhow::Result<()> {
    // Fail-closed: abaikan pesan tanpa pengirim yang jelas (channel post / anonymous).
    let Some(user) = msg.from.as_ref() else {
        return Ok(());
    };
    let user_id = user.id.0;
    let chat_id = msg.chat.id;
    let thread_id = msg.thread_id;

    let is_group = msg.chat.is_group() || msg.chat.is_supergroup();
    if is_group {
        let settings = load_group_settings(&pool, chat_id.0).await;
        if settings.moderation_enabled && !orchestrator.is_admin(user_id) && is_likely_spam(&text) {
            let _ = bot.delete_message(chat_id, msg.id).await;
            return Ok(());
        }
        if !should_reply_in_group(&msg, &text, &bot_identity, &settings) {
            return Ok(());
        }
    }

    if !orchestrator.is_allowed(user_id) {
        let mut req = bot.send_message(chat_id, "Akses ditolak.");
        if let Some(tid) = thread_id {
            req = req.message_thread_id(tid);
        }
        req.await?;
        return Ok(());
    }

    if let Err(wait_secs) = rate_limiter.check(user_id) {
        let mut req = bot.send_message(
            chat_id,
            format!("Terlalu banyak permintaan. Coba lagi dalam {wait_secs} detik."),
        );
        if let Some(tid) = thread_id {
            req = req.message_thread_id(tid);
        }
        req.await?;
        return Ok(());
    }

    // Bersihkan mention @bot_username di awal pesan grup agar prompt lebih bersih.
    let cleaned_text = if is_group && !bot_identity.username.is_empty() {
        let mention = format!("@{}", bot_identity.username);
        text.replace(&mention, "").trim().to_string()
    } else {
        text.trim().to_string()
    };
    if cleaned_text.is_empty() {
        return Ok(());
    }

    let mut sink =
        TelegramStreamSink::start(bot.clone(), chat_id, thread_id, config.stream_debounce_ms)
            .await?;
    let (event_tx, mut event_rx) = mpsc::channel::<AgentEvent>(128);

    let sink_task = tokio::spawn(async move {
        while let Some(ev) = event_rx.recv().await {
            if let Err(e) = sink.on_event(ev).await {
                let sanitized = redact_telegram_token(&e.to_string());
                warn!(error = %sanitized, "gagal memperbarui pesan streaming Telegram");
            }
        }
        if let Err(e) = sink.finish().await {
            let sanitized = redact_telegram_token(&e.to_string());
            warn!(error = %sanitized, "gagal flush pesan final Telegram");
        }
    });

    let turn_res = orchestrator
        .handle_turn_with_thread(
            chat_id.0,
            thread_id.map(|t| t.0 .0),
            user_id,
            &cleaned_text,
            Some(event_tx),
        )
        .await;

    let _ = sink_task.await;

    if let Err(err) = turn_res {
        let sanitized = redact_telegram_token(&err.to_string());
        error!(chat_id = chat_id.0, user_id, error = %sanitized, "agent turn gagal");
        let mut req = bot.send_message(chat_id, format!("Terjadi kesalahan: {sanitized}"));
        if let Some(tid) = thread_id {
            req = req.message_thread_id(tid);
        }
        let _ = req.await;
    }

    Ok(())
}

/// Menghapus bot token dari URL API Telegram (`https://api.telegram.org/bot<TOKEN>/...`)
/// agar tidak bocor ke log atau pesan error.
pub fn redact_telegram_token(input: &str) -> String {
    let marker = "/bot";
    let mut out = String::with_capacity(input.len());
    let mut rest = input;

    while let Some(pos) = rest.find(marker) {
        out.push_str(&rest[..pos + marker.len()]);
        let after = &rest[pos + marker.len()..];
        if let Some(slash) = after.find('/') {
            let candidate = &after[..slash];
            if candidate.contains(':')
                && candidate
                    .split(':')
                    .next()
                    .is_some_and(|digits| !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()))
            {
                out.push_str("[REDACTED]");
                rest = &after[slash..];
                continue;
            }
        }
        rest = after;
    }
    out.push_str(rest);
    out
}
