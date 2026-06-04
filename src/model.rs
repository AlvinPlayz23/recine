use std::sync::Arc;

use async_openai::{
    config::OpenAIConfig,
    types::{
        ChatCompletionRequestAssistantMessageArgs, ChatCompletionRequestMessage,
        ChatCompletionRequestSystemMessageArgs, ChatCompletionRequestUserMessageArgs,
        ChatCompletionStreamOptions, CreateChatCompletionRequestArgs,
    },
    Client,
};
use futures::StreamExt;
use regex::Regex;
use tokio::sync::mpsc;

use crate::{
    config::ModelConfig,
    error::{FormatError, RecineError, Result},
    message::{Message, Role},
};

/// A delta event emitted while streaming.
#[derive(Debug, Clone)]
pub enum StreamEvent {
    /// New token(s) appended to the assistant's message.
    Token(String),
    /// Stream finished. Carries the final assembled assistant message.
    Done {
        content: String,
        prompt_tokens: u32,
        completion_tokens: u32,
        cost: f64,
    },
    /// Stream errored out (typically network or auth).
    Error(String),
}

#[derive(Clone)]
pub struct OpenAiModel {
    cfg: ModelConfig,
    client: Arc<Client<OpenAIConfig>>,
    action_re: Regex,
}

impl OpenAiModel {
    pub fn new(cfg: ModelConfig) -> Result<Self> {
        let mut oai_cfg = OpenAIConfig::new();
        if let Ok(key) = std::env::var("OPENAI_API_KEY") {
            oai_cfg = oai_cfg.with_api_key(key);
        }
        let base = cfg
            .api_base
            .clone()
            .or_else(|| std::env::var("OPENAI_API_BASE").ok())
            .or_else(|| std::env::var("OPENAI_BASE_URL").ok());
        if let Some(b) = base {
            oai_cfg = oai_cfg.with_api_base(b);
        }
        let client = Client::with_config(oai_cfg);
        let action_re = Regex::new(&cfg.action_regex).map_err(RecineError::from)?;
        Ok(Self { cfg, client: Arc::new(client), action_re })
    }

    pub fn model_name(&self) -> &str { &self.cfg.model_name }

    /// Stream a completion, sending `StreamEvent`s through `tx` as tokens arrive.
    /// Returns the final assistant message text + token counts on success.
    pub async fn stream(
        &self,
        history: &[Message],
        tx: mpsc::Sender<StreamEvent>,
    ) -> Result<(String, u32, u32, f64)> {
        let messages = build_messages(history)?;

        let mut builder = CreateChatCompletionRequestArgs::default();
        builder
            .model(&self.cfg.model_name)
            .messages(messages)
            .stream(true)
            .stream_options(ChatCompletionStreamOptions { include_usage: true });
        if let Some(t) = self.cfg.temperature {
            builder.temperature(t);
        }
        if let Some(p) = self.cfg.top_p {
            builder.top_p(p);
        }
        if let Some(m) = self.cfg.max_tokens {
            builder.max_tokens(m);
        }

        let request = builder
            .build()
            .map_err(|e| RecineError::Model(format!("request build: {e}")))?;

        let mut stream = self
            .client
            .chat()
            .create_stream(request)
            .await
            .map_err(|e| RecineError::Model(format!("stream open: {e}")))?;

        let mut full = String::new();
        let mut prompt_tokens: u32 = 0;
        let mut completion_tokens: u32 = 0;

        while let Some(item) = stream.next().await {
            match item {
                Ok(resp) => {
                    if let Some(choice) = resp.choices.first() {
                        if let Some(content) = &choice.delta.content {
                            if !content.is_empty() {
                                full.push_str(content);
                                let _ = tx.send(StreamEvent::Token(content.clone())).await;
                            }
                        }
                    }
                    if let Some(usage) = resp.usage {
                        prompt_tokens = usage.prompt_tokens;
                        completion_tokens = usage.completion_tokens;
                    }
                }
                Err(e) => {
                    let msg = format!("{e}");
                    let _ = tx.send(StreamEvent::Error(msg.clone())).await;
                    return Err(RecineError::Model(msg));
                }
            }
        }

        let cost = self.compute_cost(prompt_tokens, completion_tokens);
        let _ = tx
            .send(StreamEvent::Done {
                content: full.clone(),
                prompt_tokens,
                completion_tokens,
                cost,
            })
            .await;
        Ok((full, prompt_tokens, completion_tokens, cost))
    }

    fn compute_cost(&self, prompt_tokens: u32, completion_tokens: u32) -> f64 {
        let pin = self.cfg.price_input_per_million;
        let pout = self.cfg.price_output_per_million;
        if pin <= 0.0 && pout <= 0.0 {
            return 0.0;
        }
        (prompt_tokens as f64 / 1_000_000.0) * pin
            + (completion_tokens as f64 / 1_000_000.0) * pout
    }

    /// Parse zero-or-one bash command(s) from the assistant's text.
    /// - 0 matches → Ok(None) (commentary-only turn)
    /// - 1 match  → Ok(Some(cmd))
    /// - 2+ matches → Err(FormatError)
    pub fn parse_action(&self, content: &str) -> std::result::Result<Option<String>, FormatError> {
        let captures: Vec<String> = self
            .action_re
            .captures_iter(content)
            .filter_map(|c| c.get(1).map(|m| m.as_str().trim().to_string()))
            .filter(|s| !s.is_empty())
            .collect();
        match captures.len() {
            0 => Ok(None),
            1 => Ok(Some(captures.into_iter().next().unwrap())),
            n => Err(FormatError {
                message: format!("Expected at most 1 action, found {n}."),
                n_actions: n,
            }),
        }
    }
}

fn build_messages(history: &[Message]) -> Result<Vec<ChatCompletionRequestMessage>> {
    let mut out = Vec::with_capacity(history.len());
    for m in history {
        match m.role {
            Role::Exit => continue, // never sent on the wire
            Role::System => {
                let msg = ChatCompletionRequestSystemMessageArgs::default()
                    .content(m.content.clone())
                    .build()
                    .map_err(|e| RecineError::Model(format!("system msg: {e}")))?;
                out.push(msg.into());
            }
            Role::User | Role::Tool => {
                let msg = ChatCompletionRequestUserMessageArgs::default()
                    .content(m.content.clone())
                    .build()
                    .map_err(|e| RecineError::Model(format!("user msg: {e}")))?;
                out.push(msg.into());
            }
            Role::Assistant => {
                let msg = ChatCompletionRequestAssistantMessageArgs::default()
                    .content(m.content.clone())
                    .build()
                    .map_err(|e| RecineError::Model(format!("assistant msg: {e}")))?;
                out.push(msg.into());
            }
        }
    }
    Ok(out)
}
