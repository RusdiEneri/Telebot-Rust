use sqlx::{Row, SqlitePool};
use teloxide::prelude::*;
use teloxide::types::UserId;

#[derive(Debug, Clone)]
pub struct BotIdentity {
    pub id: UserId,
    pub username: String,
}

#[derive(Debug, Clone)]
pub struct GroupSettings {
    pub welcome_enabled: bool,
    pub welcome_template: String,
    pub moderation_enabled: bool,
    pub trigger_keywords: Vec<String>,
}

impl Default for GroupSettings {
    fn default() -> Self {
        Self {
            welcome_enabled: true,
            welcome_template: "Selamat datang, {name}! Ketik /menu atau mention saya untuk bantuan."
                .to_string(),
            moderation_enabled: false,
            trigger_keywords: Vec::new(),
        }
    }
}

pub async fn load_group_settings(pool: &SqlitePool, chat_id: i64) -> GroupSettings {
    let row = sqlx::query(
        "SELECT welcome_enabled, welcome_template, moderation_enabled, trigger_keywords FROM group_settings WHERE chat_id = ?",
    )
    .bind(chat_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();

    let Some(r) = row else {
        return GroupSettings::default();
    };

    let welcome_enabled: i64 = r.try_get("welcome_enabled").unwrap_or(1);
    let welcome_template: String = r
        .try_get("welcome_template")
        .unwrap_or_else(|_| GroupSettings::default().welcome_template);
    let moderation_enabled: i64 = r.try_get("moderation_enabled").unwrap_or(0);
    let kw_raw: String = r.try_get("trigger_keywords").unwrap_or_default();
    let trigger_keywords = kw_raw
        .split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();

    GroupSettings {
        welcome_enabled: welcome_enabled != 0,
        welcome_template,
        moderation_enabled: moderation_enabled != 0,
        trigger_keywords,
    }
}

pub fn should_reply_in_group(
    msg: &Message,
    text: &str,
    bot_id: &BotIdentity,
    settings: &GroupSettings,
) -> bool {
    let lower = text.to_ascii_lowercase();
    if !bot_id.username.is_empty() {
        let mention = format!("@{}", bot_id.username.to_ascii_lowercase());
        if lower.contains(&mention) {
            return true;
        }
    }

    if msg
        .reply_to_message()
        .and_then(|r| r.from.as_ref())
        .is_some_and(|u| u.id == bot_id.id)
    {
        return true;
    }

    settings
        .trigger_keywords
        .iter()
        .any(|kw| lower.contains(kw))
}

pub fn is_likely_spam(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let link_count = lower.matches("http://").count() + lower.matches("https://").count();
    let tg_invites = lower.matches("t.me/+").count() + lower.matches("t.me/joinchat").count();
    link_count >= 4 || tg_invites >= 2
}

pub async fn handle_new_members(
    bot: Bot,
    msg: Message,
    pool: SqlitePool,
) -> anyhow::Result<()> {
    let Some(members) = msg.new_chat_members() else {
        return Ok(());
    };
    let settings = load_group_settings(&pool, msg.chat.id.0).await;
    if !settings.welcome_enabled {
        return Ok(());
    }

    let names: Vec<String> = members
        .iter()
        .filter(|u| !u.is_bot)
        .map(|u| u.first_name.clone())
        .collect();
    if names.is_empty() {
        return Ok(());
    }

    let greeting = settings
        .welcome_template
        .replace("{name}", &names.join(", "));
    let mut req = bot.send_message(msg.chat.id, greeting);
    if let Some(tid) = msg.thread_id {
        req = req.message_thread_id(tid);
    }
    let _ = req.await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::is_likely_spam;

    #[test]
    fn detects_excessive_links_as_spam() {
        assert!(!is_likely_spam("Cek docs di https://rust-lang.org"));
        assert!(is_likely_spam(
            "https://a.com https://b.com https://c.com https://d.com promo"
        ));
    }
}
