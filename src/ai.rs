//! One structured answer from Claude: the response is constrained to a JSON
//! schema (`output_config.format`), then checked by our own code. When the
//! check fails, the problems go back to the model, which corrects its answer
//! in the same conversation (at most twice). Every call is logged to `ai_usage`.

use std::time::Instant;

use serde_json::{json, Value};
use uuid::Uuid;

use crate::error::AppError;
use crate::{content, llm, AppState};

/// Which model does the work.
#[derive(Clone, Copy, PartialEq)]
pub enum Tier {
    /// The planner model: scripts, plans, profiles.
    Main,
    /// A cheaper, faster model: checks, short notes, questions.
    Fast,
}

pub struct Ask<'a> {
    pub feature: &'a str,
    pub tier: Tier,
    /// System prompt blocks. Put stable text first and mark it with `cache_control`.
    pub system: Vec<Value>,
    /// The conversation; normally one user message.
    pub messages: Vec<Value>,
    pub schema: Value,
    pub max_tokens: u32,
    /// Seconds per attempt; long plans need more than the default.
    pub timeout: u64,
}

impl<'a> Ask<'a> {
    pub fn new(feature: &'a str, tier: Tier, system: Vec<Value>, user: String, schema: Value) -> Self {
        Ask {
            feature,
            tier,
            system,
            messages: vec![json!({ "role": "user", "content": user })],
            schema,
            max_tokens: 16000,
            timeout: 240,
        }
    }
}

/// A system block that is cached across requests (rules, profile, knowledge).
pub fn cached(text: impl Into<String>) -> Value {
    json!({ "type": "text", "text": text.into(), "cache_control": { "type": "ephemeral" } })
}

/// A system block that changes per request (today, the item at hand).
pub fn plain(text: impl Into<String>) -> Value {
    json!({ "type": "text", "text": text.into() })
}

/// Asks for one JSON value matching `ask.schema`, then runs `check` on it.
/// `check` returns the problems to send back to the model, or `Ok`.
pub async fn json<F>(state: &AppState, tenant_id: Option<Uuid>, mut ask: Ask<'_>, check: F) -> Result<Value, AppError>
where
    F: Fn(&Value) -> Result<(), String>,
{
    let settings = state.settings();
    if settings.anthropic_api_key.is_empty() {
        return Err(AppError::Upstream("AI chưa được cấu hình. Báo quản trị viên nhập key Claude.".into()));
    }
    let (model, effort) = match ask.tier {
        Tier::Main => (settings.planner_model.clone(), settings.planner_effort.clone()),
        Tier::Fast => (settings.content_fast_model.clone(), "low".to_string()),
    };
    let turn_id = Uuid::new_v4();
    let mut last_problem = String::new();
    for attempt in 0..3 {
        let body = json!({
            "model": model,
            "max_tokens": ask.max_tokens,
            "system": ask.system,
            "messages": ask.messages,
            "output_config": { "effort": effort, "format": { "type": "json_schema", "schema": ask.schema } },
            "cache_control": { "type": "ephemeral" },
        });
        let started = Instant::now();
        let resp = llm::send_timeout(state, &body, false, ask.timeout).await?;
        content::log_usage(state, tenant_id, ask.feature, turn_id, &resp, started).await;
        match resp["stop_reason"].as_str() {
            Some("refusal") => {
                tracing::warn!(feature = ask.feature, details = %resp["stop_details"], "model refused");
                return Err(AppError::Upstream("AI không xử lý được yêu cầu này. Bạn thử diễn đạt lại nhé.".into()));
            }
            Some("max_tokens") => {
                tracing::warn!(feature = ask.feature, "structured answer cut off at max_tokens");
                if attempt == 0 {
                    ask.max_tokens = (ask.max_tokens * 2).min(32000);
                    continue;
                }
                return Err(AppError::Upstream("Nội dung AI viết quá dài. Bạn thử yêu cầu ngắn hơn nhé.".into()));
            }
            _ => {}
        }
        let content = resp["content"].as_array().cloned().unwrap_or_default();
        let text: String = content.iter().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).collect();
        let value: Value = match serde_json::from_str(text.trim()) {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(feature = ask.feature, error = %e, "structured answer is not JSON");
                last_problem = "the answer was not valid JSON".into();
                continue;
            }
        };
        match check(&value) {
            Ok(()) => return Ok(value),
            Err(problem) => {
                tracing::info!(feature = ask.feature, attempt, %problem, "structured answer needs a fix");
                last_problem = problem.clone();
                if attempt == 2 {
                    break;
                }
                ask.messages.push(json!({ "role": "assistant", "content": content }));
                ask.messages.push(json!({
                    "role": "user",
                    "content": format!("Your answer has these problems:\n{problem}\n\nReturn the complete corrected JSON, keeping everything that was already right."),
                }));
            }
        }
    }
    tracing::warn!(feature = ask.feature, problem = %last_problem, "structured answer still invalid");
    Err(AppError::Upstream("AI chưa tạo được kết quả đạt yêu cầu. Bạn thử lại nhé.".into()))
}

/// String with at most `max` characters, trimmed.
pub fn clip(text: &str, max: usize) -> String {
    text.trim().chars().take(max).collect()
}

/// A JSON array of strings, cleaned: trimmed, non-empty, at most `max` items of `len` characters.
pub fn strings(value: &Value, max: usize, len: usize) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str())
        .map(|s| clip(s, len))
        .filter(|s| !s.is_empty())
        .take(max)
        .collect()
}

/// AI calls per shop per hour for content features: a safety net against a UI
/// that loops, not a quota (content AI is not billed per call yet).
pub const PER_HOUR: u32 = 60;

pub fn allow(state: &AppState, tenant_id: Uuid) -> Result<(), AppError> {
    if state.allow(&format!("content-ai:{tenant_id}"), PER_HOUR, std::time::Duration::from_secs(3600)) {
        Ok(())
    } else {
        Err(AppError::TooManyRequests)
    }
}
