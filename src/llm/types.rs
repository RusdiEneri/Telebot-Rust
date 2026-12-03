use serde::{Deserialize, Serialize};

use crate::domain::llm::LlmRequest;
use crate::domain::message::{ChatMessage, ToolCall};
use crate::domain::tool::ToolDefinition;

#[derive(Debug, Serialize)]
pub struct NimChatRequest {
    pub model: String,
    pub messages: Vec<NimMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<NimTool>>,
    pub stream: bool,
}

impl NimChatRequest {
    pub fn from_domain(model: String, req: &LlmRequest) -> Self {
        let tools = if req.tools.is_empty() {
            None
        } else {
            Some(req.tools.iter().map(NimTool::from_domain).collect())
        };
        Self {
            model,
            messages: req.messages.iter().map(NimMessage::from_domain).collect(),
            tools,
            stream: true,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct NimMessage {
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<NimToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

impl NimMessage {
    pub fn from_domain(msg: &ChatMessage) -> Self {
        Self {
            role: msg.role.as_str().to_string(),
            content: msg.content.clone(),
            tool_calls: msg
                .tool_calls
                .as_ref()
                .map(|calls| calls.iter().map(NimToolCall::from_domain).collect()),
            tool_call_id: msg.tool_call_id.clone(),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct NimToolCall {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub function: NimFunctionCall,
}

impl NimToolCall {
    pub fn from_domain(tc: &ToolCall) -> Self {
        Self {
            id: tc.id.clone(),
            kind: "function",
            function: NimFunctionCall {
                name: tc.name.clone(),
                arguments: tc.arguments.clone(),
            },
        }
    }
}

#[derive(Debug, Serialize)]
pub struct NimFunctionCall {
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Serialize)]
pub struct NimTool {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub function: NimFunctionDef,
}

impl NimTool {
    pub fn from_domain(def: &ToolDefinition) -> Self {
        Self {
            kind: "function",
            function: NimFunctionDef {
                name: def.name.clone(),
                description: def.description.clone(),
                parameters: def.parameters.clone(),
            },
        }
    }
}

#[derive(Debug, Serialize)]
pub struct NimFunctionDef {
    pub name: String,
    pub description: String,
    pub parameters: serde_json::Value,
}

#[derive(Debug, Deserialize)]
pub struct NimStreamChunk {
    #[serde(default)]
    pub choices: Vec<NimChoice>,
}

#[derive(Debug, Deserialize)]
pub struct NimChoice {
    #[serde(default)]
    pub delta: NimDelta,
    pub finish_reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct NimDelta {
    pub content: Option<String>,
    pub tool_calls: Option<Vec<NimToolCallDelta>>,
}

#[derive(Debug, Deserialize)]
pub struct NimToolCallDelta {
    pub index: usize,
    pub id: Option<String>,
    pub function: Option<NimFunctionDelta>,
}

#[derive(Debug, Deserialize)]
pub struct NimFunctionDelta {
    pub name: Option<String>,
    pub arguments: Option<String>,
}

