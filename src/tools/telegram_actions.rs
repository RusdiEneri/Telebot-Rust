use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use teloxide::prelude::*;
use teloxide::types::{
    ChatId, InlineKeyboardButton, InlineKeyboardMarkup, InputFile, InputPollOption, MessageId,
    ParseMode, ThreadId,
};
use teloxide::RequestError;

use crate::bot::streaming::markdown_to_telegram_html;
use crate::domain::error::ToolError;
use crate::domain::tool::{Tool, ToolContext, ToolOutput};
use crate::tools::schema_for_tool;

pub struct TelegramActionsTool {
    bot: Bot,
}

impl TelegramActionsTool {
    pub fn new(bot: Bot) -> Self {
        Self { bot }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TelegramAction {
    BuildPost,
    CreatePoll,
    CreateVoteReactions,
    ManageTopic,
    SearchSticker,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PostButton {
    pub label: String,
    pub url: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TopicOp {
    Create,
    Close,
    Reopen,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TelegramActionArgs {
    /// Action: build_post, create_poll, create_vote_reactions, manage_topic, or search_sticker.
    pub action: TelegramAction,
    /// Post content or poll question.
    pub text: Option<String>,
    /// Target chat ID or @channel username (optional, defaults to current chat; external targets require admin).
    pub target_chat: Option<String>,
    /// Inline URL buttons for build_post.
    pub buttons: Option<Vec<PostButton>>,
    /// Options for create_poll or create_vote_reactions (e.g. ["👍 Suka", "❤️ Keren"]).
    pub options: Option<Vec<String>>,
    /// Topic operation (create, close, reopen) for manage_topic.
    pub topic_op: Option<TopicOp>,
    /// Topic title (required for topic_op=create).
    pub topic_name: Option<String>,
    /// Sticker set short name (e.g. "Animals" or "HotCherry") for search_sticker.
    pub sticker_set: Option<String>,
    /// Emoji or keyword filter for search_sticker.
    pub query: Option<String>,
}

#[async_trait]
impl Tool for TelegramActionsTool {
    fn name(&self) -> &str {
        "telegram_actions"
    }

    fn description(&self) -> &str {
        "Builds formatted posts with inline buttons, creates native polls or emoji vote reactions, manages Forum Topics, and searches/sends stickers from a sticker set."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        schema_for_tool::<TelegramActionArgs>()
    }

    async fn execute(
        &self,
        ctx: &ToolContext,
        args: serde_json::Value,
    ) -> Result<ToolOutput, ToolError> {
        let parsed: TelegramActionArgs = serde_json::from_value(args)
            .map_err(|e| ToolError::InvalidArguments(e.to_string()))?;

        let target_chat_id = resolve_target_chat(ctx, parsed.target_chat.as_deref())?;

        match parsed.action {
            TelegramAction::BuildPost => {
                let text = parsed
                    .text
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| ToolError::InvalidArguments("field 'text' wajib".into()))?;

                let html = markdown_to_telegram_html(text);
                let mut req = self
                    .bot
                    .send_message(target_chat_id, html)
                    .parse_mode(ParseMode::Html);

                if let Some(tid) = ctx.thread_id.filter(|_| target_chat_id == ChatId(ctx.chat_id)) {
                    req = req.message_thread_id(ThreadId(MessageId(tid)));
                }

                if let Some(buttons) = parsed.buttons {
                    let mut rows = Vec::new();
                    for b in buttons {
                        if let Ok(url) = reqwest::Url::parse(&b.url) {
                            rows.push(vec![InlineKeyboardButton::url(b.label, url)]);
                        }
                    }
                    if !rows.is_empty() {
                        req = req.reply_markup(InlineKeyboardMarkup::new(rows));
                    }
                }

                req.await.map_err(map_tg_err)?;
                Ok(ToolOutput::ok("Postingan berhasil dikirim."))
            }
            TelegramAction::CreatePoll => {
                let question = parsed
                    .text
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| ToolError::InvalidArguments("field 'text' (pertanyaan) wajib".into()))?;
                let opts = parsed
                    .options
                    .filter(|v| v.len() >= 2)
                    .ok_or_else(|| {
                        ToolError::InvalidArguments("minimal 2 opsi diperlukan untuk poll".into())
                    })?;

                let poll_opts: Vec<InputPollOption> =
                    opts.into_iter().map(InputPollOption::new).collect();
                let mut req = self.bot.send_poll(target_chat_id, question, poll_opts);
                if let Some(tid) = ctx.thread_id.filter(|_| target_chat_id == ChatId(ctx.chat_id)) {
                    req = req.message_thread_id(ThreadId(MessageId(tid)));
                }
                req.await.map_err(map_tg_err)?;
                Ok(ToolOutput::ok("Polling native Telegram berhasil dibuat."))
            }
            TelegramAction::CreateVoteReactions => {
                let text = parsed
                    .text
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| ToolError::InvalidArguments("field 'text' wajib".into()))?;
                let opts = parsed.options.unwrap_or_else(|| {
                    vec!["👍 Suka".to_string(), "❤️ Bagus".to_string(), "👎 Kurang".to_string()]
                });
                let poll_key = format!("v{}", chrono::Utc::now().timestamp_millis());
                let buttons: Vec<InlineKeyboardButton> = opts
                    .iter()
                    .enumerate()
                    .map(|(idx, label)| {
                        InlineKeyboardButton::callback(
                            format!("{label} (0)"),
                            format!("vote:{poll_key}:{idx}:{label}"),
                        )
                    })
                    .collect();

                let html = markdown_to_telegram_html(text);
                let mut req = self
                    .bot
                    .send_message(target_chat_id, html)
                    .parse_mode(ParseMode::Html)
                    .reply_markup(InlineKeyboardMarkup::new(vec![buttons]));
                if let Some(tid) = ctx.thread_id.filter(|_| target_chat_id == ChatId(ctx.chat_id)) {
                    req = req.message_thread_id(ThreadId(MessageId(tid)));
                }
                req.await.map_err(map_tg_err)?;
                Ok(ToolOutput::ok("Vote reaction interaktif berhasil dikirim."))
            }
            TelegramAction::ManageTopic => {
                if !ctx.is_admin {
                    return Err(ToolError::PermissionDenied(
                        "manage_topic hanya untuk admin".into(),
                    ));
                }
                let op = parsed.topic_op.ok_or_else(|| {
                    ToolError::InvalidArguments("field 'topic_op' wajib (create/close/reopen)".into())
                })?;
                match op {
                    TopicOp::Create => {
                        let name = parsed
                            .topic_name
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .ok_or_else(|| {
                                ToolError::InvalidArguments("field 'topic_name' wajib untuk create".into())
                            })?;
                        let topic = self
                            .bot
                            .create_forum_topic(target_chat_id, name)
                            .await
                            .map_err(map_tg_err)?;
                        Ok(ToolOutput::ok(format!(
                            "Topik '{}' dibuat (thread_id: {}).",
                            topic.name, topic.thread_id.0 .0
                        )))
                    }
                    TopicOp::Close => {
                        let tid = ctx.thread_id.ok_or_else(|| {
                            ToolError::InvalidArguments(
                                "perintah harus dijalankan di dalam Forum Topic".into(),
                            )
                        })?;
                        self.bot
                            .close_forum_topic(target_chat_id, ThreadId(MessageId(tid)))
                            .await
                            .map_err(map_tg_err)?;
                        Ok(ToolOutput::ok(format!("Topik #{tid} ditutup.")))
                    }
                    TopicOp::Reopen => {
                        let tid = ctx.thread_id.ok_or_else(|| {
                            ToolError::InvalidArguments(
                                "perintah harus dijalankan di dalam Forum Topic".into(),
                            )
                        })?;
                        self.bot
                            .reopen_forum_topic(target_chat_id, ThreadId(MessageId(tid)))
                            .await
                            .map_err(map_tg_err)?;
                        Ok(ToolOutput::ok(format!("Topik #{tid} dibuka kembali.")))
                    }
                }
            }
            TelegramAction::SearchSticker => {
                let set_name = parsed
                    .sticker_set
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        ToolError::InvalidArguments(
                            "field 'sticker_set' (nama pack stiker Telegram, mis. 'Animals') wajib".into(),
                        )
                    })?;
                let query = parsed.query.as_deref().unwrap_or("").trim();

                let set = self
                    .bot
                    .get_sticker_set(set_name)
                    .await
                    .map_err(map_tg_err)?;

                let chosen = set
                    .stickers
                    .iter()
                    .find(|s| {
                        query.is_empty()
                            || s.emoji
                                .as_deref()
                                .is_some_and(|e| e.contains(query))
                    })
                    .or_else(|| set.stickers.first());

                let Some(sticker) = chosen else {
                    return Ok(ToolOutput::ok("Sticker set kosong."));
                };

                let mut req = self.bot.send_sticker(
                    target_chat_id,
                    InputFile::file_id(sticker.file.id.clone()),
                );
                if let Some(tid) = ctx.thread_id.filter(|_| target_chat_id == ChatId(ctx.chat_id)) {
                    req = req.message_thread_id(ThreadId(MessageId(tid)));
                }
                req.await.map_err(map_tg_err)?;
                Ok(ToolOutput::ok(format!(
                    "Stiker dari pack '{}' ({}) dikirim.",
                    set.title,
                    sticker.emoji.as_deref().unwrap_or("-")
                )))
            }
        }
    }
}

fn resolve_target_chat(ctx: &ToolContext, target: Option<&str>) -> Result<ChatId, ToolError> {
    let Some(raw) = target.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(ChatId(ctx.chat_id));
    };
    if !ctx.is_admin {
        return Err(ToolError::PermissionDenied(
            "mengirim ke chat/channel eksternal hanya untuk admin".into(),
        ));
    }
    let id = raw.parse::<i64>().map_err(|_| {
        ToolError::InvalidArguments(
            "target_chat harus berupa numeric chat_id (mis. -1001234567890)".into(),
        )
    })?;
    Ok(ChatId(id))
}

fn map_tg_err(err: RequestError) -> ToolError {
    ToolError::ExecutionFailed(format!("Telegram API error: {err}"))
}

