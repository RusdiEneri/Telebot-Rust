use std::path::Path;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use secrecy::ExposeSecret;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use teloxide::prelude::*;
use tracing::info;
use tracing_subscriber::EnvFilter;

use telebot_rust::agent::orchestrator::{AgentOrchestrator, OrchestratorConfig};
use telebot_rust::bot;
use telebot_rust::bot::group::BotIdentity;
use telebot_rust::config::Config;
use telebot_rust::domain::{AccessPolicy, LlmClient, MemoryStore, ToolCatalog};
use telebot_rust::llm::NemotronClient;
use telebot_rust::memory::HybridMemoryStore;
use telebot_rust::scheduler;
use telebot_rust::security::{AllowlistAccessPolicy, UserRateLimiter};
use telebot_rust::tools::{register_default_tools, ToolRegistry};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let config = Config::from_env().context("gagal memuat konfigurasi aplikasi")?;

    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .with_target(true)
        .init();

    // Pastikan direktori induk berkas SQLite ada sebelum SqlitePoolOptions::connect_with.
    if let Some(raw_path) = config.database_url.strip_prefix("sqlite://") {
        let file_part = raw_path.split('?').next().unwrap_or(raw_path);
        if !file_part.is_empty() && file_part != ":memory:" {
            if let Some(parent) = Path::new(file_part)
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
            {
                std::fs::create_dir_all(parent).with_context(|| {
                    format!(
                        "gagal membuat direktori database SQLite: {}",
                        parent.display()
                    )
                })?;
            }
        }
    }

    let connect_opts = SqliteConnectOptions::from_str(&config.database_url)?
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .busy_timeout(Duration::from_secs(5))
        .foreign_keys(true);

    let pool = SqlitePoolOptions::new()
        .max_connections(5)
        .connect_with(connect_opts)
        .await
        .context("gagal membuka SQLite pool")?;

    sqlx::migrate!()
        .run(&pool)
        .await
        .context("gagal menjalankan migrasi database")?;

    let bot = Bot::new(config.telegram_bot_token.expose_secret());
    let me = bot.get_me().await.context("gagal memanggil Telegram getMe")?;
    let bot_identity = Arc::new(BotIdentity {
        id: me.id,
        username: me.username.clone().unwrap_or_default(),
    });

    let memory: Arc<dyn MemoryStore> =
        Arc::new(HybridMemoryStore::new(pool.clone(), config.max_ram_turns));
    let mut registry = ToolRegistry::new(config.max_tool_output_bytes);
    register_default_tools(&mut registry, &config, pool.clone(), bot.clone());
    let tools: Arc<dyn ToolCatalog> = Arc::new(registry);

    let llm: Arc<dyn LlmClient> = Arc::new(NemotronClient::new(
        config.nemotron_base_url.clone(),
        config.nemotron_model.clone(),
        config.nvidia_api_key.clone(),
    )?);
    let access: Arc<dyn AccessPolicy> = Arc::new(AllowlistAccessPolicy::new(
        config.allowed_user_ids.clone(),
        config.admin_user_ids.clone(),
    ));
    let rate_limiter = Arc::new(UserRateLimiter::new(
        config.rate_limit_per_minute,
        config.rate_limit_burst,
    ));

    // Petakan &Config (Infrastructure) -> OrchestratorConfig (Application) agar Application nol import Config.
    let orch_cfg = OrchestratorConfig {
        model: config.nemotron_model.clone(),
        max_steps: config.agent_max_steps,
        max_ram_turns: config.max_ram_turns,
        workspace_root: config.workspace_root.clone(),
        max_tool_parse_retries: 2,
    };
    let orchestrator = Arc::new(AgentOrchestrator::new(
        llm,
        tools,
        memory,
        access,
        orch_cfg,
    ));

    let (bg_shutdown_tx, bg_shutdown_rx) = tokio::sync::watch::channel(false);
    scheduler::spawn_background_workers(
        pool.clone(),
        bot.clone(),
        config.max_tool_output_bytes,
        bg_shutdown_rx,
    );

    info!(
        model = %config.nemotron_model,
        bot_username = %bot_identity.username,
        "memulai Telegram agentic bot"
    );

    let mut dispatcher = Dispatcher::builder(bot, bot::build_dispatcher_schema())
        .dependencies(dptree::deps![
            orchestrator,
            rate_limiter,
            Arc::new(config),
            pool.clone(),
            bot_identity
        ])
        .build();

    let shutdown_token = dispatcher.shutdown_token();
    tokio::spawn(async move {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{signal, SignalKind};
            let mut sigterm = signal(SignalKind::terminate())
                .expect("gagal mendaftarkan handler SIGTERM");
            tokio::select! {
                _ = tokio::signal::ctrl_c() => info!("menerima SIGINT, memulai graceful shutdown"),
                _ = sigterm.recv() => info!("menerima SIGTERM, memulai graceful shutdown"),
            }
        }
        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
            info!("menerima SIGINT, memulai graceful shutdown");
        }
        let _ = bg_shutdown_tx.send(true);
        if let Ok(wait) = shutdown_token.shutdown() {
            wait.await;
        }
    });

    dispatcher.dispatch().await;

    // Pastikan WAL checkpoint & koneksi SQLite tertutup bersih setelah SIGINT / SIGTERM.
    pool.close().await;
    info!("shutdown selesai, SQLite pool ditutup");
    Ok(())
}

