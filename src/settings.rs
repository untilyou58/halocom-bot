//! Platform settings the admin can change from the web app without a restart:
//! the Claude key and models, the Facebook and Zalo apps, the reminder channels
//! (Messenger Page, Telegram bot, email) and the content planner's model and
//! monthly limit. A value saved here overrides `.env`.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::auth::Admin;
use crate::config::Config;
use crate::error::AppError;
use crate::AppState;

#[derive(Clone, Default)]
pub struct Settings {
    pub anthropic_api_key: String,
    pub llm_model: String,
    pub llm_effort: String,
    pub fb_app_id: String,
    pub fb_app_secret: String,
    pub fb_login_config_id: String,
    pub fb_verify_token: String,
    /// Zalo App (developers.zalo.me) that shops' Official Accounts authorize.
    pub zalo_app_id: String,
    pub zalo_app_secret: String,
    /// Signs Zalo webhooks (X-ZEvent-Signature). Shown in the app's Webhook page.
    pub zalo_oa_secret_key: String,
    /// Domain-verification code from the app's "Xác thực domain" page.
    pub zalo_site_verification: String,
    pub notify_page_id: String,
    pub notify_page_token: String,
    pub telegram_bot_token: String,
    pub resend_api_key: String,
    pub email_from: String,
    pub planner_model: String,
    pub planner_effort: String,
    pub content_ai_monthly_limit: i64,
    pub video_monthly_limit: i64,
    /// Cheaper model for light content work (guard checks, quick interviews, notes).
    pub content_fast_model: String,
}

pub type SharedSettings = Arc<RwLock<Settings>>;

/// Every editable key: (name, is a secret).
const KEYS: &[(&str, bool)] = &[
    ("anthropic_api_key", true),
    ("llm_model", false),
    ("llm_effort", false),
    ("fb_app_id", false),
    ("fb_app_secret", true),
    ("fb_login_config_id", false),
    ("fb_verify_token", true),
    ("zalo_app_id", false),
    ("zalo_app_secret", true),
    ("zalo_oa_secret_key", true),
    ("zalo_site_verification", false),
    ("notify_page_id", false),
    ("notify_page_token", true),
    ("telegram_bot_token", true),
    ("resend_api_key", true),
    ("email_from", false),
    ("planner_model", false),
    ("planner_effort", false),
    ("content_ai_monthly_limit", false),
    ("content_fast_model", false),
    ("video_edit_model", false),
    ("video_look_model", false),
    ("video_check_model", false),
    ("video_monthly_limit", false),
];

const EFFORTS: &[&str] = &["low", "medium", "high"];

fn env_value(cfg: &Config, key: &str) -> String {
    match key {
        "anthropic_api_key" => cfg.anthropic_api_key.clone(),
        "llm_model" => cfg.llm_model.clone(),
        "llm_effort" => cfg.llm_effort.clone(),
        "fb_app_id" => cfg.fb_app_id.clone(),
        "fb_app_secret" => cfg.fb_app_secret.clone(),
        "fb_login_config_id" => cfg.fb_login_config_id.clone(),
        "fb_verify_token" => cfg.fb_verify_token.clone(),
        "zalo_app_id" => std::env::var("ZALO_APP_ID").unwrap_or_default(),
        "zalo_app_secret" => std::env::var("ZALO_APP_SECRET").unwrap_or_default(),
        "zalo_oa_secret_key" => std::env::var("ZALO_OA_SECRET_KEY").unwrap_or_default(),
        "zalo_site_verification" => std::env::var("ZALO_SITE_VERIFICATION").unwrap_or_default(),
        "notify_page_id" => cfg.notify_page_id.clone(),
        "notify_page_token" => cfg.notify_page_token.clone(),
        "telegram_bot_token" => cfg.telegram_bot_token.clone(),
        "resend_api_key" => cfg.resend_api_key.clone(),
        "email_from" => cfg.email_from.clone(),
        "planner_model" => cfg.planner_model.clone(),
        "planner_effort" => cfg.planner_effort.clone(),
        "content_ai_monthly_limit" => cfg.content_ai_monthly_limit.to_string(),
        "content_fast_model" => std::env::var("CONTENT_FAST_MODEL").unwrap_or_else(|_| "claude-haiku-5-5".into()),
        // Read by video-worker from the same table; defaults match the worker's.
        "video_edit_model" => std::env::var("VIDEO_EDIT_MODEL").unwrap_or_else(|_| "claude-opus-5-5".into()),
        "video_look_model" => std::env::var("VIDEO_LOOK_MODEL").unwrap_or_else(|_| "claude-haiku-5-5".into()),
        "video_check_model" => std::env::var("VIDEO_CHECK_MODEL").unwrap_or_else(|_| "claude-sonnet-5-5".into()),
        "video_monthly_limit" => std::env::var("VIDEO_MONTHLY_LIMIT").unwrap_or_else(|_| "20".into()),
        _ => String::new(),
    }
}

fn build(cfg: &Config, saved: &HashMap<String, String>) -> Settings {
    let get = |key: &str| saved.get(key).cloned().unwrap_or_else(|| env_value(cfg, key));
    // The planner follows the chat model unless it has its own.
    let planner_model = match saved.get("planner_model") {
        Some(v) => v.clone(),
        None if std::env::var("PLANNER_MODEL").is_ok_and(|v| !v.trim().is_empty()) => cfg.planner_model.clone(),
        None => get("llm_model"),
    };
    Settings {
        anthropic_api_key: get("anthropic_api_key"),
        llm_model: get("llm_model"),
        llm_effort: get("llm_effort"),
        fb_app_id: get("fb_app_id"),
        fb_app_secret: get("fb_app_secret"),
        fb_login_config_id: get("fb_login_config_id"),
        fb_verify_token: get("fb_verify_token"),
        zalo_app_id: get("zalo_app_id").trim().to_string(),
        zalo_app_secret: get("zalo_app_secret").trim().to_string(),
        zalo_oa_secret_key: get("zalo_oa_secret_key").trim().to_string(),
        zalo_site_verification: verification_code(&get("zalo_site_verification")),
        notify_page_id: get("notify_page_id"),
        notify_page_token: get("notify_page_token"),
        telegram_bot_token: get("telegram_bot_token"),
        resend_api_key: get("resend_api_key"),
        email_from: get("email_from"),
        planner_model,
        planner_effort: get("planner_effort"),
        content_ai_monthly_limit: get("content_ai_monthly_limit").parse().unwrap_or(cfg.content_ai_monthly_limit),
        video_monthly_limit: get("video_monthly_limit").parse().unwrap_or(20),
        content_fast_model: get("content_fast_model"),
    }
}

async fn saved(db: &PgPool) -> Result<HashMap<String, String>, sqlx::Error> {
    let rows: Vec<(String, String)> = sqlx::query_as("SELECT key, value FROM platform_settings").fetch_all(db).await?;
    Ok(rows.into_iter().collect())
}

pub async fn load(db: &PgPool, cfg: &Config) -> anyhow::Result<SharedSettings> {
    Ok(Arc::new(RwLock::new(build(cfg, &saved(db).await?))))
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/admin/settings", get(show).put(update))
        .route("/admin/settings/check", post(check))
}

/// "…" plus the last 4 characters, so the admin can tell which key is in use.
fn hint(secret: &str) -> String {
    let chars: Vec<char> = secret.chars().collect();
    if chars.len() <= 8 {
        "đã đặt".into()
    } else {
        format!("…{}", chars[chars.len() - 4..].iter().collect::<String>())
    }
}

async fn show(State(state): State<AppState>, _admin: Admin) -> Result<Json<Value>, AppError> {
    let saved = saved(&state.db).await?;
    let current = state.settings();
    let mut values = serde_json::Map::new();
    for (key, secret) in KEYS {
        let value = env_value(&state.cfg, key);
        let effective = saved.get(*key).cloned().unwrap_or(value.clone());
        let source = if saved.contains_key(*key) { "admin" } else if value.is_empty() { "none" } else { "env" };
        values.insert(
            key.to_string(),
            if *secret {
                json!({ "set": !effective.is_empty(), "hint": if effective.is_empty() { String::new() } else { hint(&effective) }, "source": source })
            } else {
                json!({ "value": effective, "set": !effective.is_empty(), "source": source })
            },
        );
    }
    let base = state.cfg.public_url.trim_end_matches('/');
    let url = |path: &str| if base.is_empty() { String::new() } else { format!("{base}{path}") };
    Ok(Json(json!({
        "values": values,
        "public_url": base,
        "channels": {
            "messenger": !current.notify_page_id.is_empty() && !current.notify_page_token.is_empty(),
            "telegram": !current.telegram_bot_token.is_empty(),
            "email": !current.resend_api_key.is_empty() && !current.email_from.is_empty(),
        },
        "webhook_url": if base.is_empty() { String::new() } else { format!("{base}/webhooks/messenger") },
        "facebook_login": !current.fb_app_id.is_empty() && !current.fb_app_secret.is_empty(),
        "facebook": {
            "webhook_url": url("/webhooks/messenger"),
            "callback_url": url("/oauth/facebook/callback"),
        },
        "zalo": {
            "enabled": !current.zalo_app_id.is_empty() && !current.zalo_app_secret.is_empty(),
            "webhook_url": url("/webhooks/zalo"),
            "callback_url": url("/oauth/zalo/callback"),
            "home_url": url("/"),
            "verifier_url": if current.zalo_site_verification.is_empty() { String::new() } else { url(&format!("/zalo_verifier{}.html", current.zalo_site_verification)) },
        },
        "efforts": EFFORTS,
    })))
}

/// Body: `{ "key": "new value" }` saves (an empty string turns the setting off),
/// `{ "key": null }` goes back to the `.env` value.
async fn update(State(state): State<AppState>, _admin: Admin, Json(body): Json<HashMap<String, Option<String>>>) -> Result<Json<Value>, AppError> {
    let mut clean: Vec<(String, Option<String>)> = Vec::new();
    for (key, value) in body {
        if !KEYS.iter().any(|(k, _)| *k == key) {
            return Err(AppError::BadRequest(format!("Không có cài đặt '{key}'.")));
        }
        let value = value.map(|v| if key == "zalo_site_verification" { verification_code(&v) } else { v.trim().to_string() });
        if let Some(v) = &value {
            validate(&key, v)?;
        }
        clean.push((key, value));
    }
    let mut tx = state.db.begin().await?;
    for (key, value) in &clean {
        match value {
            Some(v) => {
                sqlx::query(
                    "INSERT INTO platform_settings (key, value) VALUES ($1, $2)
                     ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = now()",
                )
                .bind(key)
                .bind(v)
                .execute(&mut *tx)
                .await?;
            }
            None => {
                sqlx::query("DELETE FROM platform_settings WHERE key = $1").bind(key).execute(&mut *tx).await?;
            }
        }
    }
    tx.commit().await?;
    let before = state.settings();
    let next = build(&state.cfg, &saved(&state.db).await?);
    let page_changed = before.notify_page_id != next.notify_page_id || before.notify_page_token != next.notify_page_token;
    // OAs refused while the app keys were wrong get another try with the new ones.
    if before.zalo_app_id != next.zalo_app_id || before.zalo_app_secret != next.zalo_app_secret {
        sqlx::query("UPDATE channels SET token_error = NULL WHERE kind = 'zalo' AND refresh_token IS NOT NULL").execute(&state.db).await?;
    }
    *state.settings.write().unwrap() = next;
    tracing::info!(keys = ?clean.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(), "platform settings changed");

    // A new notification Page is checked and hooked up straight away.
    let messenger = if page_changed && crate::notify::messenger_enabled(&state) {
        Some(crate::notify::connect_notify_page(&state).await)
    } else {
        None
    };
    Ok(Json(json!({ "messenger": messenger.map(|r| match r { Ok(d) => json!({ "ok": true, "detail": d }), Err(e) => json!({ "ok": false, "detail": e }) }) })))
}

fn validate(key: &str, value: &str) -> Result<(), AppError> {
    let bad = |msg: &str| Err(AppError::BadRequest(msg.into()));
    match key {
        "notify_page_id" if !value.is_empty() && !value.chars().all(|c| c.is_ascii_digit()) => bad("Page ID chỉ gồm chữ số."),
        "telegram_bot_token" if !value.is_empty() && !value.contains(':') => bad("Token bot Telegram có dạng 123456789:ABC… (lấy từ @BotFather)."),
        "email_from" if !value.is_empty() && !value.contains('@') => bad("Email gửi đi phải có dạng Halocom <nhac-lich@ten-mien.vn>."),
        "llm_model" | "planner_model" | "content_fast_model" | "video_edit_model" | "video_look_model" | "video_check_model" if !value.starts_with("claude-") => bad("Model phải là một model Claude, ví dụ claude-sonnet-5-5."),
        "llm_effort" | "planner_effort" if !EFFORTS.contains(&value) => bad("Mức suy nghĩ phải là low, medium hoặc high."),
        "fb_app_id" | "zalo_app_id" if !value.is_empty() && !value.chars().all(|c| c.is_ascii_digit()) => bad("App ID chỉ gồm chữ số."),
        "zalo_site_verification" if !value.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') => {
            bad("Mã xác thực domain không hợp lệ: dán mã, thẻ meta hoặc tên file zalo_verifier….html mà Zalo đưa.")
        }
        "anthropic_api_key" if !value.is_empty() && !value.starts_with("sk-ant-") => bad("Key Claude có dạng sk-ant-…"),
        "content_ai_monthly_limit" | "video_monthly_limit" if !value.parse::<i64>().is_ok_and(|n| (0..=1_000_000).contains(&n)) => {
            bad("Hạn mức phải là số từ 0 đến 1.000.000.")
        }
        k if value.chars().count() > 1000 || (k != "email_from" && value.chars().any(char::is_whitespace)) => {
            bad("Giá trị không hợp lệ (có khoảng trắng hoặc quá dài).")
        }
        _ => Ok(()),
    }
}

/// The bare code from what Zalo shows for domain verification: the code
/// itself, the whole `<meta … content="CODE" />` tag, or the file name
/// `zalo_verifierCODE.html`.
fn verification_code(raw: &str) -> String {
    let raw = raw.trim();
    let code = if let Some(at) = raw.find("content=") {
        raw[at + 8..].trim_start_matches(['"', '\'']).split(['"', '\'']).next().unwrap_or("")
    } else {
        raw.trim_start_matches("zalo_verifier").trim_end_matches(".html")
    };
    code.trim().to_string()
}

/// A one-token request with the chat model: checks the key and the model name together.
async fn check_claude(state: &AppState) -> Result<String, String> {
    let s = state.settings();
    ping_models(state, vec![s.llm_model.clone(), s.planner_model.clone()]).await
}

/// The video models, and whether video-worker is taking jobs.
async fn check_video(state: &AppState) -> Result<String, String> {
    let saved = saved(&state.db).await.map_err(|_| "Lỗi đọc cài đặt.".to_string())?;
    let model = |key: &str| saved.get(key).cloned().unwrap_or_else(|| env_value(&state.cfg, key));
    let models = ping_models(state, vec![model("video_edit_model"), model("video_look_model"), model("video_check_model")]).await?;
    let (stuck, running): (i64, i64) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE status = 'queued' AND created_at < now() - interval '3 minutes'),
                count(*) FILTER (WHERE status = 'running' AND heartbeat_at > now() - interval '2 minutes')
         FROM video_jobs",
    )
    .fetch_one(&state.db)
    .await
    .map_err(|_| "Lỗi đọc hàng đợi.".to_string())?;
    if stuck > 0 && running == 0 {
        return Err(format!("{models}. Nhưng có {stuck} video chờ quá 3 phút mà máy dựng không nhận: kiểm tra container video-worker."));
    }
    Ok(format!("{models}. Máy dựng: {}", if running > 0 { "đang dựng" } else { "sẵn sàng" }))
}

async fn ping_models(state: &AppState, mut models: Vec<String>) -> Result<String, String> {
    let s = state.settings();
    if s.anthropic_api_key.is_empty() {
        return Err("Chưa nhập key Claude.".into());
    }
    let mut unique = Vec::new();
    for m in models.drain(..) {
        if !unique.contains(&m) {
            unique.push(m);
        }
    }
    let models = unique;
    let mut lines = Vec::new();
    for model in models {
        let body = json!({ "model": model, "max_tokens": 1, "messages": [{ "role": "user", "content": "ping" }] });
        let resp = state
            .http
            .post(crate::llm::API_URL)
            .timeout(Duration::from_secs(30))
            .header("x-api-key", &s.anthropic_api_key)
            .header("anthropic-version", crate::llm::API_VERSION)
            .json(&body)
            .send()
            .await
            .map_err(|e| format!("Không gọi được Claude: {}", if e.is_timeout() { "hết thời gian chờ" } else { "lỗi mạng" }))?;
        let status = resp.status();
        let data: Value = resp.json().await.unwrap_or(Value::Null);
        if !status.is_success() {
            let message = data["error"]["message"].as_str().unwrap_or("");
            return Err(match status.as_u16() {
                401 => "Key Claude không đúng hoặc đã bị thu hồi.".into(),
                404 => format!("Không có model '{model}' (hoặc key không được dùng model này)."),
                _ => format!("Claude trả về {status}: {message}"),
            });
        }
        lines.push(format!("{model}: dùng được"));
    }
    Ok(lines.join(" · "))
}

/// Checks the App ID and secret with an app access token.
async fn check_facebook(state: &AppState) -> Result<String, String> {
    let s = state.settings();
    if s.fb_app_id.is_empty() || s.fb_app_secret.is_empty() {
        return Err("Chưa nhập App ID và App Secret.".into());
    }
    let url = format!("{}/{}", state.cfg.fb_graph_url.trim_end_matches('/'), s.fb_app_id);
    let token = format!("{}|{}", s.fb_app_id, s.fb_app_secret);
    let resp = state
        .http
        .get(url)
        .query(&[("fields", "name"), ("access_token", token.as_str())])
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|_| "Không gọi được Facebook.".to_string())?;
    let status = resp.status();
    let data: Value = resp.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        return Err(format!("App ID hoặc App Secret không đúng ({}).", data["error"]["message"].as_str().unwrap_or("")));
    }
    let mut detail = format!("App “{}” hợp lệ.", data["name"].as_str().unwrap_or("?"));
    if s.fb_verify_token.is_empty() {
        detail.push_str(" Chưa có Verify token: Facebook sẽ không xác minh được webhook.");
    }
    Ok(detail)
}

#[derive(Deserialize)]
struct CheckRequest {
    channel: String,
}

/// Tries the saved credentials of one channel against the real service.
async fn check(State(state): State<AppState>, _admin: Admin, Json(body): Json<CheckRequest>) -> Result<Json<Value>, AppError> {
    if !state.allow("admin-settings-check", 30, Duration::from_secs(60)) {
        return Err(AppError::TooManyRequests);
    }
    let result = match body.channel.as_str() {
        "claude" => check_claude(&state).await,
        "video" => check_video(&state).await,
        "facebook" => check_facebook(&state).await,
        "zalo" => crate::zalo::check(&state).await,
        "messenger" if crate::notify::messenger_enabled(&state) => crate::notify::connect_notify_page(&state).await,
        "telegram" if crate::notify::telegram_enabled(&state) => crate::notify::check_telegram(&state).await,
        "email" if crate::notify::email_enabled(&state) => crate::notify::check_email(&state).await,
        "messenger" | "telegram" | "email" => Err("Chưa nhập đủ thông tin cho kênh này.".into()),
        _ => return Err(AppError::BadRequest("Kênh không hợp lệ.".into())),
    };
    Ok(Json(match result {
        Ok(detail) => json!({ "ok": true, "detail": detail }),
        Err(detail) => json!({ "ok": false, "detail": detail }),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_show_only_the_end() {
        assert_eq!(hint("123456789:ABCDEFGHxyz9"), "…xyz9");
        assert_eq!(hint("short"), "đã đặt");
    }

    #[test]
    fn values_are_checked() {
        assert!(validate("notify_page_id", "1234567890").is_ok());
        assert!(validate("notify_page_id", "abc").is_err());
        assert!(validate("notify_page_id", "").is_ok());
        assert!(validate("telegram_bot_token", "123:abc").is_ok());
        assert!(validate("telegram_bot_token", "nope").is_err());
        assert!(validate("email_from", "Halocom <a@b.vn>").is_ok());
        assert!(validate("planner_model", "gpt-5").is_err());
        assert!(validate("planner_effort", "medium").is_ok());
        assert!(validate("planner_effort", "max").is_err());
        assert!(validate("content_ai_monthly_limit", "300").is_ok());
        assert!(validate("content_ai_monthly_limit", "-1").is_err());
        assert!(validate("resend_api_key", "re_abc def").is_err());
        assert!(validate("zalo_app_id", "4318").is_ok());
        assert!(validate("zalo_app_id", "abc").is_err());
    }

    #[test]
    fn zalo_verification_code_is_extracted() {
        assert_eq!(verification_code("AbC_12"), "AbC_12");
        assert_eq!(verification_code(r#"<meta property="zalo-platform-site-verification" content="AbC_12" />"#), "AbC_12");
        assert_eq!(verification_code("zalo_verifierAbC_12.html"), "AbC_12");
        assert_eq!(verification_code(""), "");
    }
}
