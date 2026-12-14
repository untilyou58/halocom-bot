//! Zalo Official Account (OA): one platform-owned Zalo App (keys in Cài đặt hệ
//! thống → Zalo), many shop OAs (one `channels` row each, kind 'zalo').
//!
//! - Connect: OAuth v4 for OA with PKCE. The shop's OA admin picks the OA on
//!   Zalo and Zalo sends the browser back with a code, which buys an OA access
//!   token (25 hours) and a refresh token (3 months, works only once). A
//!   background loop renews tokens well before they expire, which also keeps
//!   the refresh token alive for shops that are quiet for a while.
//! - Webhook `/webhooks/zalo`: customer messages (answered like Messenger: a
//!   burst gets one reply, paced like a person), follows, information a person
//!   shares with the OA, and messages the OA sends. A message typed by staff in
//!   the OA chat tool (it carries `sender.admin_id`) pauses the assistant.
//! - Customers are `external_id = zalo:{oa_id}:{user_id}`: Zalo user ids are
//!   different for every OA.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::auth::Tenant;
use crate::channels::{self, id_string, ERROR_REPLY, MAX_INBOUND_CHARS, READING_PAUSE, TEXT_ONLY_REPLY};
use crate::error::AppError;
use crate::rag;
use crate::AppState;

const OAUTH_URL: &str = "https://oauth.zaloapp.com/v4/oa";
const API_URL: &str = "https://openapi.zalo.me";
const PENDING_TTL: Duration = Duration::from_secs(15 * 60);
/// Error codes meaning the access token is no longer valid.
const TOKEN_ERRORS: &[i64] = &[-124, -216, -220];
/// How often tokens are checked, and how long before expiry they are renewed.
const RENEW_EVERY: Duration = Duration::from_secs(10 * 60);
const RENEW_BEFORE_HOURS: i64 = 2;
/// Profiles are fetched again after this long, to pick up a new name or avatar.
const PROFILE_MAX_AGE_DAYS: i64 = 7;
/// Text of the file Zalo asks for when verifying the domain with an HTML file.
const VERIFIER_BODY: &str = "There Is No Limit To What You Can Accomplish Using Zalo!";

/// One OA authorization in progress, keyed by the `state` value sent through Zalo.
pub struct Pending {
    tenant_id: Uuid,
    notebook_id: Uuid,
    /// PKCE secret: the code Zalo returns only buys a token together with it.
    verifier: String,
    started: Instant,
}

pub type PendingLogins = Arc<Mutex<HashMap<String, Pending>>>;

/// The latest webhook call, shown to the admin while setting the app up.
static LAST_WEBHOOK: Mutex<Option<(DateTime<Utc>, &'static str)>> = Mutex::new(None);
/// Refresh tokens work once: two renewals of the same OA must never overlap.
static RENEWING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/zalo/config", get(config))
        .route("/v1/notebooks/{id}/channels/zalo/start", post(start))
        .route("/oauth/zalo/callback", get(callback))
        .route("/webhooks/zalo", get(|| async { "ok" }).post(receive_webhook))
        .route("/{file}", get(verifier_file))
}

pub fn enabled(state: &AppState) -> bool {
    let s = state.settings();
    !s.zalo_app_id.is_empty() && !s.zalo_app_secret.is_empty()
}

async fn config(State(state): State<AppState>, _tenant: Tenant) -> Json<Value> {
    Json(json!({ "enabled": enabled(&state) }))
}

// ---- connecting an OA ----

async fn start(State(state): State<AppState>, tenant: Tenant, Path(id): Path<Uuid>, headers: HeaderMap) -> Result<Json<Value>, AppError> {
    if !enabled(&state) {
        return Err(AppError::BadRequest("Nền tảng chưa cấu hình ứng dụng Zalo.".into()));
    }
    let found: Option<(Uuid,)> = sqlx::query_as("SELECT id FROM notebooks WHERE id = $1 AND tenant_id = $2")
        .bind(id)
        .bind(tenant.id)
        .fetch_optional(&state.db)
        .await?;
    found.ok_or(AppError::NotFound)?;

    let redirect_uri = format!("{}/oauth/zalo/callback", crate::facebook::public_origin(&state, &headers));
    let key = random_text(32);
    let verifier = random_text(43);
    let mut url = url::Url::parse(&format!("{OAUTH_URL}/permission")).map_err(|e| anyhow::anyhow!(e))?;
    url.query_pairs_mut()
        .append_pair("app_id", &state.settings().zalo_app_id)
        .append_pair("redirect_uri", &redirect_uri)
        .append_pair("code_challenge", &code_challenge(&verifier))
        .append_pair("state", &key);

    let mut logins = state.zalo_logins.lock().unwrap();
    logins.retain(|_, p| p.started.elapsed() < PENDING_TTL);
    logins.insert(key, Pending { tenant_id: tenant.id, notebook_id: id, verifier, started: Instant::now() });
    Ok(Json(json!({ "url": url.as_str() })))
}

/// Zalo sends the browser back here with `code` and `oa_id`. Nothing is
/// trusted beyond `state`, which must match an authorization this server
/// started; the code is useless without that authorization's PKCE verifier.
async fn callback(State(state): State<AppState>, Query(query): Query<HashMap<String, String>>) -> Redirect {
    let fail = |reason: &str| Redirect::to(&format!("/?zalo_error={reason}"));
    tracing::info!(has_code = query.contains_key("code"), has_state = query.contains_key("state"), oa_id = ?query.get("oa_id"), "Zalo callback reached");
    let Some(code) = query.get("code").filter(|c| !c.is_empty()) else {
        tracing::warn!(error = ?query.get("error"), reason = ?query.get("error_reason"), "Zalo authorization was refused");
        return fail("cancelled");
    };
    let pending = {
        let mut logins = state.zalo_logins.lock().unwrap();
        logins.retain(|_, p| p.started.elapsed() < PENDING_TTL);
        match query.get("state") {
            Some(key) => logins.remove(key),
            // Should Zalo leave `state` out, a single authorization in progress can only be that one.
            None if logins.len() == 1 => {
                let key = logins.keys().next().cloned().unwrap_or_default();
                logins.remove(&key)
            }
            None => None,
        }
    };
    let Some(pending) = pending else {
        tracing::warn!("Zalo callback: unknown or expired state (server restarted, or more than 15 minutes passed)");
        return fail("expired");
    };
    let app_id = state.settings().zalo_app_id;
    let tokens = match token_request(
        &state,
        &[("code", code.as_str()), ("app_id", &app_id), ("grant_type", "authorization_code"), ("code_verifier", &pending.verifier)],
    )
    .await
    {
        Ok(tokens) => tokens,
        Err(e) => {
            tracing::warn!(error = ?e, "Zalo callback: could not get the OA token");
            return fail("token");
        }
    };

    // The OA's own id and name, so the console can show which OA is connected.
    let info = get_json(&state, &tokens.access, "/v2.0/oa/getoa", &[]).await.unwrap_or(Value::Null);
    if error_code(&info) != 0 {
        tracing::warn!(error = %info, "Zalo getoa failed");
    }
    let oa = &info["data"];
    let oa_id = Some(id_string(&oa["oa_id"])).filter(|s| !s.is_empty()).or_else(|| query.get("oa_id").cloned()).unwrap_or_default();
    if oa_id.is_empty() {
        return fail("token");
    }
    let name = oa["name"].as_str().map(str::to_string);
    let avatar = oa["avatar"].as_str().map(str::to_string);

    // An OA answers from one assistant; reconnecting moves it, but never across shops.
    let saved: Result<Option<(Uuid,)>, _> = sqlx::query_as(
        "INSERT INTO channels (id, tenant_id, notebook_id, kind, external_id, access_token, refresh_token, token_expires_at, name, avatar)
         VALUES ($1, $2, $3, 'zalo', $4, $5, $6, now() + make_interval(secs => $7), $8, $9)
         ON CONFLICT (kind, external_id) DO UPDATE
             SET notebook_id = EXCLUDED.notebook_id, access_token = EXCLUDED.access_token,
                 refresh_token = EXCLUDED.refresh_token, token_expires_at = EXCLUDED.token_expires_at,
                 token_error = NULL, send_error = NULL, send_error_at = NULL, name = EXCLUDED.name, avatar = EXCLUDED.avatar
             WHERE channels.tenant_id = EXCLUDED.tenant_id
         RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(pending.tenant_id)
    .bind(pending.notebook_id)
    .bind(&oa_id)
    .bind(&tokens.access)
    .bind(&tokens.refresh)
    .bind(tokens.expires_in as f64)
    .bind(&name)
    .bind(&avatar)
    .fetch_optional(&state.db)
    .await;
    match saved {
        Ok(Some(_)) => {
            tracing::info!(%oa_id, tenant = %pending.tenant_id, "Zalo OA connected");
            Redirect::to(&format!("/?zalo=connected&nb={}", pending.notebook_id))
        }
        Ok(None) => fail("taken"),
        Err(e) => {
            tracing::error!(error = ?e, "could not save Zalo channel");
            fail("token")
        }
    }
}

/// 43 random letters and digits (the PKCE verifier) or any other length.
fn random_text(len: usize) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut out = String::with_capacity(len);
    while out.len() < len {
        let mut hasher = Sha256::new();
        for _ in 0..4 {
            hasher.update(Uuid::new_v4().as_bytes());
        }
        // Bytes past 247 would make the first letters likelier than the rest.
        for b in hasher.finalize().into_iter().filter(|b| *b < 248) {
            if out.len() == len {
                break;
            }
            out.push(ALPHABET[(b % 62) as usize] as char);
        }
    }
    out
}

/// PKCE S256: base64url, without padding, of the SHA-256 of the verifier.
fn code_challenge(verifier: &str) -> String {
    base64url(&Sha256::digest(verifier.as_bytes()))
}

fn base64url(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (chunk[0] as u32) << 16 | (*chunk.get(1).unwrap_or(&0) as u32) << 8 | *chunk.get(2).unwrap_or(&0) as u32;
        for i in 0..=chunk.len() {
            out.push(TABLE[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

// ---- tokens ----

#[derive(Debug)]
struct Tokens {
    access: String,
    refresh: String,
    expires_in: i64,
}

#[derive(Debug)]
enum TokenError {
    /// Zalo answered no: the code or refresh token is used up, expired or revoked.
    Rejected(String),
    /// Zalo could not be reached, or the platform is not configured: try again later.
    Unreachable(String),
}

async fn token_request(state: &AppState, form: &[(&str, &str)]) -> Result<Tokens, TokenError> {
    let secret = state.settings().zalo_app_secret;
    if secret.is_empty() {
        return Err(TokenError::Unreachable("Zalo App Secret is not set".into()));
    }
    let resp = state
        .http
        .post(format!("{OAUTH_URL}/access_token"))
        .header("secret_key", secret)
        .form(form)
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| TokenError::Unreachable(e.to_string()))?;
    let data: Value = resp.json().await.map_err(|e| TokenError::Unreachable(e.to_string()))?;
    let access = data["access_token"].as_str().unwrap_or("").to_string();
    if access.is_empty() {
        return Err(TokenError::Rejected(describe(&data)));
    }
    let expires_in = match &data["expires_in"] {
        Value::String(s) => s.parse().unwrap_or(90_000),
        v => v.as_i64().unwrap_or(90_000),
    };
    Ok(Tokens { access, refresh: data["refresh_token"].as_str().unwrap_or("").to_string(), expires_in })
}

/// A short "code: message" from a Zalo error response.
fn describe(data: &Value) -> String {
    let message = ["error_description", "error_reason", "message", "error_name"]
        .iter()
        .find_map(|k| data[*k].as_str().filter(|s| !s.is_empty()))
        .unwrap_or("không rõ lý do");
    format!("{}: {message}", data["error"])
}

fn error_code(data: &Value) -> i64 {
    match &data["error"] {
        Value::Number(n) => n.as_i64().unwrap_or(-1),
        Value::String(s) => s.parse().unwrap_or(-1),
        _ => 0,
    }
}

enum Renew<'a> {
    /// Renew if the token expires within this long.
    Within(chrono::Duration),
    /// Zalo just refused this token: renew unless someone already did.
    Refused(&'a str),
}

/// A working access token for the channel, renewed first when it is about to expire.
async fn access_token(state: &AppState, channel_id: Uuid) -> anyhow::Result<String> {
    let (token, expires): (String, Option<DateTime<Utc>>) =
        sqlx::query_as("SELECT access_token, token_expires_at FROM channels WHERE id = $1 AND kind = 'zalo'")
            .bind(channel_id)
            .fetch_one(&state.db)
            .await?;
    if expires.is_some_and(|e| e > Utc::now() + chrono::Duration::minutes(5)) {
        return Ok(token);
    }
    renew(state, channel_id, Renew::Within(chrono::Duration::minutes(5))).await
}

/// Buys a new access token (and refresh token) with the refresh token.
async fn renew(state: &AppState, channel_id: Uuid, when: Renew<'_>) -> anyhow::Result<String> {
    let _one_at_a_time = RENEWING.lock().await;
    let row: Option<(String, Option<String>, Option<DateTime<Utc>>, Option<String>)> = sqlx::query_as(
        "SELECT access_token, refresh_token, token_expires_at, token_error FROM channels WHERE id = $1 AND kind = 'zalo'",
    )
    .bind(channel_id)
    .fetch_optional(&state.db)
    .await?;
    let Some((token, refresh, expires, error)) = row else {
        anyhow::bail!("Zalo channel {channel_id} is gone");
    };
    match when {
        Renew::Within(left) if expires.is_some_and(|e| e > Utc::now() + left) => return Ok(token),
        Renew::Refused(refused) if refused != token => return Ok(token),
        _ => {}
    }
    if let Some(error) = error {
        anyhow::bail!("Zalo OA must be connected again ({error})");
    }
    let refresh = refresh.unwrap_or_default();
    let app_id = state.settings().zalo_app_id;
    let result = if refresh.is_empty() {
        Err(TokenError::Rejected("no refresh token".into()))
    } else {
        token_request(state, &[("refresh_token", refresh.as_str()), ("app_id", &app_id), ("grant_type", "refresh_token")]).await
    };
    match result {
        Ok(tokens) => {
            sqlx::query(
                "UPDATE channels SET access_token = $2, refresh_token = COALESCE(NULLIF($3, ''), refresh_token),
                        token_expires_at = now() + make_interval(secs => $4), token_error = NULL
                 WHERE id = $1",
            )
            .bind(channel_id)
            .bind(&tokens.access)
            .bind(&tokens.refresh)
            .bind(tokens.expires_in as f64)
            .execute(&state.db)
            .await?;
            tracing::info!(%channel_id, "Zalo OA token renewed");
            Ok(tokens.access)
        }
        Err(TokenError::Rejected(why)) => {
            tracing::warn!(%channel_id, %why, "Zalo OA token cannot be renewed; the shop must reconnect");
            sqlx::query("UPDATE channels SET token_error = $2 WHERE id = $1").bind(channel_id).bind(&why).execute(&state.db).await?;
            anyhow::bail!("Zalo refused to renew the OA token: {why}")
        }
        Err(TokenError::Unreachable(why)) => anyhow::bail!("could not renew the Zalo OA token: {why}"),
    }
}

/// Renews tokens ahead of time. Also what keeps a quiet shop's refresh
/// token (3 months) from running out.
pub fn spawn(state: AppState) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(RENEW_EVERY);
        loop {
            ticker.tick().await;
            if !enabled(&state) {
                continue;
            }
            let due: Vec<(Uuid,)> = match sqlx::query_as(
                "SELECT id FROM channels WHERE kind = 'zalo' AND token_error IS NULL AND refresh_token IS NOT NULL
                   AND (token_expires_at IS NULL OR token_expires_at < now() + make_interval(hours => $1))",
            )
            .bind(RENEW_BEFORE_HOURS as i32)
            .fetch_all(&state.db)
            .await
            {
                Ok(rows) => rows,
                Err(e) => {
                    tracing::error!(error = ?e, "Zalo token pass failed");
                    continue;
                }
            };
            for (id,) in due {
                if let Err(e) = renew(&state, id, Renew::Within(chrono::Duration::hours(RENEW_BEFORE_HOURS))).await {
                    tracing::warn!(error = %e, channel = %id, "Zalo token renewal failed");
                }
            }
        }
    });
}

async fn get_json(state: &AppState, token: &str, path: &str, query: &[(&str, &str)]) -> anyhow::Result<Value> {
    let resp = state
        .http
        .get(format!("{API_URL}{path}"))
        .header("access_token", token)
        .query(query)
        .timeout(Duration::from_secs(10))
        .send()
        .await?;
    Ok(resp.json().await?)
}

/// Calls the OA API with the channel's token, renewing it once if Zalo refuses it.
async fn call(state: &AppState, channel_id: Uuid, request: impl Fn(&str) -> reqwest::RequestBuilder) -> anyhow::Result<Value> {
    let mut token = access_token(state, channel_id).await?;
    let mut retried = false;
    loop {
        let data: Value = request(&token).timeout(Duration::from_secs(15)).send().await?.json().await?;
        if !retried && TOKEN_ERRORS.contains(&error_code(&data)) {
            retried = true;
            let fresh = renew(state, channel_id, Renew::Refused(&token)).await?;
            token = fresh;
            continue;
        }
        return Ok(data);
    }
}

// ---- webhook ----

/// `X-ZEvent-Signature` is `mac=` + hex SHA-256 of app id + raw body + timestamp + OA Secret Key.
fn signature_ok(header: Option<&str>, app_id: &str, body: &[u8], timestamp: &str, key: &str) -> bool {
    let Some(given) = header.map(str::trim).filter(|h| !h.is_empty()) else {
        return false;
    };
    let given = given.strip_prefix("mac=").unwrap_or(given).to_ascii_lowercase();
    let mut hasher = Sha256::new();
    hasher.update(app_id.as_bytes());
    hasher.update(body);
    hasher.update(timestamp.as_bytes());
    hasher.update(key.as_bytes());
    let expected = hex::encode(hasher.finalize());
    // Constant time, so the comparison does not leak how much of a guess was right.
    given.len() == expected.len() && given.bytes().zip(expected.bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
}

fn note_webhook(outcome: &'static str) {
    *LAST_WEBHOOK.lock().unwrap() = Some((Utc::now(), outcome));
}

/// Zalo wants a 200 within 2 seconds, so every event is handled in the background.
/// The answer is always 200: Zalo refuses to save a Webhook URL that answers
/// its test call with anything else, and only retries when it cannot connect,
/// so an error status protects nothing. What cannot be verified is ignored.
async fn receive_webhook(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> StatusCode {
    let settings = state.settings();
    if settings.zalo_app_id.is_empty() || settings.zalo_oa_secret_key.is_empty() {
        tracing::warn!("Zalo webhook ignored: Zalo App ID or OA Secret Key is not set");
        note_webhook("đã nhận nhưng bỏ qua: chưa nhập App ID / OA Secret Key");
        return StatusCode::OK;
    }
    let Ok(payload) = serde_json::from_slice::<Value>(&body) else {
        tracing::info!(bytes = body.len(), "Zalo webhook without a JSON body (test call?) ignored");
        note_webhook("đã nhận (không có dữ liệu sự kiện)");
        return StatusCode::OK;
    };
    let app_id = id_string(&payload["app_id"]);
    let timestamp = id_string(&payload["timestamp"]);
    let signature = headers.get("x-zevent-signature").and_then(|v| v.to_str().ok());
    // Anyone can reach this URL; only Zalo knows the OA Secret Key.
    if !signature_ok(signature, &app_id, &body, &timestamp, &settings.zalo_oa_secret_key) {
        tracing::warn!(has_signature = signature.is_some(), event = %payload["event_name"], "Zalo webhook rejected: bad or missing signature (check the OA Secret Key)");
        note_webhook("sai chữ ký, đã bỏ qua: kiểm tra OA Secret Key");
        return StatusCode::OK;
    }
    if app_id != settings.zalo_app_id {
        tracing::warn!(%app_id, "Zalo webhook for another app ignored");
        note_webhook("sự kiện của app khác (App ID không khớp)");
        return StatusCode::OK;
    }
    note_webhook("hợp lệ");
    let event = payload["event_name"].as_str().unwrap_or("").to_string();
    tracing::info!(%event, "Zalo webhook received");
    tokio::spawn(async move {
        if let Err(e) = handle_event(&state, &event, &payload).await {
            tracing::error!(error = ?e, %event, "Zalo event failed");
        }
    });
    StatusCode::OK
}

/// What a customer sent, as far as the assistant is concerned.
enum Incoming {
    Text(String),
    /// A photo, voice note, file...: the assistant cannot read it.
    Media,
    /// Stickers and GIFs: nothing to answer.
    Ignore,
}

async fn handle_event(state: &AppState, event: &str, p: &Value) -> anyhow::Result<()> {
    let message = &p["message"];
    let text = message["text"].as_str().map(str::trim).filter(|t| !t.is_empty()).map(String::from);
    match event {
        e if e.starts_with("user_send_") => {
            let incoming = match (e, text) {
                (_, Some(text)) => Incoming::Text(text),
                ("user_send_link", None) => attachment(message, &["url"]).map_or(Incoming::Media, Incoming::Text),
                ("user_send_location", None) => {
                    let c = &message["attachments"][0]["payload"]["coordinates"];
                    Incoming::Text(format!("Vị trí của tôi: {}, {}", c["latitude"], c["longitude"]))
                }
                ("user_send_sticker" | "user_send_gif", None) => Incoming::Ignore,
                _ => Incoming::Media,
            };
            let (oa_id, user_id) = (id_string(&p["recipient"]["id"]), id_string(&p["sender"]["id"]));
            on_customer_message(state, &oa_id, &user_id, &id_string(&message["msg_id"]), incoming).await
        }
        e if e.starts_with("oa_send_") => {
            // `admin_id` is only there when a person typed it in the OA chat tool;
            // messages sent through the API (this server's replies) have none.
            if id_string(&p["sender"]["admin_id"]).is_empty() {
                return Ok(());
            }
            let (oa_id, user_id) = (id_string(&p["sender"]["id"]), id_string(&p["recipient"]["id"]));
            on_staff_message(state, &oa_id, &user_id, &id_string(&message["msg_id"]), text.unwrap_or_default()).await
        }
        "follow" | "unfollow" => {
            let (oa_id, user_id) = (id_string(&p["oa_id"]), id_string(&p["follower"]["id"]));
            on_follow(state, &oa_id, &user_id, &id_string(&p["user_id_by_app"]), event == "follow").await
        }
        "user_submit_info" => {
            let (oa_id, user_id) = (id_string(&p["recipient"]["id"]), id_string(&p["sender"]["id"]));
            on_shared_info(state, &oa_id, &user_id, &p["info"]).await
        }
        e if e.starts_with("anonymous_send_") => {
            tracing::info!(%event, "Zalo message from an anonymous user (not following the OA) left for staff");
            Ok(())
        }
        _ => Ok(()),
    }
}

fn attachment(message: &Value, keys: &[&str]) -> Option<String> {
    let payload = &message["attachments"][0]["payload"];
    keys.iter().find_map(|k| payload[*k].as_str().filter(|s| !s.is_empty()).map(String::from))
}

#[derive(sqlx::FromRow)]
struct Oa {
    id: Uuid,
    tenant_id: Uuid,
    notebook_id: Uuid,
}

async fn channel_for(state: &AppState, oa_id: &str) -> sqlx::Result<Option<Oa>> {
    sqlx::query_as(
        "SELECT c.id, c.tenant_id, c.notebook_id FROM channels c JOIN tenants t ON t.id = c.tenant_id
         WHERE c.kind = 'zalo' AND c.external_id = $1 AND t.status = 'active'",
    )
    .bind(oa_id)
    .fetch_optional(&state.db)
    .await
}

/// Webhooks arrive at least once; true the first time a message id is seen.
async fn first_time(state: &AppState, msg_id: &str) -> sqlx::Result<bool> {
    Ok(sqlx::query("INSERT INTO channel_events (id) VALUES ($1) ON CONFLICT DO NOTHING")
        .bind(format!("zalo:{msg_id}"))
        .execute(&state.db)
        .await?
        .rows_affected()
        == 1)
}

async fn on_customer_message(state: &AppState, oa_id: &str, user_id: &str, msg_id: &str, incoming: Incoming) -> anyhow::Result<()> {
    if oa_id.is_empty() || user_id.is_empty() || msg_id.is_empty() || !first_time(state, msg_id).await? {
        return Ok(());
    }
    let Some(oa) = channel_for(state, oa_id).await? else {
        tracing::warn!(%oa_id, "Zalo message for an OA that is not connected");
        return Ok(());
    };
    sqlx::query(
        "INSERT INTO zalo_users (oa_id, user_id, tenant_id, last_message_at) VALUES ($1, $2, $3, now())
         ON CONFLICT (oa_id, user_id) DO UPDATE SET tenant_id = EXCLUDED.tenant_id, last_message_at = now(), updated_at = now()",
    )
    .bind(oa_id)
    .bind(user_id)
    .bind(oa.tenant_id)
    .execute(&state.db)
    .await?;
    let text = match incoming {
        Incoming::Text(text) => Some(text.chars().take(MAX_INBOUND_CHARS).collect::<String>()),
        Incoming::Media => None,
        Incoming::Ignore => return Ok(()),
    };
    let external_id = format!("zalo:{oa_id}:{user_id}");

    // After a handoff a staff member owns the conversation: keep the customer's
    // messages for the record, but don't talk over the staff.
    let note = text.clone().unwrap_or_else(|| "(khách gửi hình hoặc tệp)".into());
    if rag::store_if_paused(state, oa.notebook_id, &external_id, &note).await? {
        return Ok(());
    }
    // The OA's package forbids sending: keep the message for staff (who can
    // answer in Zalo OA) without paying for a reply that cannot be delivered.
    // Tried again after a few minutes, in case the shop has upgraded.
    if blocked_by_package(state, oa.id).await? {
        if let Some(text) = &text {
            rag::store_customer_message(state, oa.tenant_id, oa.notebook_id, &external_id, None, text).await?;
        }
        return Ok(());
    }
    let Some(text) = text else {
        return send_text(state, oa.id, user_id, TEXT_ONLY_REPLY, Duration::ZERO).await;
    };

    let known: Option<(Option<String>,)> =
        sqlx::query_as("SELECT customer_name FROM conversations WHERE notebook_id = $1 AND external_id = $2")
            .bind(oa.notebook_id)
            .bind(&external_id)
            .fetch_optional(&state.db)
            .await?;
    let customer_name = match known {
        Some((Some(_),)) => {
            refresh_profile_if_old(state, &oa, oa_id, user_id).await;
            None
        }
        _ => refresh_profile(state, &oa, oa_id, user_id).await,
    };

    // Keep the message at once, then let the customer finish: several short
    // messages get one reply.
    let conversation_id = rag::store_customer_message(state, oa.tenant_id, oa.notebook_id, &external_id, customer_name.as_deref(), &text).await?;
    if !channels::last_in_burst(state, conversation_id).await {
        return Ok(());
    }
    // Zalo shows no typing indicator to apps; a short read before answering
    // still keeps replies from arriving inhumanly fast.
    tokio::time::sleep(READING_PAUSE).await;
    let thinking = Instant::now();
    match rag::answer_waiting(state, oa.tenant_id, oa.notebook_id, conversation_id, false).await {
        Ok(Some(answer)) => {
            let sent = send_text(state, oa.id, user_id, &answer, thinking.elapsed()).await;
            if sent.is_err() {
                mark_undelivered(state, oa.notebook_id, &external_id).await;
            }
            sent
        }
        Ok(None) => Ok(()),
        // Over the per-customer limit or the shop's monthly quota: stay quiet.
        Err(e @ (AppError::TooManyRequests | AppError::Forbidden(_))) => {
            tracing::warn!(error = ?e, %conversation_id, "zalo message left unanswered");
            Ok(())
        }
        Err(e) => {
            tracing::error!(error = ?e, "could not answer zalo message");
            send_text(state, oa.id, user_id, ERROR_REPLY, Duration::ZERO).await
        }
    }
}

/// A staff member answered from the OA chat tool: record it and stop the
/// assistant for this customer until staff hand the conversation back.
async fn on_staff_message(state: &AppState, oa_id: &str, user_id: &str, msg_id: &str, text: String) -> anyhow::Result<()> {
    if user_id.is_empty() || msg_id.is_empty() || !first_time(state, msg_id).await? {
        return Ok(());
    }
    let Some(oa) = channel_for(state, oa_id).await? else {
        return Ok(());
    };
    let (conversation_id,): (Uuid,) = sqlx::query_as(
        "INSERT INTO conversations (id, tenant_id, notebook_id, external_id, handoff_at)
         VALUES ($1, $2, $3, $4, now())
         ON CONFLICT (notebook_id, external_id) DO UPDATE SET handoff_at = COALESCE(conversations.handoff_at, now())
         RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(oa.tenant_id)
    .bind(oa.notebook_id)
    .bind(format!("zalo:{oa_id}:{user_id}"))
    .fetch_one(&state.db)
    .await?;
    let text = if text.is_empty() { "(tệp đính kèm)".to_string() } else { text };
    sqlx::query("INSERT INTO messages (conversation_id, role, content, sender) VALUES ($1, 'assistant', $2, 'staff')")
        .bind(conversation_id)
        .bind(text)
        .execute(&state.db)
        .await?;
    Ok(())
}

async fn on_follow(state: &AppState, oa_id: &str, user_id: &str, by_app: &str, follow: bool) -> anyhow::Result<()> {
    let Some(oa) = channel_for(state, oa_id).await? else {
        return Ok(());
    };
    if user_id.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO zalo_users (oa_id, user_id, tenant_id, user_id_by_app, is_follower, followed_at, unfollowed_at)
         VALUES ($1, $2, $3, NULLIF($4, ''), $5, CASE WHEN $5 THEN now() END, CASE WHEN NOT $5 THEN now() END)
         ON CONFLICT (oa_id, user_id) DO UPDATE SET
             tenant_id = EXCLUDED.tenant_id,
             user_id_by_app = COALESCE(EXCLUDED.user_id_by_app, zalo_users.user_id_by_app),
             is_follower = $5,
             followed_at = COALESCE(EXCLUDED.followed_at, zalo_users.followed_at),
             unfollowed_at = COALESCE(EXCLUDED.unfollowed_at, zalo_users.unfollowed_at),
             updated_at = now()",
    )
    .bind(oa_id)
    .bind(user_id)
    .bind(oa.tenant_id)
    .bind(by_app)
    .bind(follow)
    .execute(&state.db)
    .await?;
    if follow {
        refresh_profile(state, &oa, oa_id, user_id).await;
    }
    Ok(())
}

/// Drops empty values and flattens `full_address`, so what is kept is only what the person filled in.
fn clean_info(info: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    for (key, value) in info.as_object().into_iter().flatten() {
        match value {
            Value::Object(_) => out.extend(clean_info(value)),
            Value::String(s) if !s.trim().is_empty() => {
                out.insert(key.clone(), Value::String(s.trim().to_string()));
            }
            Value::Number(_) | Value::Bool(_) => {
                out.insert(key.clone(), value.clone());
            }
            _ => {}
        }
    }
    out
}

/// The person filled in the OA's "share your information" form: keep it, and
/// with a phone number it becomes a contact for staff to call.
async fn on_shared_info(state: &AppState, oa_id: &str, user_id: &str, info: &Value) -> anyhow::Result<()> {
    let Some(oa) = channel_for(state, oa_id).await? else {
        return Ok(());
    };
    let info = clean_info(info);
    if user_id.is_empty() || info.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO zalo_users (oa_id, user_id, tenant_id, shared_info) VALUES ($1, $2, $3, $4)
         ON CONFLICT (oa_id, user_id) DO UPDATE SET tenant_id = EXCLUDED.tenant_id,
             shared_info = zalo_users.shared_info || EXCLUDED.shared_info, updated_at = now()",
    )
    .bind(oa_id)
    .bind(user_id)
    .bind(oa.tenant_id)
    .bind(Value::Object(info.clone()))
    .execute(&state.db)
    .await?;

    let field = |k: &str| info.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let name = Some(field("name")).filter(|n| !n.is_empty());
    let (conversation_id,): (Uuid,) = sqlx::query_as(
        "INSERT INTO conversations (id, tenant_id, notebook_id, external_id, customer_name) VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (notebook_id, external_id) DO UPDATE
             SET customer_name = COALESCE(conversations.customer_name, EXCLUDED.customer_name)
         RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(oa.tenant_id)
    .bind(oa.notebook_id)
    .bind(format!("zalo:{oa_id}:{user_id}"))
    .bind(&name)
    .fetch_one(&state.db)
    .await?;
    let Some(phone) = crate::orders::normalize_phone(&field("phone")) else {
        return Ok(());
    };
    let address: Vec<String> = ["address", "user_address", "ward", "user_ward", "district", "user_district", "city", "user_city"]
        .iter()
        .map(|k| field(k))
        .filter(|v| !v.is_empty())
        .collect();
    let note = (!address.is_empty()).then(|| format!("Địa chỉ: {}", address.join(", ")));
    let name = name.unwrap_or_else(|| "Khách Zalo".into());
    let updated = sqlx::query("UPDATE leads SET name = $3, note = COALESCE($4, note) WHERE conversation_id = $1 AND phone = $2")
        .bind(conversation_id)
        .bind(&phone)
        .bind(&name)
        .bind(&note)
        .execute(&state.db)
        .await?;
    if updated.rows_affected() == 0 {
        sqlx::query(
            "INSERT INTO leads (id, tenant_id, notebook_id, conversation_id, name, phone, interest, note)
             VALUES ($1, $2, $3, $4, $5, $6, 'Chia sẻ thông tin qua Zalo OA', $7)",
        )
        .bind(Uuid::new_v4())
        .bind(oa.tenant_id)
        .bind(oa.notebook_id)
        .bind(conversation_id)
        .bind(&name)
        .bind(&phone)
        .bind(&note)
        .execute(&state.db)
        .await?;
    }
    Ok(())
}

// ---- people ----

async fn refresh_profile_if_old(state: &AppState, oa: &Oa, oa_id: &str, user_id: &str) {
    let fresh: Option<(bool,)> = sqlx::query_as(
        "SELECT profile_at > now() - make_interval(days => $3) FROM zalo_users WHERE oa_id = $1 AND user_id = $2 AND profile_at IS NOT NULL",
    )
    .bind(oa_id)
    .bind(user_id)
    .bind(PROFILE_MAX_AGE_DAYS as i32)
    .fetch_optional(&state.db)
    .await
    .unwrap_or(None);
    if !matches!(fresh, Some((true,))) {
        refresh_profile(state, oa, oa_id, user_id).await;
    }
}

/// Asks Zalo who the person is (name, avatar, follower or not, and what they
/// chose to share), keeps it in `zalo_users`, and returns the display name.
async fn refresh_profile(state: &AppState, oa: &Oa, oa_id: &str, user_id: &str) -> Option<String> {
    let data = json!({ "user_id": user_id }).to_string();
    let url = format!("{API_URL}/v3.0/oa/user/detail");
    let result = call(state, oa.id, |token| state.http.get(&url).header("access_token", token).query(&[("data", data.as_str())])).await;
    let body = match result {
        Ok(body) if error_code(&body) == 0 => body,
        Ok(body) => {
            tracing::info!(error = %describe(&body), %oa_id, "Zalo user detail refused (check the app's user-info permission)");
            return None;
        }
        Err(e) => {
            tracing::warn!(error = %e, %oa_id, "Zalo user detail failed");
            return None;
        }
    };
    let d = &body["data"];
    let name = d["display_name"].as_str().map(str::trim).filter(|n| !n.is_empty()).map(String::from);
    let avatar = d["avatar"].as_str().or_else(|| d["avatars"]["240"].as_str()).map(String::from);
    let shared = Value::Object(clean_info(&d["shared_info"]));
    let saved = sqlx::query(
        "INSERT INTO zalo_users (oa_id, user_id, tenant_id, user_id_by_app, display_name, avatar, is_follower, shared_info, profile_at)
         VALUES ($1, $2, $3, NULLIF($4, ''), $5, $6, $7, $8, now())
         ON CONFLICT (oa_id, user_id) DO UPDATE SET
             tenant_id = EXCLUDED.tenant_id,
             user_id_by_app = COALESCE(EXCLUDED.user_id_by_app, zalo_users.user_id_by_app),
             display_name = COALESCE(EXCLUDED.display_name, zalo_users.display_name),
             avatar = COALESCE(EXCLUDED.avatar, zalo_users.avatar),
             is_follower = COALESCE(EXCLUDED.is_follower, zalo_users.is_follower),
             shared_info = zalo_users.shared_info || EXCLUDED.shared_info,
             profile_at = now(), updated_at = now()",
    )
    .bind(oa_id)
    .bind(user_id)
    .bind(oa.tenant_id)
    .bind(id_string(&d["user_id_by_app"]))
    .bind(&name)
    .bind(&avatar)
    .bind(d["user_is_follower"].as_bool())
    .bind(shared)
    .execute(&state.db)
    .await;
    if let Err(e) = saved {
        tracing::error!(error = ?e, "could not save Zalo profile");
    }
    // The conversation list shows the name the person uses on Zalo.
    if let Some(name) = &name {
        let _ = sqlx::query("UPDATE conversations SET customer_name = $3 WHERE notebook_id = $1 AND external_id = $2 AND customer_name IS NULL")
            .bind(oa.notebook_id)
            .bind(format!("zalo:{oa_id}:{user_id}"))
            .bind(name)
            .execute(&state.db)
            .await;
    }
    name
}

// ---- sending ----

/// Sends a message the assistant or staff started (follow-up, staff reply,
/// resumed answer) to `rest` = `{oa_id}:{user_id}` from `zalo:{oa_id}:{user_id}`.
pub async fn deliver(state: &AppState, notebook_id: Uuid, rest: &str, text: &str) -> anyhow::Result<()> {
    let Some((oa_id, user_id)) = rest.split_once(':') else {
        return Ok(());
    };
    let channel: Option<(Uuid,)> = sqlx::query_as("SELECT id FROM channels WHERE kind = 'zalo' AND external_id = $1 AND notebook_id = $2")
        .bind(oa_id)
        .bind(notebook_id)
        .fetch_optional(&state.db)
        .await?;
    let Some((id,)) = channel else {
        return Ok(());
    };
    let sent = send_text(state, id, user_id, text, Duration::ZERO).await;
    if sent.is_err() {
        mark_undelivered(state, notebook_id, &format!("zalo:{rest}")).await;
    }
    sent
}

/// The latest reply of this conversation never reached the customer.
async fn mark_undelivered(state: &AppState, notebook_id: Uuid, external_id: &str) {
    let done = sqlx::query(
        "UPDATE messages SET undelivered = true WHERE id = (
             SELECT max(m.id) FROM messages m JOIN conversations c ON c.id = m.conversation_id
             WHERE c.notebook_id = $1 AND c.external_id = $2 AND m.role = 'assistant')",
    )
    .bind(notebook_id)
    .bind(external_id)
    .execute(&state.db)
    .await;
    if let Err(e) = done {
        tracing::error!(error = ?e, "could not mark the reply as undelivered");
    }
}

/// True for a few minutes after Zalo said the OA's package does not allow sending.
async fn blocked_by_package(state: &AppState, channel_id: Uuid) -> sqlx::Result<bool> {
    let (blocked,): (bool,) = sqlx::query_as(
        "SELECT COALESCE(send_error LIKE '%(-224)' AND send_error_at > now() - interval '10 minutes', false)
         FROM channels WHERE id = $1",
    )
    .bind(channel_id)
    .fetch_one(&state.db)
    .await?;
    Ok(blocked)
}

/// Sends `text` as chat bubbles, each after a typing-length pause. `typed`
/// is how long the customer has already been waiting for the first one.
async fn send_text(state: &AppState, channel_id: Uuid, user_id: &str, text: &str, typed: Duration) -> anyhow::Result<()> {
    for (index, part) in channels::bubbles(text).into_iter().enumerate() {
        let pause = if index == 0 { channels::typing_pause(&part).saturating_sub(typed) } else { channels::typing_pause(&part) };
        tokio::time::sleep(pause).await;
        send_one(state, channel_id, user_id, &part).await?;
    }
    Ok(())
}

/// One consultation message ("tin tư vấn"). Zalo allows these only within 7
/// days of the person's last interaction, and they are free only within 48 hours.
async fn send_one(state: &AppState, channel_id: Uuid, user_id: &str, text: &str) -> anyhow::Result<()> {
    let body = json!({ "recipient": { "user_id": user_id }, "message": { "text": text } });
    let url = format!("{API_URL}/v3.0/oa/message/cs");
    let data = call(state, channel_id, |token| state.http.post(&url).header("access_token", token).json(&body)).await?;
    let code = error_code(&data);
    if code != 0 {
        let why = match code {
            -213 => "người này chưa quan tâm OA",
            -230 | -232 => "người này không tương tác với OA trong 7 ngày qua",
            -227 => "tài khoản người nhận bị khoá hoặc không hoạt động",
            -32 => "vượt giới hạn gọi API",
            -209 => "app Zalo chưa được kích hoạt",
            -223 => "OA chưa cấp quyền gửi tin cho app",
            -224 => "gói OA hiện tại không cho gửi tin qua API",
            -211 | -218 => "hết hạn mức gửi tin",
            _ => "lỗi khác",
        };
        // Shown to the shop on the Zalo tab. Problems with one recipient only
        // (not following, silent for 7 days) say nothing about the OA.
        let shop_wide = match code {
            -224 => Some("Gói Zalo OA hiện tại chưa cho phần mềm gửi tin. Cần gói Tăng trưởng hoặc Toàn diện (zalo.solutions/oa/pricing)."),
            -209 => Some("App Zalo của nền tảng chưa được kích hoạt. Báo quản trị viên."),
            -223 => Some("OA chưa cấp quyền gửi tin. Bấm “Kết nối Zalo OA” để cấp lại."),
            -211 | -218 => Some("OA đã hết hạn mức gửi tin."),
            _ => None,
        };
        if let Some(reason) = shop_wide {
            sqlx::query("UPDATE channels SET send_error = $2, send_error_at = now() WHERE id = $1")
                .bind(channel_id)
                .bind(format!("{reason} ({code})"))
                .execute(&state.db)
                .await?;
        }
        anyhow::bail!("Zalo refused the message ({}): {why}", describe(&data));
    }
    sqlx::query("UPDATE channels SET send_error = NULL, send_error_at = NULL WHERE id = $1 AND send_error IS NOT NULL")
        .bind(channel_id)
        .execute(&state.db)
        .await?;
    // Remember what we sent, so the OA's own echo of it is never taken for staff.
    if let Some(mid) = data["data"]["message_id"].as_str() {
        let _ = first_time(state, mid).await;
    }
    Ok(())
}

// ---- domain verification and admin check ----

/// The domain-verification code from the settings, as Zalo shows it in
/// `<meta property="zalo-platform-site-verification" content="CODE" />`.
fn verification_code(state: &AppState) -> String {
    state.settings().zalo_site_verification
}

/// Serves `zalo_verifier{CODE}.html`, the file Zalo downloads to verify the domain.
async fn verifier_file(State(state): State<AppState>, Path(file): Path<String>) -> Response {
    let code = verification_code(&state);
    if code.is_empty() || file != format!("zalo_verifier{code}.html") {
        return StatusCode::NOT_FOUND.into_response();
    }
    let html = format!(
        "<html>\n<head>\n<meta property=\"zalo-platform-site-verification\" content=\"{code}\" />\n</head>\n<body>\n{VERIFIER_BODY}\n</body>\n</html>\n"
    );
    Html(html).into_response()
}

/// The home page with Zalo's verification meta tag, when a code is set.
pub fn with_site_verification(state: &AppState, page: &str) -> String {
    let code = verification_code(state);
    if code.is_empty() {
        return page.to_string();
    }
    let tag = format!("<meta property=\"zalo-platform-site-verification\" content=\"{code}\" />\n");
    match page.find("</head>") {
        Some(at) => format!("{}{tag}{}", &page[..at], &page[at..]),
        None => page.to_string(),
    }
}

/// For Cài đặt hệ thống: connected OAs, a live call with one of them, and the latest webhook.
pub async fn check(state: &AppState) -> Result<String, String> {
    let s = state.settings();
    if s.zalo_app_id.is_empty() || s.zalo_app_secret.is_empty() {
        return Err("Chưa nhập App ID và Secret Key của app Zalo.".into());
    }
    let mut notes = Vec::new();
    let channels: Vec<(Uuid, Option<String>, bool)> = sqlx::query_as(
        "SELECT id, name, token_error IS NOT NULL FROM channels WHERE kind = 'zalo' ORDER BY token_error IS NOT NULL, created_at",
    )
    .fetch_all(&state.db)
    .await
    .map_err(|_| "Lỗi đọc danh sách OA.".to_string())?;
    let broken = channels.iter().filter(|c| c.2).count();
    match channels.first() {
        None => notes.push("Chưa có shop nào kết nối OA.".to_string()),
        Some((id, name, false)) => {
            let name = name.clone().unwrap_or_else(|| "OA".into());
            let url = format!("{API_URL}/v2.0/oa/getoa");
            match call(state, *id, |token| state.http.get(&url).header("access_token", token)).await {
                Ok(data) if error_code(&data) == 0 => notes.push(format!("{} OA đã kết nối; “{name}” gọi API được", channels.len())),
                Ok(data) => return Err(format!("OA “{name}” gọi API bị từ chối ({}).", describe(&data))),
                Err(e) => return Err(format!("OA “{name}”: {e}")),
            }
        }
        Some(_) => {}
    }
    if broken > 0 {
        notes.push(format!("{broken} OA cần shop kết nối lại (token hết hạn hoặc bị thu hồi)"));
    }
    if s.zalo_oa_secret_key.is_empty() {
        notes.push("Chưa có OA Secret Key: webhook sẽ bị từ chối".into());
    }
    match *LAST_WEBHOOK.lock().unwrap() {
        Some((at, outcome)) => notes.push(format!("Webhook gần nhất {} phút trước: {outcome}", (Utc::now() - at).num_minutes())),
        None => notes.push("Chưa nhận webhook nào từ khi khởi động".into()),
    }
    Ok(notes.iter().map(|n| n.trim_end_matches('.')).collect::<Vec<_>>().join(". ") + ".")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_matches_rfc_7636() {
        assert_eq!(code_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        assert_eq!(base64url(b"f"), "Zg");
        assert_eq!(base64url(b"fo"), "Zm8");
        assert_eq!(base64url(b"foo"), "Zm9v");
    }

    #[test]
    fn verifier_is_letters_and_digits() {
        let v = random_text(43);
        assert_eq!(v.len(), 43);
        assert!(v.chars().all(|c| c.is_ascii_alphanumeric()));
        assert_ne!(v, random_text(43));
    }

    #[test]
    fn signature_is_checked() {
        let body = br#"{"app_id":"1","event_name":"user_send_text","timestamp":"1700000000000"}"#;
        let mut h = Sha256::new();
        h.update(b"1");
        h.update(body);
        h.update(b"1700000000000");
        h.update(b"secret");
        let mac = hex::encode(h.finalize());
        assert!(signature_ok(Some(&format!("mac={mac}")), "1", body, "1700000000000", "secret"));
        assert!(signature_ok(Some(&mac.to_uppercase()), "1", body, "1700000000000", "secret"));
        assert!(!signature_ok(Some(&format!("mac={mac}")), "1", body, "1700000000000", "other"));
        assert!(!signature_ok(None, "1", body, "1700000000000", "secret"));
    }

    #[test]
    fn shared_info_keeps_only_filled_fields() {
        let info = json!({ "name": "An", "phone": "84912345678", "user_dob": "", "full_address": { "user_city": "Hà Nội", "user_ward": " " } });
        let clean = clean_info(&info);
        assert_eq!(clean.get("name"), Some(&json!("An")));
        assert_eq!(clean.get("user_city"), Some(&json!("Hà Nội")));
        assert!(!clean.contains_key("user_dob") && !clean.contains_key("user_ward"));
    }

    #[test]
    fn error_codes_parse() {
        assert_eq!(error_code(&json!({ "error": -216 })), -216);
        assert_eq!(error_code(&json!({ "error": "-220" })), -220);
        assert_eq!(error_code(&json!({ "data": {} })), 0);
    }
}
