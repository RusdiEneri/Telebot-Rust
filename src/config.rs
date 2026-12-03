use std::collections::HashSet;
use std::path::PathBuf;
use std::str::FromStr;

use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;

use crate::domain::error::AppError;

#[derive(Debug, Deserialize)]
struct DefaultTomlConfig {
    nemotron_model: String,
    nemotron_base_url: String,
    agent_max_steps: usize,
    rate_limit_per_minute: u32,
    rate_limit_burst: u32,
    stream_debounce_ms: u64,
    max_ram_turns: usize,
    max_tool_output_bytes: usize,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub telegram_bot_token: SecretString,
    pub nvidia_api_key: SecretString,
    pub nemotron_model: String,
    pub nemotron_base_url: String,
    pub database_url: String,
    pub admin_user_ids: HashSet<u64>,
    pub allowed_user_ids: Option<HashSet<u64>>,
    pub agent_max_steps: usize,
    pub rate_limit_per_minute: u32,
    pub rate_limit_burst: u32,
    pub workspace_root: PathBuf,
    pub stream_debounce_ms: u64,
    pub max_ram_turns: usize,
    pub max_tool_output_bytes: usize,
}

impl Config {
    pub fn from_env() -> Result<Self, AppError> {
        dotenvy::dotenv().ok();

        let config_path =
            std::env::var("CONFIG_PATH").unwrap_or_else(|_| "config/default.toml".to_string());
        let toml_raw = std::fs::read_to_string(&config_path)
            .map_err(|e| AppError::Config(format!("gagal membaca {config_path}: {e}")))?;
        let defaults: DefaultTomlConfig = toml::from_str(&toml_raw)
            .map_err(|e| AppError::Config(format!("TOML tidak valid di {config_path}: {e}")))?;

        let telegram_bot_token = SecretString::from(required_env("TELEGRAM_BOT_TOKEN")?);
        let nvidia_api_key = SecretString::from(required_env("NVIDIA_API_KEY")?);

        let nemotron_model = env_or("NEMOTRON_MODEL", defaults.nemotron_model);
        let nemotron_base_url = env_or("NEMOTRON_BASE_URL", defaults.nemotron_base_url)
            .trim_end_matches('/')
            .to_string();
        let database_url = env_or("DATABASE_URL", "sqlite://data/telebot.db".to_string());

        // ADMIN_USER_IDS: kosong => fail-closed (HashSet kosong).
        let admin_user_ids = parse_id_set(std::env::var("ADMIN_USER_IDS").ok().as_deref())?;

        // ALLOWED_USER_IDS: kosong/unset => None (open-by-default); terisi => strict allowlist.
        let allowed_raw = std::env::var("ALLOWED_USER_IDS").ok();
        let allowed_user_ids = match allowed_raw.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(val) => Some(parse_id_set(Some(val))?),
        };

        let agent_max_steps = parse_env_or("AGENT_MAX_STEPS", defaults.agent_max_steps)?;
        let rate_limit_per_minute =
            parse_env_or("RATE_LIMIT_PER_MINUTE", defaults.rate_limit_per_minute)?;
        let rate_limit_burst = parse_env_or("RATE_LIMIT_BURST", defaults.rate_limit_burst)?;
        let workspace_root =
            PathBuf::from(env_or("TOOL_WORKSPACE_ROOT", "./workspace".to_string()));

        let mut cfg = Self {
            telegram_bot_token,
            nvidia_api_key,
            nemotron_model,
            nemotron_base_url,
            database_url,
            admin_user_ids,
            allowed_user_ids,
            agent_max_steps,
            rate_limit_per_minute,
            rate_limit_burst,
            workspace_root,
            stream_debounce_ms: defaults.stream_debounce_ms,
            max_ram_turns: defaults.max_ram_turns,
            max_tool_output_bytes: defaults.max_tool_output_bytes,
        };
        cfg.validate()?;
        Ok(cfg)
    }

    fn validate(&mut self) -> Result<(), AppError> {
        if self.telegram_bot_token.expose_secret().trim().is_empty() {
            return Err(AppError::Config(
                "TELEGRAM_BOT_TOKEN tidak boleh kosong".into(),
            ));
        }
        if self.nvidia_api_key.expose_secret().trim().is_empty() {
            return Err(AppError::Config("NVIDIA_API_KEY tidak boleh kosong".into()));
        }
        if !self.nemotron_base_url.starts_with("https://") {
            return Err(AppError::Config(
                "NEMOTRON_BASE_URL harus menggunakan HTTPS".into(),
            ));
        }
        std::fs::create_dir_all(&self.workspace_root).map_err(|e| {
            AppError::Config(format!(
                "gagal membuat workspace_root {:?}: {e}",
                self.workspace_root
            ))
        })?;
        self.workspace_root = self.workspace_root.canonicalize().map_err(|e| {
            AppError::Config(format!(
                "workspace_root tidak valid {:?}: {e}",
                self.workspace_root
            ))
        })?;
        Ok(())
    }
}

fn required_env(key: &str) -> Result<String, AppError> {
    std::env::var(key)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::Config(format!("environment variable {key} wajib diisi")))
}

fn env_or(key: &str, default: String) -> String {
    std::env::var(key)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or(default)
}

fn parse_env_or<T: FromStr>(key: &str, default: T) -> Result<T, AppError>
where
    T::Err: std::fmt::Display,
{
    match std::env::var(key) {
        Ok(raw) if !raw.trim().is_empty() => raw
            .trim()
            .parse::<T>()
            .map_err(|e| AppError::Config(format!("{key} tidak valid ('{raw}'): {e}"))),
        _ => Ok(default),
    }
}

fn parse_id_set(raw: Option<&str>) -> Result<HashSet<u64>, AppError> {
    let mut set = HashSet::new();
    let Some(val) = raw else {
        return Ok(set);
    };
    for part in val.split(',') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let id = trimmed
            .parse::<u64>()
            .map_err(|e| AppError::Config(format!("user ID tidak valid '{trimmed}': {e}")))?;
        set.insert(id);
    }
    Ok(set)
}

