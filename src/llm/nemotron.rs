use std::collections::BTreeMap;
use std::time::Duration;

use async_trait::async_trait;
use backon::{ExponentialBuilder, Retryable};
use eventsource_stream::Eventsource;
use futures::StreamExt;
use reqwest::StatusCode;
use secrecy::{ExposeSecret, SecretString};
use tokio::sync::mpsc;

use crate::domain::error::LlmError;
use crate::domain::llm::{FinishReason, LlmClient, LlmRequest, LlmResponse, LlmStreamChunk};
use crate::domain::message::ToolCall;
use crate::llm::types::{NimChatRequest, NimStreamChunk};

#[derive(Clone)]
pub struct NemotronClient {
    http: reqwest::Client,
    base_url: String,
    default_model: String,
    api_key: SecretString,
}

impl NemotronClient {
    pub fn new(
        base_url: String,
        default_model: String,
        api_key: SecretString,
    ) -> Result<Self, LlmError> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(60))
            .build()
            .map_err(|e| LlmError::Transport(e.to_string()))?;

        Ok(Self {
            http,
            base_url: base_url.trim_end_matches('/').to_string(),
            default_model,
            api_key,
        })
    }

    fn is_retryable(err: &LlmError) -> bool {
        matches!(err, LlmError::RateLimited(_) | LlmError::Transient(_))
    }
}

#[derive(Default)]
struct PartialToolCall {
    id: String,
    name: String,
    arguments: String,
}

#[async_trait]
impl LlmClient for NemotronClient {
    async fn complete_stream(
        &self,
        req: LlmRequest,
        tx: mpsc::Sender<LlmStreamChunk>,
    ) -> Result<LlmResponse, LlmError> {
        let endpoint = format!("{}/chat/completions", self.base_url);
        let model = if req.model.is_empty() {
            self.default_model.clone()
        } else {
            req.model.clone()
        };
        let payload = NimChatRequest::from_domain(model, &req);

        let response = (|| async {
            let res = self
                .http
                .post(&endpoint)
                .bearer_auth(self.api_key.expose_secret())
                .json(&payload)
                .send()
                .await
                .map_err(|e| LlmError::Transient(e.to_string()))?;

            match res.status() {
                StatusCode::OK => Ok(res),
                StatusCode::TOO_MANY_REQUESTS => {
                    let retry_after = res
                        .headers()
                        .get(reqwest::header::RETRY_AFTER)
                        .and_then(|v| v.to_str().ok())
                        .and_then(|s| s.parse::<u64>().ok())
                        .unwrap_or(2);
                    Err(LlmError::RateLimited(retry_after))
                }
                s if s.is_server_error() => {
                    Err(LlmError::Transient(format!("NIM server error: {s}")))
                }
                s => {
                    let body = res.text().await.unwrap_or_default();
                    Err(LlmError::Api {
                        status: s.as_u16(),
                        message: body,
                    })
                }
            }
        })
        .retry(ExponentialBuilder::default().with_jitter().with_max_times(3))
        .when(Self::is_retryable)
        .adjust(|err, dur| match err {
            LlmError::RateLimited(secs) if *secs > 0 => Some(Duration::from_secs(*secs)),
            _ => dur,
        })
        .await?;

        let mut sse = response.bytes_stream().eventsource();
        let mut content_buf = String::new();
        let mut tool_acc: BTreeMap<usize, PartialToolCall> = BTreeMap::new();
        let mut finish_reason = FinishReason::Stop;

        while let Some(ev) = sse.next().await {
            let ev = ev.map_err(|e| LlmError::Stream(e.to_string()))?;
            let data = ev.data.trim();
            if data.is_empty() {
                continue;
            }
            if data == "[DONE]" {
                break;
            }
            let chunk: NimStreamChunk = serde_json::from_str(data)
                .map_err(|e| LlmError::Stream(format!("SSE JSON tidak valid: {e}")))?;

            for choice in chunk.choices {
                if let Some(reason) = choice.finish_reason.as_deref() {
                    finish_reason = match reason {
                        "tool_calls" => FinishReason::ToolCalls,
                        "length" => FinishReason::Length,
                        _ => FinishReason::Stop,
                    };
                }
                if let Some(text) = choice.delta.content {
                    if !text.is_empty() {
                        content_buf.push_str(&text);
                        let _ = tx.send(LlmStreamChunk::TextDelta(text)).await;
                    }
                }
                if let Some(deltas) = choice.delta.tool_calls {
                    for d in deltas {
                        let entry = tool_acc.entry(d.index).or_default();
                        if let Some(id) = d.id.filter(|s| !s.is_empty()) {
                            entry.id = id;
                        }
                        if let Some(func) = d.function {
                            if let Some(name) = func.name {
                                entry.name.push_str(&name);
                            }
                            if let Some(args) = func.arguments {
                                entry.arguments.push_str(&args);
                            }
                        }
                    }
                }
            }
        }

        let tool_calls = tool_acc
            .into_values()
            .map(|p| ToolCall {
                id: p.id,
                name: p.name,
                arguments: p.arguments,
            })
            .collect();

        Ok(LlmResponse {
            content: if content_buf.is_empty() {
                None
            } else {
                Some(content_buf)
            },
            tool_calls,
            finish_reason,
        })
    }
}

