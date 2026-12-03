use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use dashmap::DashMap;
use tokio::sync::{mpsc, Mutex};
use tracing::instrument;

use crate::agent::prompt::build_system_prompt;
use crate::agent::r#loop::{run_agent, AgentConfig, AgentEvent};
use crate::domain::error::AppError;
use crate::domain::llm::LlmClient;
use crate::domain::memory::MemoryStore;
use crate::domain::message::ChatMessage;
use crate::domain::security::AccessPolicy;
use crate::domain::tool::{ToolCatalog, ToolContext, ToolDefinition};

#[derive(Debug, Clone)]
pub struct OrchestratorConfig {
    pub model: String,
    pub max_steps: usize,
    pub max_ram_turns: usize,
    pub workspace_root: PathBuf,
    pub max_tool_parse_retries: usize,
}

pub struct AgentOrchestrator {
    llm: Arc<dyn LlmClient>,
    tools: Arc<dyn ToolCatalog>,
    memory: Arc<dyn MemoryStore>,
    access: Arc<dyn AccessPolicy>,
    cfg: OrchestratorConfig,
    chat_locks: DashMap<i64, Arc<Mutex<()>>>,
}

impl AgentOrchestrator {
    pub fn new(
        llm: Arc<dyn LlmClient>,
        tools: Arc<dyn ToolCatalog>,
        memory: Arc<dyn MemoryStore>,
        access: Arc<dyn AccessPolicy>,
        cfg: OrchestratorConfig,
    ) -> Self {
        Self {
            llm,
            tools,
            memory,
            access,
            cfg,
            chat_locks: DashMap::new(),
        }
    }

    pub fn is_allowed(&self, user_id: u64) -> bool {
        self.access.is_allowed(user_id)
    }

    pub fn is_admin(&self, user_id: u64) -> bool {
        self.access.is_admin(user_id)
    }

    pub fn tool_definitions(&self) -> Vec<ToolDefinition> {
        self.tools.definitions()
    }

    pub fn model_name(&self) -> &str {
        &self.cfg.model
    }

    pub fn max_steps(&self) -> usize {
        self.cfg.max_steps
    }

    pub async fn reset_chat(&self, chat_id: i64) -> Result<(), AppError> {
        let lock = self.chat_lock(chat_id);
        let _guard = lock.lock().await;
        self.memory.clear(chat_id).await?;
        Ok(())
    }

    #[instrument(skip(self, user_text, event_tx), fields(chat_id, user_id))]
    pub async fn handle_turn(
        &self,
        chat_id: i64,
        user_id: u64,
        user_text: &str,
        event_tx: Option<mpsc::Sender<AgentEvent>>,
    ) -> Result<String, AppError> {
        self.handle_turn_with_thread(chat_id, None, user_id, user_text, event_tx)
            .await
    }

    #[instrument(skip(self, user_text, event_tx), fields(chat_id, thread_id, user_id))]
    pub async fn handle_turn_with_thread(
        &self,
        chat_id: i64,
        thread_id: Option<i32>,
        user_id: u64,
        user_text: &str,
        event_tx: Option<mpsc::Sender<AgentEvent>>,
    ) -> Result<String, AppError> {
        if !self.access.is_allowed(user_id) {
            return Err(AppError::Unauthorized);
        }

        let lock = self.chat_lock(chat_id);
        let _guard = lock.lock().await;

        let past_messages = self
            .memory
            .get_history(chat_id, self.cfg.max_ram_turns)
            .await?;

        let is_admin = self.access.is_admin(user_id);
        let system_prompt = build_system_prompt(&self.cfg.workspace_root, is_admin);

        let mut working_history = Vec::with_capacity(past_messages.len() + 2);
        working_history.push(ChatMessage::system(system_prompt));
        working_history.extend(past_messages);

        let user_msg = ChatMessage::user(user_text);
        working_history.push(user_msg);

        // Indeks awal delta baru (user_msg + pesan baru dari loop; tanpa system prompt).
        let delta_start_idx = working_history.len() - 1;

        let ctx = ToolContext {
            chat_id,
            thread_id,
            user_id,
            is_admin,
            workspace_root: self.cfg.workspace_root.clone(),
        };
        let agent_cfg = AgentConfig {
            model: self.cfg.model.clone(),
            max_steps: self.cfg.max_steps,
            max_tool_parse_retries: self.cfg.max_tool_parse_retries,
        };

        let run_fut = run_agent(
            self.llm.as_ref(),
            self.tools.as_ref(),
            &ctx,
            &mut working_history,
            &agent_cfg,
            event_tx.clone(),
        );

        let result = match tokio::time::timeout(Duration::from_secs(300), run_fut).await {
            Ok(inner) => inner,
            Err(_) => {
                let msg = "Turn agent melewati batas waktu 300 detik.".to_string();
                if let Some(tx) = &event_tx {
                    let _ = tx.send(AgentEvent::Failed(msg.clone())).await;
                }
                return Err(AppError::Llm(crate::domain::error::LlmError::Transient(msg)));
            }
        };

        match result {
            Ok(final_text) => {
                let new_messages = &working_history[delta_start_idx..];
                self.memory.append_messages(chat_id, new_messages).await?;
                Ok(final_text)
            }
            Err(err) => {
                if let Some(tx) = &event_tx {
                    let _ = tx.send(AgentEvent::Failed(err.to_string())).await;
                }
                Err(err)
            }
        }
    }

    fn chat_lock(&self, chat_id: i64) -> Arc<Mutex<()>> {
        self.chat_locks
            .entry(chat_id)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }
}

