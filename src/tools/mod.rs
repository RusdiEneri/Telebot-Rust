use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use schemars::JsonSchema;
use sqlx::SqlitePool;
use teloxide::Bot;

use crate::config::Config;
use crate::domain::error::ToolError;

pub use crate::domain::tool::{Tool, ToolCatalog, ToolContext, ToolDefinition, ToolOutput};

pub mod calculator;
pub mod feed;
pub mod filesystem;
pub mod knowledge;
pub mod reminder;
pub mod shell;
pub mod telegram_actions;
pub mod web_fetch;

pub fn schema_for_tool<T: JsonSchema>() -> serde_json::Value {
    let mut val = schemars::schema_for!(T).to_value();
    // NVIDIA NIM / OpenAI tool parameter validator menolak key root "$schema".
    if let Some(obj) = val.as_object_mut() {
        obj.remove("$schema");
    }
    val
}

pub struct ToolRegistry {
    tools: HashMap<String, Arc<dyn Tool>>,
    max_output_bytes: usize,
}

impl ToolRegistry {
    pub fn new(max_output_bytes: usize) -> Self {
        Self {
            tools: HashMap::new(),
            max_output_bytes,
        }
    }

    pub fn register<T: Tool + 'static>(&mut self, tool: T) {
        self.tools.insert(tool.name().to_string(), Arc::new(tool));
    }
}

#[async_trait]
impl ToolCatalog for ToolRegistry {
    fn definitions(&self) -> Vec<ToolDefinition> {
        let mut defs: Vec<ToolDefinition> = self
            .tools
            .values()
            .map(|t| ToolDefinition {
                name: t.name().to_string(),
                description: t.description().to_string(),
                parameters: t.parameters_schema(),
            })
            .collect();
        defs.sort_by(|a, b| a.name.cmp(&b.name));
        defs
    }

    async fn execute(
        &self,
        ctx: &ToolContext,
        name: &str,
        args: serde_json::Value,
    ) -> Result<ToolOutput, ToolError> {
        let tool = self
            .tools
            .get(name)
            .ok_or_else(|| ToolError::NotFound(name.to_string()))?;

        if tool.requires_admin() && !ctx.is_admin {
            return Err(ToolError::PermissionDenied(name.to_string()));
        }

        let mut out = tool.execute(ctx, args).await?;
        if out.content.len() > self.max_output_bytes {
            let mut end = self.max_output_bytes;
            while end > 0 && !out.content.is_char_boundary(end) {
                end -= 1;
            }
            out.content.truncate(end);
            out.content.push_str("\n...[truncated]");
        }
        Ok(out)
    }
}

pub fn register_default_tools(
    registry: &mut ToolRegistry,
    config: &Config,
    pool: SqlitePool,
    bot: Bot,
) {
    registry.register(calculator::CalculatorTool);
    registry.register(filesystem::FilesystemTool::new(config.workspace_root.clone()));
    registry.register(web_fetch::WebFetchTool::new(config.max_tool_output_bytes));
    registry.register(shell::ShellTool::new(
        config.workspace_root.clone(),
        config.max_tool_output_bytes,
    ));
    registry.register(knowledge::KnowledgeTool::new(pool.clone()));
    registry.register(reminder::ReminderTool::new(pool.clone()));
    registry.register(feed::FeedTool::new(pool, config.max_tool_output_bytes));
    registry.register(telegram_actions::TelegramActionsTool::new(bot));
}
