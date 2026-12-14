//! Claude Messages API over raw HTTP (there is no official Rust SDK).

use std::time::Duration;

use serde_json::{json, Value};

use crate::error::AppError;
use crate::orders::{self, OrderCtx};
use crate::leads;
use crate::AppState;

pub(crate) const API_URL: &str = "https://api.anthropic.com/v1/messages";
pub(crate) const API_VERSION: &str = "2026-10-21";
const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";
const MAX_TOKENS: u32 = 8000;

pub enum RawCite {
    /// A passage from the `index`-th document block of the request.
    Doc { index: usize, quote: String },
    Web { url: String, title: String, quote: String },
}

/// A run of answer text and the sources Claude cited for it.
pub struct Segment {
    pub text: String,
    pub cites: Vec<RawCite>,
}

pub struct Reply {
    pub segments: Vec<Segment>,
    /// (url, title) of pages web search returned, whether or not the answer cites them.
    pub web_pages: Vec<(String, String)>,
    /// Orders recorded through the create_order tool during this turn.
    pub orders: Vec<Value>,
    /// Contacts recorded through the create_lead tool during this turn.
    pub leads: Vec<Value>,
    pub refused: bool,
}

/// Models that accept the server-side refusal fallback parameter.
fn supports_fallbacks(model: &str) -> bool {
    ["claude-opus-5", "claude-sonnet-5-5", "claude-fable-5-1", "claude-fable-5-2"]
        .iter()
        .any(|prefix| model.starts_with(prefix))
}

pub async fn complete(
    state: &AppState,
    system: &str,
    mut messages: Vec<Value>,
    web_search: bool,
    // `None` for turns that must not place orders (follow-up nudges).
    order_ctx: Option<&OrderCtx>,
) -> Result<Reply, AppError> {
    let cfg = state.settings();
    if cfg.anthropic_api_key.is_empty() {
        return Err(AppError::Upstream("ANTHROPIC_API_KEY is not configured".into()));
    }
    let fallbacks = supports_fallbacks(&cfg.llm_model);
    let mut segments = Vec::new();
    let mut web_pages = Vec::new();
    let mut created_orders = Vec::new();
    let mut created_leads = Vec::new();

    let mut tools: Vec<Value> = order_ctx
        .iter()
        .map(|ctx| if ctx.lead_mode { leads::tool() } else { orders::tool() })
        .collect();
    if web_search {
        tools.push(json!({ "type": "web_search_20260209", "name": "web_search", "max_uses": 3 }));
    }

    // Each pass is one request: the turn continues after a tool call, and a
    // turn that runs web searches can pause and be resumed by resending it.
    for _ in 0..6 {
        let mut body = json!({
            "model": cfg.llm_model,
            "max_tokens": MAX_TOKENS,
            "system": system,
            "messages": messages,
            "output_config": { "effort": cfg.llm_effort },
        });
        if !tools.is_empty() {
            body["tools"] = json!(tools);
        }
        if fallbacks {
            body["fallbacks"] = json!("default");
        }

        let resp = send(state, &body, fallbacks).await?;
        tracing::info!(
            model = %resp["model"],
            input_tokens = %resp["usage"]["input_tokens"],
            output_tokens = %resp["usage"]["output_tokens"],
            "llm usage"
        );
        let content = resp["content"].as_array().cloned().unwrap_or_default();
        for block in &content {
            if block["type"] == "text" {
                segments.push(Segment {
                    text: block["text"].as_str().unwrap_or("").to_string(),
                    cites: parse_cites(&block["citations"]),
                });
            }
            // On a failed search `content` is an error object, not a list.
            if block["type"] == "web_search_tool_result" {
                for page in block["content"].as_array().into_iter().flatten() {
                    if let Some(url) = page["url"].as_str() {
                        let title = page["title"].as_str().unwrap_or(url);
                        web_pages.push((url.to_string(), title.to_string()));
                    }
                }
            }
        }

        match resp["stop_reason"].as_str() {
            Some("pause_turn") => {
                messages.push(json!({ "role": "assistant", "content": content }));
            }
            Some("tool_use") => {
                let mut results = Vec::new();
                for block in content.iter().filter(|b| b["type"] == "tool_use") {
                    let name = block["name"].as_str().unwrap_or("");
                    let outcome = match (name, order_ctx) {
                        ("create_order", Some(ctx)) => orders::create(state, ctx, &block["input"]).await,
                        ("create_lead", Some(ctx)) => leads::create(state, ctx, &block["input"]).await,
                        _ => Err("unknown tool".to_string()),
                    };
                    let (text, is_error) = match outcome {
                        Ok(record) => {
                            let text = record.to_string();
                            if name == "create_lead" {
                                created_leads.push(record);
                            } else {
                                created_orders.push(record);
                            }
                            (text, false)
                        }
                        Err(message) => (message, true),
                    };
                    results.push(json!({
                        "type": "tool_result",
                        "tool_use_id": block["id"],
                        "content": text,
                        "is_error": is_error,
                    }));
                }
                messages.push(json!({ "role": "assistant", "content": content }));
                messages.push(json!({ "role": "user", "content": results }));
                // Keep anything said before the tool call apart from what follows it.
                if segments.last().is_some_and(|s: &Segment| !s.text.trim().is_empty()) {
                    segments.push(Segment { text: "\n\n".into(), cites: Vec::new() });
                }
            }
            Some("refusal") => {
                return Ok(Reply { segments, web_pages, orders: created_orders, leads: created_leads, refused: true })
            }
            _ => return Ok(Reply { segments, web_pages, orders: created_orders, leads: created_leads, refused: false }),
        }
    }
    Ok(Reply { segments, web_pages, orders: created_orders, leads: created_leads, refused: false })
}

fn parse_cites(citations: &Value) -> Vec<RawCite> {
    let Some(items) = citations.as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|c| {
            let quote = c["cited_text"].as_str().unwrap_or("").to_string();
            match c["type"].as_str()? {
                "web_search_result_location" => Some(RawCite::Web {
                    url: c["url"].as_str()?.to_string(),
                    title: c["title"].as_str().unwrap_or("").to_string(),
                    quote,
                }),
                _ => Some(RawCite::Doc {
                    index: c["document_index"].as_u64()? as usize,
                    quote,
                }),
            }
        })
        .collect()
}

pub(crate) async fn send(state: &AppState, body: &Value, fallbacks: bool) -> Result<Value, AppError> {
    send_timeout(state, body, fallbacks, 180).await
}

/// `send` with its own per-attempt timeout, for long structured outputs.
pub(crate) async fn send_timeout(state: &AppState, body: &Value, fallbacks: bool, seconds: u64) -> Result<Value, AppError> {
    let mut attempt = 0;
    loop {
        attempt += 1;
        let mut req = state
            .http
            .post(API_URL)
            .timeout(Duration::from_secs(seconds))
            .header("x-api-key", state.settings().anthropic_api_key)
            .header("anthropic-version", API_VERSION)
            .json(body);
        if fallbacks {
            req = req.header("anthropic-beta", FALLBACK_BETA);
        }

        let retryable = match req.send().await {
            Ok(resp) => {
                let status = resp.status();
                let payload: Value = resp.json().await.unwrap_or(Value::Null);
                if status.is_success() {
                    return Ok(payload);
                }
                tracing::error!(%status, %payload, "Claude API error");
                if !(status.as_u16() == 429 || status.is_server_error()) {
                    return Err(AppError::Upstream(format!("the AI model returned {status}")));
                }
                format!("the AI model returned {status}")
            }
            Err(e) => {
                tracing::error!(error = %e, "Claude API request failed");
                "could not reach the AI model".to_string()
            }
        };
        if attempt >= 3 {
            return Err(AppError::Upstream(retryable));
        }
        tokio::time::sleep(Duration::from_millis(800 * attempt)).await;
    }
}
