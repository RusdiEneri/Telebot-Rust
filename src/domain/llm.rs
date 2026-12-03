use async_trait::async_trait;
use tokio::sync::mpsc;

use crate::domain::error::LlmError;
use crate::domain::message::{ChatMessage, ToolCall};
use crate::domain::tool::ToolDefinition;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FinishReason {
    Stop,
    ToolCalls,
    Length,
}

#[derive(Debug, Clone)]
pub struct LlmRequest {
    pub model: String,
    pub messages: Vec<ChatMessage>,
    pub tools: Vec<ToolDefinition>,
}

#[derive(Debug, Clone)]
pub struct LlmResponse {
    pub content: Option<String>,
    pub tool_calls: Vec<ToolCall>,
    pub finish_reason: FinishReason,
}

#[derive(Debug, Clone)]
pub enum LlmStreamChunk {
    TextDelta(String),
}

#[async_trait]
pub trait LlmClient: Send + Sync {
    async fn complete_stream(
        &self,
        req: LlmRequest,
        tx: mpsc::Sender<LlmStreamChunk>,
    ) -> Result<LlmResponse, LlmError>;
}

