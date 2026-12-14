//! "Connect with Facebook": the shop owner signs in to Facebook, picks a Page
//! they manage, and the platform's Facebook App is subscribed to that Page's
//! messages. Needs FB_APP_ID and FB_APP_SECRET; without them the console
//! falls back to pasting a Page ID and token.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::Redirect;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::auth::Tenant;
use crate::error::AppError;
use crate::AppState;

const PENDING_TTL: Duration = Duration::from_secs(15 * 60);
const SCOPES: &str = "pages_show_list,pages_messaging,pages_manage_metadata,pages_read_engagement,pages_manage_engagement,pages_read_user_content,read_insights";

/// One sign-in in progress, keyed by the `state` value sent through Facebook.
pub struct Pending {
    tenant_id: Uuid,
    notebook_id: Uuid,
    redirect_uri: String,
    started: Instant,
    /// Pages the person manages (id, name, page access token), once Facebook has answered.
    pages: Vec<(String, String, String)>,
}

pub type PendingLogins = Arc<Mutex<HashMap<String, Pending>>>;

/// Page webhook fields: comments on posts (feed), customer messages, staff replies (echoes), and the button
/// taps and m.me referrals that staff reminders sent through the Page use.
pub const PAGE_FIELDS: &str = "messages,message_echoes,messaging_postbacks,messaging_referrals,feed";

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/facebook/config", get(config))
        .route("/v1/notebooks/{id}/channels/facebook/start", post(start))
        .route("/oauth/facebook/callback", get(callback))
        .route("/v1/facebook/pending/{key}", get(pending).post(connect))
}

fn enabled(state: &AppState) -> bool {
    let s = state.settings();
    !s.fb_app_id.is_empty() && !s.fb_app_secret.is_empty()
}

async fn config(State(state): State<AppState>, _tenant: Tenant) -> Json<Value> {
    Json(json!({ "enabled": enabled(&state) }))
}

/// The address the browser reached this server at, for the OAuth redirect.
pub(crate) fn public_origin(state: &AppState, headers: &HeaderMap) -> String {
    if !state.cfg.public_url.is_empty() {
        return state.cfg.public_url.trim_end_matches('/').to_string();
    }
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).map(str::to_string);
    let host = header("x-forwarded-host").or_else(|| header("host")).unwrap_or_else(|| "localhost:8787".into());
    let local = host.starts_with("localhost") || host.starts_with("127.0.0.1");
    let scheme = header("x-forwarded-proto").unwrap_or_else(|| if local { "http".into() } else { "https".into() });
    format!("{scheme}://{host}")
}

async fn start(
    State(state): State<AppState>,
    tenant: Tenant,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<Value>, AppError> {
    if !enabled(&state) {
        return Err(AppError::BadRequest("Nền tảng chưa cấu hình ứng dụng Facebook.".into()));
    }
    let found: Option<(Uuid,)> = sqlx::query_as("SELECT id FROM notebooks WHERE id = $1 AND tenant_id = $2")
        .bind(id)
        .bind(tenant.id)
        .fetch_optional(&state.db)
        .await?;
    found.ok_or(AppError::NotFound)?;

    let redirect_uri = format!("{}/oauth/facebook/callback", public_origin(&state, &headers));
    let key = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let mut url = url::Url::parse("https://www.facebook.com/dialog/oauth").map_err(|e| anyhow::anyhow!(e))?;
    url.query_pairs_mut()
        .append_pair("client_id", &state.settings().fb_app_id)
        .append_pair("redirect_uri", &redirect_uri)
        .append_pair("state", &key)
        .append_pair("response_type", "code");
    // Apps with Facebook Login for Business take the permissions from a configuration.
    let config_id = state.settings().fb_login_config_id;
    if config_id.is_empty() {
        url.query_pairs_mut().append_pair("scope", SCOPES);
    } else {
        url.query_pairs_mut().append_pair("config_id", &config_id);
    }

    let mut logins = state.fb_logins.lock().unwrap();
    logins.retain(|_, p| p.started.elapsed() < PENDING_TTL);
    logins.insert(
        key,
        Pending { tenant_id: tenant.id, notebook_id: id, redirect_uri, started: Instant::now(), pages: Vec::new() },
    );
    Ok(Json(json!({ "url": url.as_str() })))
}

async fn graph_get(state: &AppState, path: &str, query: &[(&str, &str)]) -> Result<Value, AppError> {
    let url = format!("{}/{path}", state.cfg.fb_graph_url.trim_end_matches('/'));
    let resp = state
        .http
        .get(url)
        .query(query)
        .send()
        .await
        .map_err(|e| AppError::Upstream(format!("Facebook request failed: {e}")))?;
    let status = resp.status();
    let body: Value = resp.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        tracing::warn!(%status, %path, error = %body["error"]["message"], code = %body["error"]["code"], subcode = %body["error"]["error_subcode"], "Facebook API error");
        return Err(AppError::Upstream(format!("Facebook returned {status}")));
    }
    Ok(body)
}

#[derive(Deserialize)]
struct Callback {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
    error_reason: Option<String>,
    error_description: Option<String>,
}

/// Facebook sends the browser back here. Nothing in the query is trusted beyond
/// `state`, which must match a sign-in this server started.
async fn callback(State(state): State<AppState>, Query(query): Query<Callback>) -> Redirect {
    let failed = || Redirect::to("/?fb_error=1");
    tracing::info!(has_code = query.code.is_some(), has_state = query.state.is_some(), "Facebook callback reached");
    if query.error.is_some() {
        tracing::warn!(error = ?query.error, reason = ?query.error_reason, description = ?query.error_description, "Facebook sign-in was refused");
    }
    let (Some(code), Some(key)) = (query.code, query.state) else {
        return failed(); // the person cancelled, or the link was tampered with
    };
    let redirect_uri = {
        let logins = state.fb_logins.lock().unwrap();
        match logins.get(&key).filter(|p| p.started.elapsed() < PENDING_TTL) {
            Some(pending) => pending.redirect_uri.clone(),
            None => {
                tracing::warn!("Facebook callback: unknown or expired state (server restarted, or more than 15 minutes passed)");
                return failed();
            }
        }
    };
    let pages = async {
        let cfg = state.settings();
        let short = graph_get(
            &state,
            "oauth/access_token",
            &[("client_id", &cfg.fb_app_id), ("client_secret", &cfg.fb_app_secret), ("redirect_uri", &redirect_uri), ("code", &code)],
        )
        .await?;
        let short = short["access_token"].as_str().unwrap_or_default().to_string();
        // Page tokens issued from a long-lived user token do not expire.
        let long = graph_get(
            &state,
            "oauth/access_token",
            &[("grant_type", "fb_exchange_token"), ("client_id", &cfg.fb_app_id), ("client_secret", &cfg.fb_app_secret), ("fb_exchange_token", &short)],
        )
        .await?;
        let user_token = long["access_token"].as_str().unwrap_or(&short).to_string();
        let accounts = graph_get(
            &state,
            "me/accounts",
            &[("fields", "id,name,access_token"), ("limit", "100"), ("access_token", &user_token)],
        )
        .await?;
        let pages: Vec<(String, String, String)> = accounts["data"]
            .as_array()
            .map(|list| {
                list.iter()
                    .filter_map(|p| {
                        Some((p["id"].as_str()?.to_string(), p["name"].as_str().unwrap_or("").to_string(), p["access_token"].as_str()?.to_string()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok::<_, AppError>(pages)
    }
    .await;
    let pages = match pages {
        Ok(pages) => pages,
        Err(e) => {
            tracing::warn!(error = %e, "Facebook callback: could not get the Pages list");
            state.fb_logins.lock().unwrap().remove(&key);
            return failed();
        }
    };
    tracing::info!(count = pages.len(), "Facebook callback: Pages found");
    if let Some(pending) = state.fb_logins.lock().unwrap().get_mut(&key) {
        pending.pages = pages;
    }
    Redirect::to(&format!("/?fb={key}"))
}

/// The Pages the person can connect, without their tokens.
async fn pending(State(state): State<AppState>, tenant: Tenant, Path(key): Path<String>) -> Result<Json<Value>, AppError> {
    let logins = state.fb_logins.lock().unwrap();
    let pending = logins
        .get(&key)
        .filter(|p| p.tenant_id == tenant.id && p.started.elapsed() < PENDING_TTL)
        .ok_or(AppError::NotFound)?;
    Ok(Json(json!({
        "notebook_id": pending.notebook_id,
        "pages": pending.pages.iter().map(|(id, name, _)| json!({ "id": id, "name": name })).collect::<Vec<_>>(),
    })))
}

#[derive(Deserialize)]
struct Connect {
    page_id: String,
}

async fn connect(
    State(state): State<AppState>,
    tenant: Tenant,
    Path(key): Path<String>,
    Json(body): Json<Connect>,
) -> Result<Json<Value>, AppError> {
    let (notebook_id, page) = {
        let logins = state.fb_logins.lock().unwrap();
        let pending = logins
            .get(&key)
            .filter(|p| p.tenant_id == tenant.id && p.started.elapsed() < PENDING_TTL)
            .ok_or(AppError::NotFound)?;
        let page = pending.pages.iter().find(|(id, _, _)| *id == body.page_id).cloned().ok_or(AppError::NotFound)?;
        (pending.notebook_id, page)
    };
    let (page_id, name, token) = page;

    // Ask Facebook to deliver this Page's messages to the platform's webhook.
    let url = format!("{}/{page_id}/subscribed_apps", state.cfg.fb_graph_url.trim_end_matches('/'));
    let resp = state
        .http
        .post(url)
        .query(&[("subscribed_fields", PAGE_FIELDS), ("access_token", token.as_str())])
        .send()
        .await
        .map_err(|e| AppError::Upstream(format!("Facebook request failed: {e}")))?;
    if !resp.status().is_success() {
        let body: Value = resp.json().await.unwrap_or(Value::Null);
        tracing::warn!(error = %body["error"]["message"], "could not subscribe to Page");
        return Err(AppError::BadRequest(
            "Facebook chưa cho phép nhận tin nhắn của Trang này. Kiểm tra bạn là quản trị viên của Trang và đã cấp đủ quyền.".into(),
        ));
    }

    // A Page answers from one assistant; reconnecting moves it, but never across shops.
    let saved: Option<(Uuid,)> = sqlx::query_as(
        "INSERT INTO channels (id, tenant_id, notebook_id, kind, external_id, access_token, name)
         VALUES ($1, $2, $3, 'messenger', $4, $5, $6)
         ON CONFLICT (kind, external_id) DO UPDATE
             SET notebook_id = EXCLUDED.notebook_id, access_token = EXCLUDED.access_token, name = EXCLUDED.name
             WHERE channels.tenant_id = EXCLUDED.tenant_id
         RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(tenant.id)
    .bind(notebook_id)
    .bind(&page_id)
    .bind(&token)
    .bind(&name)
    .fetch_optional(&state.db)
    .await?;
    saved.ok_or_else(|| AppError::BadRequest("Trang này đang được kết nối với một shop khác.".into()))?;
    crate::comments::adopt(&state, tenant.id, notebook_id, &page_id).await;
    state.fb_logins.lock().unwrap().remove(&key);
    Ok(Json(json!({ "page_id": page_id, "name": name, "notebook_id": notebook_id })))
}

/// Stops Facebook delivering a Page's messages. Best effort: the Page is
/// disconnected on our side whatever Facebook answers.
pub async fn unsubscribe(state: &AppState, page_id: &str, token: &str) {
    let url = format!("{}/{page_id}/subscribed_apps", state.cfg.fb_graph_url.trim_end_matches('/'));
    match state.http.delete(url).query(&[("access_token", token)]).send().await {
        Ok(resp) if resp.status().is_success() => {}
        Ok(resp) => tracing::warn!(status = %resp.status(), %page_id, "could not unsubscribe from Page"),
        Err(e) => tracing::warn!(error = %e, %page_id, "could not unsubscribe from Page"),
    }
}
