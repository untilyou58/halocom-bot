//! Auto-replies to comments under a Page's posts. The shop picks which posts the
//! assistant answers; a Page-wide guidance text applies to all of them and each
//! post may add its own. Replies are public comments under the customer's comment.

use std::time::Duration;

use axum::extract::{Path, State};
use axum::routing::{get, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::auth::Tenant;
use crate::error::AppError;
use crate::rag;
use crate::AppState;

const INSTRUCTIONS_MAX: usize = 2000;
const POST_TEXT_MAX: usize = 1000;
const COMMENT_MAX_CHARS: usize = 1000;
const REPLY_MAX_CHARS: usize = 1500;
/// Replies one Page may post per minute, however many people comment.
const PAGE_REPLIES_PER_MINUTE: u32 = 20;
/// A person does not answer a comment the second it appears.
const REPLY_DELAY: Duration = Duration::from_secs(8);

const COMMENT_NOTE: &str = "\
This reply will be posted as a PUBLIC comment under one of the shop's Facebook posts; \
everyone can read it. It is not a private chat. Write one short reply of one to three \
sentences in plain text: no markdown, no lists, no headings. Answer only what the comment \
asks, using the documents. Never ask for or repeat a phone number, address or any other \
private detail in public. When the person needs a quote, a booking or an order, or has to \
give their details, invite them warmly to message the Page (inbox) instead. Do not create \
orders or leads here.\n\n\
If the comment is spam, abuse, only a tag, emoji or sticker, a complaint that needs a \
person, or something you cannot answer reliably from the documents, reply with exactly \
[[SKIP]] and nothing else.";

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/channels/{id}/comments", get(overview))
        .route("/v1/channels/{id}/comments/rule", put(save_rule))
}

/// The Page id and token of a channel this shop owns.
async fn owned_channel(state: &AppState, tenant: &Tenant, id: Uuid) -> Result<(String, String), AppError> {
    sqlx::query_as("SELECT external_id, access_token FROM channels WHERE id = $1 AND tenant_id = $2 AND kind = 'messenger'")
        .bind(id)
        .bind(tenant.id)
        .fetch_optional(&state.db)
        .await?
        .ok_or(AppError::NotFound)
}

fn clip(text: &str, max: usize) -> String {
    text.trim().chars().take(max).collect()
}

/// Recent posts of the Page, or a message for the owner when Facebook refuses.
async fn recent_posts(state: &AppState, page_id: &str, token: &str) -> Result<Vec<Value>, String> {
    let url = format!("{}/{page_id}/published_posts", state.cfg.fb_graph_url.trim_end_matches('/'));
    let resp = state
        .http
        .get(url)
        .query(&[("fields", "id,message,created_time,permalink_url"), ("limit", "25"), ("access_token", token)])
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|_| "Không kết nối được tới Facebook. Bạn thử lại sau nhé.".to_string())?;
    let status = resp.status();
    let body: Value = resp.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        tracing::warn!(%status, error = %body["error"]["message"], "could not list Page posts");
        return Err("Facebook chưa cho đọc bài đăng của Trang. Hãy bấm “Kết nối bằng Facebook” lại để cấp thêm quyền đọc và trả lời bình luận.".into());
    }
    Ok(body["data"].as_array().cloned().unwrap_or_default())
}

async fn overview(State(state): State<AppState>, tenant: Tenant, Path(id): Path<Uuid>) -> Result<Json<Value>, AppError> {
    let (page_id, token) = owned_channel(&state, &tenant, id).await?;
    let instructions: Option<(String,)> =
        sqlx::query_as("SELECT instructions FROM comment_pages WHERE tenant_id = $1 AND page_id = $2")
            .bind(tenant.id)
            .bind(&page_id)
            .fetch_optional(&state.db)
            .await?;
    let rules: Vec<(String, bool, String, String, bool)> = sqlx::query_as(
        "SELECT post_id, enabled, instructions, post_text, removed_at IS NOT NULL
         FROM comment_rules WHERE tenant_id = $1 AND page_id = $2",
    )
    .bind(tenant.id)
    .bind(&page_id)
    .fetch_all(&state.db)
    .await?;
    let (posts, warning) = match recent_posts(&state, &page_id, &token).await {
        Ok(posts) => (posts, None),
        Err(message) => (Vec::new(), Some(message)),
    };
    let mut listed: Vec<Value> = posts
        .iter()
        .filter_map(|p| {
            let post_id = p["id"].as_str()?;
            let rule = rules.iter().find(|r| r.0 == post_id);
            Some(json!({
                "id": post_id,
                "message": clip(p["message"].as_str().unwrap_or(""), 300),
                "created_time": p["created_time"],
                "url": p["permalink_url"],
                "enabled": rule.is_some_and(|r| r.1),
                "instructions": rule.map(|r| r.2.clone()).unwrap_or_default(),
                "gone": false,
            }))
        })
        .collect();
    // Saved settings of posts that are no longer in the recent list (older, or
    // deleted on Facebook) stay visible, so nothing the owner set up is lost.
    if warning.is_none() {
        for (post_id, enabled, rule_instructions, post_text, removed) in &rules {
            if listed.iter().any(|p| p["id"] == post_id.as_str()) || !(*enabled || !rule_instructions.is_empty()) {
                continue;
            }
            listed.push(json!({
                "id": post_id, "message": clip(post_text, 300), "created_time": Value::Null,
                "url": format!("https://www.facebook.com/{post_id}"), "enabled": enabled,
                "instructions": rule_instructions, "gone": true, "removed": removed,
            }));
        }
    }
    Ok(Json(json!({ "instructions": instructions.map(|i| i.0).unwrap_or_default(), "posts": listed, "warning": warning })))
}

#[derive(Deserialize)]
struct RuleBody {
    /// Absent: the Page-wide guidance.
    post_id: Option<String>,
    enabled: Option<bool>,
    instructions: Option<String>,
    /// The post's text, kept so the assistant knows what people are commenting on.
    post_text: Option<String>,
}

async fn save_rule(
    State(state): State<AppState>,
    tenant: Tenant,
    Path(id): Path<Uuid>,
    Json(body): Json<RuleBody>,
) -> Result<Json<Value>, AppError> {
    let (page_id, _) = owned_channel(&state, &tenant, id).await?;
    let instructions = body.instructions.as_deref().map(|t| clip(t, INSTRUCTIONS_MAX));
    match body.post_id.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
        None => {
            sqlx::query(
                "INSERT INTO comment_pages (tenant_id, page_id, instructions) VALUES ($1, $2, COALESCE($3, ''))
                 ON CONFLICT (tenant_id, page_id) DO UPDATE SET instructions = COALESCE($3, comment_pages.instructions)",
            )
            .bind(tenant.id)
            .bind(&page_id)
            .bind(instructions)
                .execute(&state.db)
                .await?;
        }
        Some(post_id) => {
            sqlx::query(
                "INSERT INTO comment_rules (tenant_id, page_id, post_id, enabled, instructions, post_text)
                 VALUES ($1, $2, $3, COALESCE($4, false), COALESCE($5, ''), COALESCE($6, ''))
                 ON CONFLICT (tenant_id, page_id, post_id) DO UPDATE SET
                     enabled = COALESCE($4, comment_rules.enabled),
                     instructions = COALESCE($5, comment_rules.instructions),
                     post_text = COALESCE($6, comment_rules.post_text),
                     updated_at = now()",
            )
            .bind(tenant.id)
            .bind(&page_id)
            .bind(post_id)
            .bind(body.enabled)
            .bind(instructions)
            .bind(body.post_text.as_deref().map(|t| clip(t, POST_TEXT_MAX)))
            .execute(&state.db)
            .await?;
        }
    }
    Ok(Json(json!({ "ok": true })))
}

fn text_of(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

enum Outcome {
    Replied(String),
    /// The assistant chose not to answer (spam, a complaint, unsure).
    Skipped,
    /// Over a rate limit or the monthly quota.
    Limited,
}

/// A `feed` change from the Page webhook. Every comment is logged; only new
/// comments on posts the shop turned on get an answer.
pub async fn handle_feed(state: &AppState, page_id: &str, value: &Value) -> anyhow::Result<()> {
    if value["verb"] == "remove" {
        // Deleted on Facebook: keep the record, mark it.
        if value["item"] == "comment" {
            sqlx::query("UPDATE comment_log SET removed_at = now() WHERE page_id = $1 AND comment_id = $2")
                .bind(page_id)
                .bind(text_of(&value["comment_id"]))
                .execute(&state.db)
                .await?;
        } else if !text_of(&value["post_id"]).is_empty() {
            sqlx::query("UPDATE comment_rules SET removed_at = now() WHERE page_id = $1 AND post_id = $2")
                .bind(page_id)
                .bind(text_of(&value["post_id"]))
                .execute(&state.db)
                .await?;
        }
        return Ok(());
    }
    if value["item"] != "comment" || value["verb"] != "add" {
        return Ok(());
    }
    let (comment_id, post_id, parent_id) = (text_of(&value["comment_id"]), text_of(&value["post_id"]), text_of(&value["parent_id"]));
    let (from_id, from_name) = (text_of(&value["from"]["id"]), text_of(&value["from"]["name"]));
    let message = clip(value["message"].as_str().unwrap_or(""), COMMENT_MAX_CHARS);
    // The Page's own comments (including our replies) never get an answer.
    if comment_id.is_empty() || post_id.is_empty() || from_id.is_empty() || from_id == page_id {
        return Ok(());
    }
    let message = if message.is_empty() { "(hình ảnh hoặc nhãn dán)".to_string() } else { message };

    let channel: Option<(Uuid, Uuid, String, String)> = sqlx::query_as(
        "SELECT c.tenant_id, c.notebook_id, c.access_token,
                COALESCE((SELECT instructions FROM comment_pages p WHERE p.tenant_id = c.tenant_id AND p.page_id = c.external_id), '')
         FROM channels c JOIN tenants t ON t.id = c.tenant_id AND t.status = 'active'
         WHERE c.kind = 'messenger' AND c.external_id = $1",
    )
    .bind(page_id)
    .fetch_optional(&state.db)
    .await?;
    let Some((tenant_id, notebook_id, token, page_rule)) = channel else {
        return Ok(());
    };
    let rule: Option<(String, String)> = sqlx::query_as(
        "SELECT instructions, post_text FROM comment_rules WHERE tenant_id = $1 AND page_id = $2 AND post_id = $3 AND enabled",
    )
    .bind(tenant_id)
    .bind(page_id)
    .bind(&post_id)
    .fetch_optional(&state.db)
    .await?;

    let external_id = format!("fbcomment:{page_id}:{from_id}");
    // A reply inside a thread only gets an answer when we already spoke with this
    // person here; otherwise every nested remark between customers would be answered.
    let mut eligible = rule.is_some();
    if eligible && !parent_id.is_empty() && parent_id != post_id {
        let known: Option<(Uuid,)> =
            sqlx::query_as("SELECT id FROM conversations WHERE notebook_id = $1 AND external_id = $2")
                .bind(notebook_id)
                .bind(&external_id)
                .fetch_optional(&state.db)
                .await?;
        eligible = known.is_some();
    }
    // The log row doubles as the guard against Facebook delivering an event twice.
    let fresh = sqlx::query(
        "INSERT INTO comment_log (page_id, tenant_id, notebook_id, comment_id, post_id, parent_id, from_id, from_name, message, status)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) ON CONFLICT (page_id, comment_id) DO NOTHING",
    )
    .bind(page_id)
    .bind(tenant_id)
    .bind(notebook_id)
    .bind(&comment_id)
    .bind(&post_id)
    .bind(Some(&parent_id).filter(|p| !p.is_empty()))
    .bind(&from_id)
    .bind(Some(&from_name).filter(|n| !n.trim().is_empty()))
    .bind(&message)
    .bind(if eligible { "pending" } else { "off" })
    .execute(&state.db)
    .await?
    .rows_affected()
        == 1;
    let Some((post_rule, post_text)) = rule.filter(|_| fresh && eligible) else {
        if fresh {
            tracing::info!(%page_id, %post_id, %comment_id, "comment on a post that is not turned on");
        }
        return Ok(());
    };

    let result = answer_comment(
        state, page_id, tenant_id, notebook_id, &token, &comment_id, external_id, &from_name, message, &page_rule, &post_rule, &post_text,
    )
    .await;
    let (status, reply, error) = match &result {
        Ok(Outcome::Replied(text)) => ("replied", Some(text.as_str()), None),
        Ok(Outcome::Skipped) => ("skipped", None, None),
        Ok(Outcome::Limited) => ("limited", None, None),
        Err(e) => ("failed", None, Some(format!("{e:#}"))),
    };
    sqlx::query(
        "UPDATE comment_log SET status = $3, reply = $4, error = $5,
             replied_at = CASE WHEN $3 = 'replied' THEN now() END
         WHERE page_id = $1 AND comment_id = $2",
    )
    .bind(page_id)
    .bind(&comment_id)
    .bind(status)
    .bind(reply)
    .bind(error.as_deref().map(|e| clip(e, 500)))
    .execute(&state.db)
    .await?;
    result.map(|_| ())
}

#[allow(clippy::too_many_arguments)]
async fn answer_comment(
    state: &AppState,
    page_id: &str,
    tenant_id: Uuid,
    notebook_id: Uuid,
    token: &str,
    comment_id: &str,
    external_id: String,
    from_name: &str,
    message: String,
    page_rule: &str,
    post_rule: &str,
    post_text: &str,
) -> anyhow::Result<Outcome> {
    if !state.allow(&format!("comment-page:{page_id}"), PAGE_REPLIES_PER_MINUTE, Duration::from_secs(60)) {
        tracing::warn!(%page_id, "too many comments; one left unanswered");
        return Ok(Outcome::Limited);
    }
    tokio::time::sleep(REPLY_DELAY).await;

    let mut note = COMMENT_NOTE.to_string();
    if !post_text.trim().is_empty() {
        note.push_str(&format!("\n\nThe post being commented on says:\n{}", post_text.trim()));
    }
    if !page_rule.trim().is_empty() {
        note.push_str(&format!("\n\nGuidance from the shop for all comment replies:\n{}", page_rule.trim()));
    }
    if !post_rule.trim().is_empty() {
        note.push_str(&format!("\n\nGuidance from the shop for this post (it takes precedence):\n{}", post_rule.trim()));
    }
    let output = match rag::chat(
        state,
        rag::ChatInput {
            tenant_id,
            notebook_id,
            message,
            conversation_id: None,
            external_id: Some(external_id),
            customer_name: Some(from_name.to_string()).filter(|n| !n.trim().is_empty()),
            web_search: false,
            citation_markers: false,
            resume: false,
            stored: false,
            extra_note: Some(note),
        },
    )
    .await
    {
        Ok(output) => output,
        // Over a limit or the monthly quota: stay quiet in public.
        Err(e @ (AppError::TooManyRequests | AppError::Forbidden(_))) => {
            tracing::warn!(error = ?e, %page_id, "comment left unanswered");
            return Ok(Outcome::Limited);
        }
        Err(e) => return Err(e.into()),
    };
    let answer = output.answer.replace(rag::SKIP_TAG, "");
    // A handoff turn holds an apology written for a private chat; staying silent
    // lets a person answer the comment.
    if output.handoff || output.answer.contains(rag::SKIP_TAG) || answer.trim().is_empty() {
        return Ok(Outcome::Skipped);
    }
    let answer = clip(&answer, REPLY_MAX_CHARS);

    let url = format!("{}/{comment_id}/comments", state.cfg.fb_graph_url.trim_end_matches('/'));
    let resp = state
        .http
        .post(url)
        .query(&[("access_token", token)])
        .form(&[("message", answer.as_str())])
        .send()
        .await?;
    if !resp.status().is_success() {
        let status = resp.status();
        let detail = resp.text().await.unwrap_or_default();
        anyhow::bail!("Facebook refused the comment reply ({status}): {detail}");
    }
    Ok(Outcome::Replied(answer))
}

/// A Page reconnected to an assistant: its saved comment history follows it.
pub async fn adopt(state: &AppState, tenant_id: Uuid, notebook_id: Uuid, page_id: &str) {
    let result = sqlx::query("UPDATE comment_log SET notebook_id = $1 WHERE tenant_id = $2 AND page_id = $3")
        .bind(notebook_id)
        .bind(tenant_id)
        .bind(page_id)
        .execute(&state.db)
        .await;
    if let Err(e) = result {
        tracing::warn!(error = ?e, %page_id, "could not move comment history to the reconnected assistant");
    }
}
