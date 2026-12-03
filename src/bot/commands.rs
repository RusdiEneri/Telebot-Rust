use std::sync::Arc;

use teloxide::prelude::*;
use teloxide::types::{InlineKeyboardButton, InlineKeyboardMarkup, ParseMode};
use teloxide::utils::command::BotCommands;

use crate::agent::AgentOrchestrator;
use crate::bot::streaming::markdown_to_telegram_html;
use crate::config::Config;

#[derive(BotCommands, Clone)]
#[command(rename_rule = "lowercase", description = "Perintah yang tersedia:")]
pub enum BotCommand {
    #[command(description = "Mulai interaksi & tampilkan menu tombol")]
    Start,
    #[command(description = "Tampilkan menu tombol interaktif")]
    Menu,
    #[command(description = "Tampilkan daftar perintah")]
    Help,
    #[command(description = "Hapus riwayat percakapan chat ini")]
    Reset,
    #[command(description = "Tampilkan daftar tool yang tersedia")]
    Tools,
    #[command(description = "Tampilkan status model dan konfigurasi")]
    Status,
}

pub fn main_menu_keyboard() -> InlineKeyboardMarkup {
    InlineKeyboardMarkup::new(vec![
        vec![
            InlineKeyboardButton::callback("🧰 Daftar Tools", "menu:tools"),
            InlineKeyboardButton::callback("📊 Status Bot", "menu:status"),
        ],
        vec![
            InlineKeyboardButton::callback("⏰ Pengingat", "menu:reminders"),
            InlineKeyboardButton::callback("📚 Knowledge Base", "menu:kb"),
        ],
        vec![
            InlineKeyboardButton::callback("🧹 Reset Chat", "menu:reset"),
            InlineKeyboardButton::callback("❓ Bantuan", "menu:help"),
        ],
    ])
}

pub async fn handle_command(
    bot: Bot,
    msg: Message,
    cmd: BotCommand,
    orchestrator: Arc<AgentOrchestrator>,
    config: Arc<Config>,
) -> anyhow::Result<()> {
    let Some(user) = msg.from.as_ref() else {
        return Ok(());
    };
    let user_id = user.id.0;
    if !orchestrator.is_allowed(user_id) {
        bot.send_message(msg.chat.id, "Akses ditolak.").await?;
        return Ok(());
    }

    match cmd {
        BotCommand::Start | BotCommand::Menu => {
            let mut req = bot
                .send_message(
                    msg.chat.id,
                    "Halo! Saya asisten AI agentic berbasis NVIDIA Nemotron.\n\
                     Kirim pertanyaan langsung dengan bahasa sehari-hari, atau pilih menu di bawah:",
                )
                .reply_markup(main_menu_keyboard());
            if let Some(tid) = msg.thread_id {
                req = req.message_thread_id(tid);
            }
            req.await?;
        }
        BotCommand::Help => {
            let mut req = bot.send_message(msg.chat.id, BotCommand::descriptions().to_string());
            if let Some(tid) = msg.thread_id {
                req = req.message_thread_id(tid);
            }
            req.await?;
        }
        BotCommand::Reset => {
            orchestrator.reset_chat(msg.chat.id.0).await?;
            let mut req = bot.send_message(msg.chat.id, "Riwayat percakapan telah direset.");
            if let Some(tid) = msg.thread_id {
                req = req.message_thread_id(tid);
            }
            req.await?;
        }
        BotCommand::Tools => {
            let is_admin = orchestrator.is_admin(user_id);
            let lines: Vec<String> = orchestrator
                .tool_definitions()
                .into_iter()
                .map(|t| format!("- `{}`: {}", t.name, t.description))
                .collect();
            let text = format!(
                "**Tool aktif** (status admin: {}):\n{}",
                if is_admin { "ya" } else { "tidak" },
                lines.join("\n")
            );
            let mut req = bot
                .send_message(msg.chat.id, markdown_to_telegram_html(&text))
                .parse_mode(ParseMode::Html);
            if let Some(tid) = msg.thread_id {
                req = req.message_thread_id(tid);
            }
            req.await?;
        }
        BotCommand::Status => {
            let max_steps_str = if orchestrator.max_steps() == 0 {
                "unlimited".to_string()
            } else {
                orchestrator.max_steps().to_string()
            };
            let rate_str = if config.rate_limit_per_minute == 0 || config.rate_limit_burst == 0 {
                "unlimited".to_string()
            } else {
                format!(
                    "{}/menit (burst {})",
                    config.rate_limit_per_minute, config.rate_limit_burst
                )
            };
            let text = format!(
                "Model: {}\nMax steps: {}\nRate limit: {}\nAdmin: {}",
                orchestrator.model_name(),
                max_steps_str,
                rate_str,
                if orchestrator.is_admin(user_id) {
                    "ya"
                } else {
                    "tidak"
                }
            );
            let mut req = bot.send_message(msg.chat.id, text);
            if let Some(tid) = msg.thread_id {
                req = req.message_thread_id(tid);
            }
            req.await?;
        }
    }

    Ok(())
}
