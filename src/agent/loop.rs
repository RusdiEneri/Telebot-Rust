use futures::future::join_all;
use tokio::sync::mpsc;
use tracing::{instrument, warn};

use crate::domain::error::{AppError, LlmError, ToolError};
use crate::domain::llm::{FinishReason, LlmClient, LlmRequest, LlmResponse, LlmStreamChunk};
use crate::domain::message::{ChatMessage, Role, ToolCall};
use crate::domain::tool::{ToolCatalog, ToolContext, ToolDefinition};

#[derive(Debug, Clone)]
pub struct AgentConfig {
    pub model: String,
    pub max_steps: usize,
    pub max_tool_parse_retries: usize,
}

#[derive(Debug, Clone)]
pub enum AgentEvent {
    TextDelta(String),
    ToolStarted { name: String },
    ToolFinished { name: String, is_error: bool },
    Completed(String),
    Failed(String),
}

#[instrument(skip(llm, tools, ctx, history, cfg, event_tx), fields(steps = cfg.max_steps))]
pub async fn run_agent(
    llm: &dyn LlmClient,
    tools: &dyn ToolCatalog,
    ctx: &ToolContext,
    history: &mut Vec<ChatMessage>,
    cfg: &AgentConfig,
    event_tx: Option<mpsc::Sender<AgentEvent>>,
) -> Result<String, AppError> {
    let tool_defs = tools.definitions();
    let mut parse_retries = 0usize;
    let mut last_call_sig: Option<Vec<(String, String)>> = None;
    let mut step = 0usize;

    // `max_steps == 0` berarti unlimited langkah penalaran (tetap dijaga deteksi loop duplikat & timeout).
    while cfg.max_steps == 0 || step < cfg.max_steps {
        step += 1;
        let response = stream_once(
            llm,
            &cfg.model,
            history.clone(),
            tool_defs.clone(),
            event_tx.as_ref(),
        )
        .await?;

        if response.tool_calls.is_empty() {
            let mut final_text = response.content.unwrap_or_default();
            if response.finish_reason == FinishReason::Length {
                final_text.push_str("\n\n[Output terpotong karena batas max_tokens]");
            }
            history.push(ChatMessage::assistant_text(final_text.clone()));
            if let Some(tx) = &event_tx {
                let _ = tx.send(AgentEvent::Completed(final_text.clone())).await;
            }
            return Ok(final_text);
        }

        if response.finish_reason == FinishReason::Length {
            let err_msg = "respons tool call dari LLM terpotong batas max_tokens".to_string();
            if let Some(tx) = &event_tx {
                let _ = tx.send(AgentEvent::Failed(err_msg.clone())).await;
            }
            return Err(AppError::Llm(LlmError::Stream(err_msg)));
        }

        // Deteksi loop tool-call identik berturut-turut agar tidak menghabiskan seluruh langkah.
        let current_sig: Vec<(String, String)> = response
            .tool_calls
            .iter()
            .map(|tc| (tc.name.clone(), normalize_args(&tc.arguments).to_string()))
            .collect();
        if last_call_sig.as_ref() == Some(&current_sig) {
            warn!("mendeteksi tool call identik berturut-turut; beralih ke sintesis jawaban final");
            break;
        }
        last_call_sig = Some(current_sig);

        // Simpan satu pesan Assistant dengan seluruh parallel tool_calls sebelum observasi.
        history.push(ChatMessage::assistant_tool_calls(
            response.content.clone(),
            response.tool_calls.clone(),
        ));

        let mut had_parse_error = false;
        let futures_batch = response.tool_calls.iter().map(|tc| async {
            if let Some(tx) = &event_tx {
                let _ = tx
                    .send(AgentEvent::ToolStarted {
                        name: tc.name.clone(),
                    })
                    .await;
            }
            let (obs_content, is_err, parse_err) = execute_single_call(tools, ctx, tc).await;
            if let Some(tx) = &event_tx {
                let _ = tx
                    .send(AgentEvent::ToolFinished {
                        name: tc.name.clone(),
                        is_error: is_err,
                    })
                    .await;
            }
            (tc.id.clone(), obs_content, parse_err)
        });

        let results = join_all(futures_batch).await;
        for (call_id, obs_content, parse_err) in results {
            if parse_err {
                had_parse_error = true;
            }
            history.push(ChatMessage {
                role: Role::Tool,
                content: Some(obs_content),
                tool_calls: None,
                tool_call_id: Some(call_id),
            });
        }

        if had_parse_error {
            parse_retries += 1;
            if parse_retries > cfg.max_tool_parse_retries {
                return Err(AppError::Tool(ToolError::InvalidArguments(
                    "batas self-correction JSON tool call terlampaui".into(),
                )));
            }
        }
    }

    // Lakukan satu panggilan sintesis final tanpa tool agar user tetap menerima jawaban bermakna.
    let mut synth_messages = history.clone();
    synth_messages.push(ChatMessage::user(
        "Batas langkah tool telah tercapai. Jangan panggil tool lagi. \
         Rangkum hasil dan informasi yang sudah terkumpul menjadi jawaban final yang jelas untuk pengguna.",
    ));

    let final_text = match stream_once(
        llm,
        &cfg.model,
        synth_messages,
        Vec::new(),
        event_tx.as_ref(),
    )
    .await
    {
        Ok(resp) => {
            let text = resp.content.unwrap_or_default();
            if text.trim().is_empty() {
                "Batas maksimum langkah penalaran tercapai sebelum jawaban final selesai."
                    .to_string()
            } else {
                text
            }
        }
        Err(err) => {
            warn!(error = %err, "sintesis final setelah max_steps gagal");
            "Batas maksimum langkah penalaran tercapai sebelum jawaban final selesai.".to_string()
        }
    };

    // Tutup turn dengan pesan Assistant agar history tidak berakhir pada Role::Tool yatim.
    history.push(ChatMessage::assistant_text(final_text.clone()));
    if let Some(tx) = &event_tx {
        let _ = tx.send(AgentEvent::Completed(final_text.clone())).await;
    }
    Ok(final_text)
}

async fn stream_once(
    llm: &dyn LlmClient,
    model: &str,
    messages: Vec<ChatMessage>,
    tools: Vec<ToolDefinition>,
    event_tx: Option<&mpsc::Sender<AgentEvent>>,
) -> Result<LlmResponse, AppError> {
    let (chunk_tx, mut chunk_rx) = mpsc::channel::<LlmStreamChunk>(64);
    let req = LlmRequest {
        model: model.to_string(),
        messages,
        tools,
    };

    let forward_handle = tokio::spawn({
        let event_tx = event_tx.cloned();
        async move {
            while let Some(chunk) = chunk_rx.recv().await {
                let LlmStreamChunk::TextDelta(delta) = chunk;
                if let Some(tx) = &event_tx {
                    let _ = tx.send(AgentEvent::TextDelta(delta)).await;
                }
            }
        }
    });

    let llm_res = llm.complete_stream(req, chunk_tx).await;
    let _ = forward_handle.await;
    Ok(llm_res?)
}

fn normalize_args(raw: &str) -> &str {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        "{}"
    } else {
        trimmed
    }
}

async fn execute_single_call(
    tools: &dyn ToolCatalog,
    ctx: &ToolContext,
    tc: &ToolCall,
) -> (String, bool, bool) {
    // Normalisasi argumen kosong ("") dari stream tool tanpa parameter menjadi "{}".
    let raw_args = normalize_args(&tc.arguments);

    let parsed: serde_json::Value = match serde_json::from_str(raw_args) {
        Ok(val) => val,
        Err(err) => {
            warn!(tool = %tc.name, error = %err, "argumen JSON tool call tidak valid");
            return (
                format!(
                    "JSON arguments error for `{}`: {err}. Please retry with valid JSON.",
                    tc.name
                ),
                true,
                true,
            );
        }
    };

    match tools.execute(ctx, &tc.name, parsed).await {
        Ok(output) => (output.content, output.is_error, false),
        Err(err) => (format!("Tool `{}` error: {err}", tc.name), true, false),
    }
}
