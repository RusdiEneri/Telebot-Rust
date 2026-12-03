use std::sync::Arc;

use teloxide::prelude::*;
use teloxide::types::{
    InlineQueryResult, InlineQueryResultArticle, InputMessageContent, InputMessageContentText,
    ParseMode,
};
use tracing::warn;

use crate::agent::AgentOrchestrator;
use crate::bot::handlers::redact_telegram_token;
use crate::bot::streaming::markdown_to_telegram_html;
use crate::security::UserRateLimiter;

/// Guest Mode: menjawab panggilan `@bot <pertanyaan>` di chat mana pun via InlineQuery.
pub async fn handle_inline_query(
    bot: Bot,
    q: InlineQuery,
    orchestrator: Arc<AgentOrchestrator>,
    rate_limiter: Arc<UserRateLimiter>,
) -> anyhow::Result<()> {
    let user_id = q.from.id.0;
    let query_text = q.query.trim();

    if query_text.is_empty() {
        let help = InlineQueryResult::Article(InlineQueryResultArticle::new(
            "guest-help",
            "Tanya AI (Guest Mode)",
            InputMessageContent::Text(InputMessageContentText::new(
                "Ketik @bot <pertanyaan> untuk bertanya langsung di chat mana pun.",
            )),
        ));
        bot.answer_inline_query(q.id, vec![help]).cache_time(10).await?;
        return Ok(());
    }

    if !orchestrator.is_allowed(user_id) {
        let denied = InlineQueryResult::Article(InlineQueryResultArticle::new(
            "guest-denied",
            "Akses ditolak",
            InputMessageContent::Text(InputMessageContentText::new("Akses ditolak.")),
        ));
        bot.answer_inline_query(q.id, vec![denied]).cache_time(5).await?;
        return Ok(());
    }

    if let Err(wait_secs) = rate_limiter.check(user_id) {
        let limited = InlineQueryResult::Article(InlineQueryResultArticle::new(
            "guest-ratelimit",
            format!("Rate limit ({wait_secs}s)"),
            InputMessageContent::Text(InputMessageContentText::new(format!(
                "Terlalu banyak permintaan. Coba lagi dalam {wait_secs} detik."
            ))),
        ));
        bot.answer_inline_query(q.id, vec![limited]).cache_time(1).await?;
        return Ok(());
    }

    // Gunakan chat_id negatif terisolasi per user untuk sesi Guest Mode.
    let guest_chat_id = -(user_id as i64);
    let answer = match orchestrator
        .handle_turn(guest_chat_id, user_id, query_text, None)
        .await
    {
        Ok(res) => res,
        Err(err) => {
            let safe = redact_telegram_token(&err.to_string());
            warn!(user_id, error = %safe, "inline_query gagal");
            format!("Gagal memproses pertanyaan: {safe}")
        }
    };

    let html = markdown_to_telegram_html(&answer);
    let preview: String = answer.chars().take(100).collect();
    let article = InlineQueryResult::Article(
        InlineQueryResultArticle::new(
            format!("ans-{}", chrono::Utc::now().timestamp_millis()),
            format!("Jawaban: {preview}"),
            InputMessageContent::Text(
                InputMessageContentText::new(html).parse_mode(ParseMode::Html),
            ),
        )
        .description(preview),
    );

    bot.answer_inline_query(q.id, vec![article])
        .cache_time(0)
        .await?;
    Ok(())
}

