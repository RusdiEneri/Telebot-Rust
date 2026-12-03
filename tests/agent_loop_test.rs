use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Mutex;

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use tokio::sync::mpsc;

use telebot_rust::agent::{run_agent, AgentConfig};
use telebot_rust::domain::error::{AppError, LlmError, ToolError};
use telebot_rust::domain::llm::{FinishReason, LlmClient, LlmRequest, LlmResponse, LlmStreamChunk};
use telebot_rust::domain::message::{ChatMessage, Role, ToolCall};
use telebot_rust::domain::tool::{Tool, ToolContext, ToolOutput};
use telebot_rust::tools::calculator::CalculatorTool;
use telebot_rust::tools::{schema_for_tool, ToolRegistry};

struct MockLlmClient {
    responses: Mutex<VecDeque<Result<LlmResponse, LlmError>>>,
}

impl MockLlmClient {
    fn from_responses(responses: Vec<LlmResponse>) -> Self {
        Self {
            responses: Mutex::new(responses.into_iter().map(Ok).collect()),
        }
    }
}

#[async_trait]
impl LlmClient for MockLlmClient {
    async fn complete_stream(
        &self,
        _req: LlmRequest,
        tx: mpsc::Sender<LlmStreamChunk>,
    ) -> Result<LlmResponse, LlmError> {
        let next = self
            .responses
            .lock()
            .expect("mock lock")
            .pop_front()
            .unwrap_or_else(|| {
                Err(LlmError::Stream("no more mock responses".into()))
            })?;

        if let Some(ref text) = next.content {
            let _ = tx.send(LlmStreamChunk::TextDelta(text.clone())).await;
        }
        Ok(next)
    }
}

struct PingTool;

#[derive(Debug, Deserialize, JsonSchema)]
struct PingArgs {}

#[async_trait]
impl Tool for PingTool {
    fn name(&self) -> &str {
        "ping_tool"
    }

    fn description(&self) -> &str {
        "Returns pong with no required arguments."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        schema_for_tool::<PingArgs>()
    }

    async fn execute(
        &self,
        _ctx: &ToolContext,
        _args: serde_json::Value,
    ) -> Result<ToolOutput, ToolError> {
        Ok(ToolOutput::ok("pong"))
    }
}

fn test_ctx() -> ToolContext {
    ToolContext {
        chat_id: 1,
        thread_id: None,
        user_id: 100,
        is_admin: false,
        workspace_root: PathBuf::from("."),
    }
}

#[tokio::test]
async fn parallel_tool_calls_and_empty_args_succeed() {
    let mock_llm = MockLlmClient::from_responses(vec![
        LlmResponse {
            content: None,
            tool_calls: vec![
                ToolCall {
                    id: "c1".into(),
                    name: "calculator".into(),
                    arguments: r#"{"expr":"6*7"}"#.into(),
                },
                ToolCall {
                    id: "c2".into(),
                    name: "ping_tool".into(),
                    arguments: "".into(),
                },
            ],
            finish_reason: FinishReason::ToolCalls,
        },
        LlmResponse {
            content: Some("Hasilnya adalah 42.".into()),
            tool_calls: vec![],
            finish_reason: FinishReason::Stop,
        },
    ]);

    let mut registry = ToolRegistry::new(16_384);
    registry.register(CalculatorTool);
    registry.register(PingTool);

    let mut history = vec![ChatMessage::user("Hitung 6*7 dan ping")];
    let cfg = AgentConfig {
        model: "mock-nemotron".into(),
        max_steps: 4,
        max_tool_parse_retries: 2,
    };

    let out = run_agent(&mock_llm, &registry, &test_ctx(), &mut history, &cfg, None)
        .await
        .expect("agent should succeed");

    assert_eq!(out, "Hasilnya adalah 42.");
    assert_eq!(history.iter().filter(|m| m.role == Role::Tool).count(), 2);
}

#[tokio::test]
async fn malformed_json_triggers_self_correction_and_recovers() {
    let mock_llm = MockLlmClient::from_responses(vec![
        LlmResponse {
            content: None,
            tool_calls: vec![ToolCall {
                id: "c1".into(),
                name: "calculator".into(),
                arguments: "{broken_json".into(),
            }],
            finish_reason: FinishReason::ToolCalls,
        },
        LlmResponse {
            content: None,
            tool_calls: vec![ToolCall {
                id: "c2".into(),
                name: "calculator".into(),
                arguments: r#"{"expr":"2+3"}"#.into(),
            }],
            finish_reason: FinishReason::ToolCalls,
        },
        LlmResponse {
            content: Some("5".into()),
            tool_calls: vec![],
            finish_reason: FinishReason::Stop,
        },
    ]);

    let mut registry = ToolRegistry::new(16_384);
    registry.register(CalculatorTool);

    let mut history = vec![ChatMessage::user("2+3?")];
    let cfg = AgentConfig {
        model: "mock-nemotron".into(),
        max_steps: 5,
        max_tool_parse_retries: 2,
    };

    let out = run_agent(&mock_llm, &registry, &test_ctx(), &mut history, &cfg, None)
        .await
        .expect("agent should recover");

    assert_eq!(out, "5");
}

#[tokio::test]
async fn duplicate_tool_calls_break_into_final_synthesis() {
    let loop_turn = LlmResponse {
        content: None,
        tool_calls: vec![ToolCall {
            id: "c1".into(),
            name: "ping_tool".into(),
            arguments: "{}".into(),
        }],
        finish_reason: FinishReason::ToolCalls,
    };
    let synthesis_turn = LlmResponse {
        content: Some("Ringkasan: ping berhasil (pong).".into()),
        tool_calls: vec![],
        finish_reason: FinishReason::Stop,
    };

    let mock_llm = MockLlmClient::from_responses(vec![loop_turn.clone(), loop_turn, synthesis_turn]);
    let mut registry = ToolRegistry::new(16_384);
    registry.register(PingTool);

    let mut history = vec![ChatMessage::user("Loop terus")];
    let cfg = AgentConfig {
        model: "mock-nemotron".into(),
        max_steps: 5,
        max_tool_parse_retries: 2,
    };

    let out = run_agent(&mock_llm, &registry, &test_ctx(), &mut history, &cfg, None)
        .await
        .expect("duplicate loop breaks cleanly into synthesis");

    assert_eq!(out, "Ringkasan: ping berhasil (pong).");
    assert_eq!(history.last().map(|m| m.role), Some(Role::Assistant));
}

#[tokio::test]
async fn max_steps_falls_back_gracefully_if_synthesis_unavailable() {
    let call_a = LlmResponse {
        content: None,
        tool_calls: vec![ToolCall {
            id: "c1".into(),
            name: "ping_tool".into(),
            arguments: "{}".into(),
        }],
        finish_reason: FinishReason::ToolCalls,
    };
    let call_b = LlmResponse {
        content: None,
        tool_calls: vec![ToolCall {
            id: "c2".into(),
            name: "calculator".into(),
            arguments: r#"{"expr":"1+1"}"#.into(),
        }],
        finish_reason: FinishReason::ToolCalls,
    };

    let mock_llm = MockLlmClient::from_responses(vec![call_a, call_b]);
    let mut registry = ToolRegistry::new(16_384);
    registry.register(PingTool);
    registry.register(CalculatorTool);

    let mut history = vec![ChatMessage::user("Jalankan 2 langkah")];
    let cfg = AgentConfig {
        model: "mock-nemotron".into(),
        max_steps: 2,
        max_tool_parse_retries: 2,
    };

    let out = run_agent(&mock_llm, &registry, &test_ctx(), &mut history, &cfg, None)
        .await
        .expect("max_steps returns graceful fallback message");

    assert!(out.contains("Batas maksimum langkah"));
    assert_eq!(history.last().map(|m| m.role), Some(Role::Assistant));
}

#[tokio::test]
async fn truncated_tool_calls_fail_fast() {
    let mock_llm = MockLlmClient::from_responses(vec![LlmResponse {
        content: None,
        tool_calls: vec![ToolCall {
            id: "c1".into(),
            name: "calculator".into(),
            arguments: r#"{"expr":"1+"#.into(),
        }],
        finish_reason: FinishReason::Length,
    }]);

    let registry = ToolRegistry::new(16_384);
    let mut history = vec![ChatMessage::user("test")];
    let cfg = AgentConfig {
        model: "mock-nemotron".into(),
        max_steps: 3,
        max_tool_parse_retries: 2,
    };

    let err = run_agent(&mock_llm, &registry, &test_ctx(), &mut history, &cfg, None)
        .await
        .expect_err("truncated tool call must error");

    assert!(matches!(err, AppError::Llm(LlmError::Stream(_))));
}

#[tokio::test]
async fn zero_max_steps_allows_unlimited_reasoning_steps() {
    let call_a = LlmResponse {
        content: None,
        tool_calls: vec![ToolCall {
            id: "c1".into(),
            name: "ping_tool".into(),
            arguments: "{}".into(),
        }],
        finish_reason: FinishReason::ToolCalls,
    };
    let call_b = LlmResponse {
        content: None,
        tool_calls: vec![ToolCall {
            id: "c2".into(),
            name: "calculator".into(),
            arguments: r#"{"expr":"10*5"}"#.into(),
        }],
        finish_reason: FinishReason::ToolCalls,
    };
    let final_turn = LlmResponse {
        content: Some("Selesai: 50".into()),
        tool_calls: vec![],
        finish_reason: FinishReason::Stop,
    };

    let mock_llm = MockLlmClient::from_responses(vec![call_a, call_b, final_turn]);
    let mut registry = ToolRegistry::new(16_384);
    registry.register(PingTool);
    registry.register(CalculatorTool);

    let mut history = vec![ChatMessage::user("Multi step unlimited")];
    let cfg = AgentConfig {
        model: "mock-nemotron".into(),
        max_steps: 0,
        max_tool_parse_retries: 2,
    };

    let out = run_agent(&mock_llm, &registry, &test_ctx(), &mut history, &cfg, None)
        .await
        .expect("unlimited steps should complete");

    assert_eq!(out, "Selesai: 50");
}

