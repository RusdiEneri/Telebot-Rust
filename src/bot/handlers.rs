use std::sync::Arc;

use teloxide::prelude::*;
use tokio::sync::mpsc;
use tracing::{error, warn};

use crate::agent::{AgentEvent, AgentOrchestrator};
use crate::bot::streaming::TelegramStreamSink;
use crate::config::Config;
use crate::security::UserRateLimiter;

pub async fn handle_message(
    bot: Bot,
    msg: Message,
    text: String,
    orchestrator: Arc<AgentOrchestrator>,
    rate_limiter: Arc<UserRateLimiter>,
    config: Arc<Config>,
) -> anyhow::Result<()> {
    // Fail-closed: abaikan pesan tanpa pengirim yang jelas (channel post / anonymous).
    let Some(user) = msg.from.as_ref() else {
        return Ok(());
    };
    let user_id = user.id.0;
    let chat_id = msg.chat.id;

    if !orchestrator.is_allowed(user_id) {
        bot.send_message(chat_id, "Akses ditolak.").await?;
        return Ok(());
    }

    if let Err(wait_secs) = rate_limiter.check(user_id) {
        bot.send_message(
            chat_id,
            format!("Terlalu banyak permintaan. Coba lagi dalam {wait_secs} detik."),
        )
        .await?;
        return Ok(());
    }

    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(());
    }

    let mut sink = TelegramStreamSink::start(bot.clone(), chat_id, config.stream_debounce_ms).await?;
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
        .handle_turn(chat_id.0, user_id, trimmed, Some(event_tx))
        .await;

    let _ = sink_task.await;

    if let Err(err) = turn_res {
        let sanitized = redact_telegram_token(&err.to_string());
        error!(chat_id = chat_id.0, user_id, error = %sanitized, "agent turn gagal");
        let _ = bot
            .send_message(chat_id, format!("Terjadi kesalahan: {sanitized}"))
            .await;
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

