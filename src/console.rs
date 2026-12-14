//! Everything the web console needs beyond the core API: the signed-in
//! account, the shop's dashboard and inbox, contacts, API keys, the public
//! chat link, and shop management for platform administrators.

use std::time::Duration;

use anyhow::anyhow;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Html;
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::accounts::{hash_password, verify_password, MIN_PASSWORD_CHARS};
use crate::auth::{self, Admin, Tenant, User};
use crate::error::AppError;
use crate::{channels, rag, AppState};

const PUBLIC_MESSAGE_CHARS: usize = 1000;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/auth/me", get(me))
        .route("/auth/password", post(change_password))
        .route("/v1/overview", get(overview))
        .route("/v1/api-keys", get(list_api_keys).post(create_api_key))
        .route("/v1/api-keys/{id}", delete(revoke_api_key))
        .route("/v1/notebooks/{id}/conversations", get(list_conversations))
        .route("/v1/notebooks/{id}/leads", get(list_leads))
        .route("/v1/notebooks/{id}/public-link", post(set_public_link))
        .route("/v1/leads/{id}", patch(update_lead))
        .route("/v1/orders/{id}", patch(update_order))
        .route("/v1/conversations/{id}/handoff", post(take_over))
        .route("/v1/conversations/{id}/reply", post(staff_reply))
        .route("/c/{token}", get(|| async { Html(include_str!("../web/chat.html")) }))
        .route("/public/{token}", get(public_info))
        .route("/public/{token}/chat", post(public_chat))
        .route("/public/{token}/messages", get(public_messages))
        .route("/admin/tenants", get(admin_list_tenants))
        .route("/admin/tenants/{id}", patch(admin_update_tenant).delete(admin_delete_tenant))
        .route("/admin/users/{username}/password", post(admin_reset_password))
}

async fn require_notebook(state: &AppState, tenant: &Tenant, id: Uuid) -> Result<(), AppError> {
    let found: Option<(Uuid,)> = sqlx::query_as("SELECT id FROM notebooks WHERE id = $1 AND tenant_id = $2")
        .bind(id)
        .bind(tenant.id)
        .fetch_optional(&state.db)
        .await?;
    found.map(|_| ()).ok_or(AppError::NotFound)
}

fn check_password(password: &str) -> Result<(), AppError> {
    if password.chars().count() < MIN_PASSWORD_CHARS {
        return Err(AppError::BadRequest(format!("Mật khẩu cần ít nhất {MIN_PASSWORD_CHARS} ký tự.")));
    }
    Ok(())
}

async fn hashed(password: String) -> Result<String, AppError> {
    tokio::task::spawn_blocking(move || hash_password(&password))
        .await
        .map_err(|e| anyhow!("hash task: {e}"))?
}

// ---- account ----

async fn me(State(state): State<AppState>, user: User) -> Result<Json<Value>, AppError> {
    let (shop, limit, used): (String, i32, i32) = sqlx::query_as(
        "SELECT t.name, t.monthly_message_limit,
                COALESCE((SELECT u.replies FROM usage_monthly u
                          WHERE u.tenant_id = t.id AND u.month = date_trunc('month', now())::date), 0)
         FROM tenants t WHERE t.id = $1",
    )
    .bind(user.tenant_id)
    .fetch_one(&state.db)
    .await?;
    Ok(Json(json!({
        "username": user.username, "shop": shop, "is_admin": user.is_admin,
        "usage": { "used": used, "limit": limit },
    })))
}

#[derive(Deserialize)]
struct ChangePassword {
    current: String,
    new: String,
}

async fn change_password(
    State(state): State<AppState>,
    user: User,
    Json(body): Json<ChangePassword>,
) -> Result<StatusCode, AppError> {
    check_password(&body.new)?;
    let (hash,): (String,) = sqlx::query_as("SELECT password_hash FROM users WHERE id = $1")
        .bind(user.id)
        .fetch_one(&state.db)
        .await?;
    let current = body.current;
    let matches = tokio::task::spawn_blocking(move || verify_password(&current, &hash))
        .await
        .map_err(|e| anyhow!("verify task: {e}"))?;
    if !matches {
        return Err(AppError::BadRequest("Mật khẩu hiện tại không đúng.".into()));
    }
    sqlx::query("UPDATE users SET password_hash = $2 WHERE id = $1")
        .bind(user.id)
        .bind(hashed(body.new).await?)
        .execute(&state.db)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---- dashboard ----

async fn overview(State(state): State<AppState>, tenant: Tenant) -> Result<Json<Value>, AppError> {
    let (limit, used, assistants, waiting, new_leads, pending_orders, conversations_7d): (i32, i32, i64, i64, i64, i64, i64) =
        sqlx::query_as(
            "SELECT t.monthly_message_limit,
                    COALESCE((SELECT u.replies FROM usage_monthly u
                              WHERE u.tenant_id = t.id AND u.month = date_trunc('month', now())::date), 0),
                    (SELECT count(*) FROM notebooks n WHERE n.tenant_id = t.id),
                    (SELECT count(*) FROM conversations c WHERE c.tenant_id = t.id AND c.handoff_at IS NOT NULL),
                    (SELECT count(*) FROM leads l WHERE l.tenant_id = t.id AND l.status = 'new'),
                    (SELECT count(*) FROM orders o WHERE o.tenant_id = t.id AND o.status = 'pending'),
                    (SELECT count(DISTINCT m.conversation_id) FROM messages m
                     JOIN conversations c ON c.id = m.conversation_id
                     WHERE c.tenant_id = t.id AND m.created_at > now() - interval '7 days')
             FROM tenants t WHERE t.id = $1",
        )
        .bind(tenant.id)
        .fetch_one(&state.db)
        .await?;
    // Customer messages per day (Vietnam time) for the last 7 days.
    let days: Vec<(NaiveDate, i64)> = sqlx::query_as(
        "SELECT d::date, count(m.id)
         FROM generate_series((now() AT TIME ZONE 'Asia/Ho_Chi_Minh')::date - 6,
                              (now() AT TIME ZONE 'Asia/Ho_Chi_Minh')::date, interval '1 day') d
         LEFT JOIN (SELECT m.id, (m.created_at AT TIME ZONE 'Asia/Ho_Chi_Minh')::date AS day
                    FROM messages m JOIN conversations c ON c.id = m.conversation_id
                    WHERE c.tenant_id = $1 AND m.role = 'user'
                      AND m.created_at > now() - interval '8 days') m ON m.day = d::date
         GROUP BY d ORDER BY d",
    )
    .bind(tenant.id)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(json!({
        "usage": { "used": used, "limit": limit },
        "assistants": assistants,
        "waiting": waiting,
        "new_leads": new_leads,
        "pending_orders": pending_orders,
        "conversations_7d": conversations_7d,
        "days": days.iter().map(|(day, count)| json!({ "day": day, "messages": count })).collect::<Vec<_>>(),
    })))
}

// ---- API keys ----

#[derive(Serialize, sqlx::FromRow)]
struct ApiKey {
    id: Uuid,
    name: String,
    hint: String,
    created_at: DateTime<Utc>,
}

async fn list_api_keys(State(state): State<AppState>, tenant: Tenant) -> Result<Json<Vec<ApiKey>>, AppError> {
    let keys = sqlx::query_as::<_, ApiKey>(
        "SELECT id, name, hint, created_at FROM api_keys
         WHERE tenant_id = $1 AND revoked_at IS NULL ORDER BY created_at DESC",
    )
    .bind(tenant.id)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(keys))
}

#[derive(Deserialize)]
struct CreateApiKey {
    #[serde(default)]
    name: String,
}

async fn create_api_key(
    State(state): State<AppState>,
    tenant: Tenant,
    Json(body): Json<CreateApiKey>,
) -> Result<Json<Value>, AppError> {
    let name = match body.name.trim() {
        "" => "API key".to_string(),
        name => name.chars().take(60).collect(),
    };
    let (key, hash) = auth::new_api_key();
    let hint = format!("{}…{}", &key[..7], &key[key.len() - 4..]);
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO api_keys (id, tenant_id, key_hash, name, hint) VALUES ($1, $2, $3, $4, $5)")
        .bind(id)
        .bind(tenant.id)
        .bind(hash)
        .bind(&name)
        .bind(&hint)
        .execute(&state.db)
        .await?;
    // The key is shown once; only its hash is stored.
    Ok(Json(json!({ "id": id, "name": name, "hint": hint, "api_key": key })))
}

async fn revoke_api_key(
    State(state): State<AppState>,
    tenant: Tenant,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    let done = sqlx::query("UPDATE api_keys SET revoked_at = now() WHERE id = $1 AND tenant_id = $2 AND revoked_at IS NULL")
        .bind(id)
        .bind(tenant.id)
        .execute(&state.db)
        .await?;
    if done.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }
    Ok(StatusCode::NO_CONTENT)
}

// ---- inbox ----

#[derive(Serialize, sqlx::FromRow)]
struct Conversation {
    id: Uuid,
    external_id: Option<String>,
    customer_name: Option<String>,
    handoff_at: Option<DateTime<Utc>>,
    last_message: String,
    last_role: String,
    last_at: DateTime<Utc>,
}

/// The assistant's conversations, most recently active first.
#[derive(Deserialize)]
struct PlatformQuery {
    platform: Option<String>,
}

async fn list_conversations(
    State(state): State<AppState>,
    tenant: Tenant,
    Path(id): Path<Uuid>,
    Query(q): Query<PlatformQuery>,
) -> Result<Json<Vec<Conversation>>, AppError> {
    require_notebook(&state, &tenant, id).await?;
    let conversations = sqlx::query_as::<_, Conversation>(&format!(
        "SELECT c.id, c.external_id, c.customer_name, c.handoff_at,
                last.content AS last_message, last.role AS last_role, last.created_at AS last_at
         FROM conversations c
         JOIN LATERAL (SELECT content, role, created_at FROM messages m
                       WHERE m.conversation_id = c.id ORDER BY m.id DESC LIMIT 1) last ON true
         WHERE c.notebook_id = $1 AND ($2::text IS NULL OR {} = $2)
         ORDER BY last.created_at DESC LIMIT 100",
        crate::stats::platform_sql("c.external_id")
    ))
    .bind(id)
    .bind(q.platform.filter(|p| !p.is_empty()))
    .fetch_all(&state.db)
    .await?;
    Ok(Json(conversations))
}

/// A staff member takes the conversation: the assistant stops answering it.
async fn take_over(
    State(state): State<AppState>,
    tenant: Tenant,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    let done = sqlx::query(
        "UPDATE conversations SET handoff_at = COALESCE(handoff_at, now()) WHERE id = $1 AND tenant_id = $2",
    )
    .bind(id)
    .bind(tenant.id)
    .execute(&state.db)
    .await?;
    if done.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct StaffReply {
    text: String,
}

/// A staff member answers the customer. The assistant stays quiet on this
/// conversation until it is handed back.
async fn staff_reply(
    State(state): State<AppState>,
    tenant: Tenant,
    Path(id): Path<Uuid>,
    Json(body): Json<StaffReply>,
) -> Result<Json<Value>, AppError> {
    let text = body.text.trim().to_string();
    if text.is_empty() || text.chars().count() > 4000 {
        return Err(AppError::BadRequest("Tin nhắn phải có từ 1 đến 4000 ký tự.".into()));
    }
    let conversation: Option<(Uuid, Option<String>)> = sqlx::query_as(
        "UPDATE conversations SET handoff_at = COALESCE(handoff_at, now())
         WHERE id = $1 AND tenant_id = $2 RETURNING notebook_id, external_id",
    )
    .bind(id)
    .bind(tenant.id)
    .fetch_optional(&state.db)
    .await?;
    let (notebook_id, external_id) = conversation.ok_or(AppError::NotFound)?;
    sqlx::query("INSERT INTO messages (conversation_id, role, sender, content) VALUES ($1, 'assistant', 'staff', $2)")
        .bind(id)
        .bind(&text)
        .execute(&state.db)
        .await?;
    // Web visitors read the reply from the conversation; Messenger needs a push.
    let mut delivered = true;
    if let Some(external_id) = external_id {
        if let Err(e) = channels::deliver(&state, notebook_id, &external_id, &text).await {
            tracing::error!(error = ?e, "could not deliver staff reply");
            delivered = false;
        }
    }
    Ok(Json(json!({ "delivered": delivered })))
}

// ---- contacts and orders ----

#[derive(Serialize, sqlx::FromRow)]
struct Lead {
    id: Uuid,
    conversation_id: Option<Uuid>,
    name: String,
    phone: String,
    interest: String,
    note: Option<String>,
    status: String,
    created_at: DateTime<Utc>,
    platform: String,
}

async fn list_leads(
    State(state): State<AppState>,
    tenant: Tenant,
    Path(id): Path<Uuid>,
) -> Result<Json<Vec<Lead>>, AppError> {
    require_notebook(&state, &tenant, id).await?;
    let leads = sqlx::query_as::<_, Lead>(&format!(
        "SELECT l.id, l.conversation_id, l.name, l.phone, l.interest, l.note, l.status, l.created_at, {} AS platform
         FROM leads l LEFT JOIN conversations c ON c.id = l.conversation_id
         WHERE l.notebook_id = $1 ORDER BY l.created_at DESC LIMIT 300",
        crate::stats::platform_sql("c.external_id")
    ))
    .bind(id)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(leads))
}

#[derive(Deserialize)]
struct SetStatus {
    status: String,
}

async fn set_status(
    state: &AppState,
    tenant: &Tenant,
    table: &str,
    allowed: &[&str],
    id: Uuid,
    status: &str,
) -> Result<StatusCode, AppError> {
    if !allowed.contains(&status) {
        return Err(AppError::BadRequest(format!("'status' must be one of: {}", allowed.join(", "))));
    }
    let done = sqlx::query(&format!("UPDATE {table} SET status = $3 WHERE id = $1 AND tenant_id = $2"))
        .bind(id)
        .bind(tenant.id)
        .bind(status)
        .execute(&state.db)
        .await?;
    if done.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn update_lead(
    State(state): State<AppState>,
    tenant: Tenant,
    Path(id): Path<Uuid>,
    Json(body): Json<SetStatus>,
) -> Result<StatusCode, AppError> {
    set_status(&state, &tenant, "leads", &["new", "contacted", "done"], id, &body.status).await
}

async fn update_order(
    State(state): State<AppState>,
    tenant: Tenant,
    Path(id): Path<Uuid>,
    Json(body): Json<SetStatus>,
) -> Result<StatusCode, AppError> {
    set_status(&state, &tenant, "orders", &["pending", "confirmed", "cancelled"], id, &body.status).await
}

// ---- public chat link ----

#[derive(Deserialize)]
struct SetPublicLink {
    enabled: bool,
    /// Replace the address with a new one, so the old link stops working.
    #[serde(default)]
    regenerate: bool,
}

/// Turns the assistant's public chat page on or off. The address is created the
/// first time and then kept, unless a new one is asked for.
async fn set_public_link(
    State(state): State<AppState>,
    tenant: Tenant,
    Path(id): Path<Uuid>,
    Json(body): Json<SetPublicLink>,
) -> Result<Json<Value>, AppError> {
    let fresh = Uuid::new_v4().simple().to_string();
    let saved: Option<(Option<String>, bool)> = sqlx::query_as(
        "UPDATE notebooks SET public_enabled = $3,
                public_token = CASE WHEN $4 OR public_token IS NULL THEN $5 ELSE public_token END
         WHERE id = $1 AND tenant_id = $2 RETURNING public_token, public_enabled",
    )
    .bind(id)
    .bind(tenant.id)
    .bind(body.enabled)
    .bind(body.regenerate)
    .bind(fresh)
    .fetch_optional(&state.db)
    .await?;
    let (token, enabled) = saved.ok_or(AppError::NotFound)?;
    Ok(Json(json!({ "public_token": token, "public_enabled": enabled })))
}

/// (tenant, notebook, assistant name, shop name) behind a public link.
async fn public_notebook(state: &AppState, token: &str) -> Result<(Uuid, Uuid, String, String), AppError> {
    sqlx::query_as(
        "SELECT n.tenant_id, n.id, n.name, t.name FROM notebooks n JOIN tenants t ON t.id = n.tenant_id
         WHERE n.public_token = $1 AND n.public_enabled AND t.status = 'active'",
    )
    .bind(token)
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::NotFound)
}

async fn public_info(State(state): State<AppState>, Path(token): Path<String>) -> Result<Json<Value>, AppError> {
    let (_, _, assistant, shop) = public_notebook(&state, &token).await?;
    Ok(Json(json!({ "assistant": assistant, "shop": shop })))
}

#[derive(Deserialize)]
struct PublicChat {
    /// Random id the visitor's browser keeps, so they return to their conversation.
    visitor: Uuid,
    message: String,
}

async fn public_chat(
    State(state): State<AppState>,
    Path(token): Path<String>,
    headers: HeaderMap,
    Json(body): Json<PublicChat>,
) -> Result<Json<Value>, AppError> {
    let (tenant_id, notebook_id, _, _) = public_notebook(&state, &token).await?;
    let message = body.message.trim().to_string();
    if message.is_empty() || message.chars().count() > PUBLIC_MESSAGE_CHARS {
        return Err(AppError::BadRequest(format!("Tin nhắn phải có từ 1 đến {PUBLIC_MESSAGE_CHARS} ký tự.")));
    }
    // Anyone with the link can write, so cap what one visitor, one address and
    // the link as a whole can spend per minute.
    let address = headers
        .get("cf-connecting-ip")
        .or_else(|| headers.get("x-forwarded-for"))
        .and_then(|v| v.to_str().ok())
        .unwrap_or("direct");
    let minute = Duration::from_secs(60);
    let allowed = state.allow(&format!("visitor:{}", body.visitor), 8, minute)
        && state.allow(&format!("address:{address}"), 20, minute)
        && state.allow(&format!("link:{token}"), 60, minute);
    if !allowed {
        return Err(AppError::TooManyRequests);
    }

    let external_id = format!("web:{}", body.visitor);
    if rag::store_if_paused(&state, notebook_id, &external_id, &message).await? {
        return Ok(Json(json!({ "answer": null, "handoff": true })));
    }
    let output = rag::chat(
        &state,
        rag::ChatInput {
            tenant_id,
            notebook_id,
            message,
            conversation_id: None,
            external_id: Some(external_id),
            customer_name: None,
            web_search: false,
            citation_markers: false,
            resume: false,
            stored: false,
            extra_note: None,
        },
    )
    .await?;
    Ok(Json(json!({ "answer": output.answer, "handoff": output.handoff })))
}

#[derive(Deserialize)]
struct PublicMessages {
    visitor: Uuid,
}

async fn public_messages(
    State(state): State<AppState>,
    Path(token): Path<String>,
    Query(query): Query<PublicMessages>,
) -> Result<Json<Vec<Value>>, AppError> {
    let (_, notebook_id, _, _) = public_notebook(&state, &token).await?;
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT m.role, m.content FROM messages m JOIN conversations c ON c.id = m.conversation_id
         WHERE c.notebook_id = $1 AND c.external_id = $2 ORDER BY m.id",
    )
    .bind(notebook_id)
    .bind(format!("web:{}", query.visitor))
    .fetch_all(&state.db)
    .await?;
    Ok(Json(rows.into_iter().map(|(role, content)| json!({ "role": role, "content": content })).collect()))
}

// ---- platform administration ----

#[derive(Serialize, sqlx::FromRow)]
struct TenantRow {
    id: Uuid,
    name: String,
    status: String,
    monthly_message_limit: i32,
    used: i32,
    assistants: i64,
    conversations: i64,
    users: Vec<String>,
    created_at: DateTime<Utc>,
}

async fn admin_list_tenants(State(state): State<AppState>, _admin: Admin) -> Result<Json<Vec<TenantRow>>, AppError> {
    let tenants = sqlx::query_as::<_, TenantRow>(
        "SELECT t.id, t.name, t.status, t.monthly_message_limit, t.created_at,
                COALESCE((SELECT u.replies FROM usage_monthly u
                          WHERE u.tenant_id = t.id AND u.month = date_trunc('month', now())::date), 0) AS used,
                (SELECT count(*) FROM notebooks n WHERE n.tenant_id = t.id) AS assistants,
                (SELECT count(*) FROM conversations c WHERE c.tenant_id = t.id) AS conversations,
                COALESCE((SELECT array_agg(u.username ORDER BY u.username) FROM users u
                          WHERE u.tenant_id = t.id), '{}') AS users
         FROM tenants t ORDER BY t.created_at DESC",
    )
    .fetch_all(&state.db)
    .await?;
    Ok(Json(tenants))
}

#[derive(Deserialize)]
struct UpdateTenant {
    name: Option<String>,
    status: Option<String>,
    monthly_message_limit: Option<i32>,
}

async fn admin_update_tenant(
    State(state): State<AppState>,
    _admin: Admin,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdateTenant>,
) -> Result<StatusCode, AppError> {
    let name = body.name.as_deref().map(str::trim);
    if name == Some("") {
        return Err(AppError::BadRequest("Tên shop không được để trống.".into()));
    }
    if body.status.as_deref().is_some_and(|s| !["active", "suspended"].contains(&s)) {
        return Err(AppError::BadRequest("'status' must be 'active' or 'suspended'".into()));
    }
    if body.monthly_message_limit.is_some_and(|l| !(0..=10_000_000).contains(&l)) {
        return Err(AppError::BadRequest("Hạn mức phải từ 0 đến 10.000.000.".into()));
    }
    if body.status.as_deref() == Some("suspended") {
        let has_admin: (bool,) =
            sqlx::query_as("SELECT EXISTS (SELECT 1 FROM users WHERE tenant_id = $1 AND is_admin)")
                .bind(id)
                .fetch_one(&state.db)
                .await?;
        if has_admin.0 {
            return Err(AppError::BadRequest("Không thể khoá shop của quản trị viên.".into()));
        }
    }
    let done = sqlx::query(
        "UPDATE tenants SET name = COALESCE($2, name), status = COALESCE($3, status),
             monthly_message_limit = COALESCE($4, monthly_message_limit)
         WHERE id = $1",
    )
    .bind(id)
    .bind(name)
    .bind(body.status)
    .bind(body.monthly_message_limit)
    .execute(&state.db)
    .await?;
    if done.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn admin_delete_tenant(
    State(state): State<AppState>,
    _admin: Admin,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    let done = sqlx::query(
        "DELETE FROM tenants t WHERE t.id = $1
         AND NOT EXISTS (SELECT 1 FROM users u WHERE u.tenant_id = t.id AND u.is_admin)",
    )
    .bind(id)
    .execute(&state.db)
    .await?;
    if done.rows_affected() == 0 {
        return Err(AppError::BadRequest("Không tìm thấy shop, hoặc đó là shop của quản trị viên.".into()));
    }
    crate::video::remove_tenant_media(&state, id);
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct ResetPassword {
    password: String,
}

async fn admin_reset_password(
    State(state): State<AppState>,
    _admin: Admin,
    Path(username): Path<String>,
    Json(body): Json<ResetPassword>,
) -> Result<StatusCode, AppError> {
    check_password(&body.password)?;
    let hash = hashed(body.password).await?;
    let user: Option<(Uuid,)> = sqlx::query_as("UPDATE users SET password_hash = $2 WHERE username = $1 RETURNING id")
        .bind(username.trim().to_lowercase())
        .bind(hash)
        .fetch_optional(&state.db)
        .await?;
    let (user_id,) = user.ok_or(AppError::NotFound)?;
    // Signing the account out everywhere is the point of a reset.
    sqlx::query("DELETE FROM sessions WHERE user_id = $1")
        .bind(user_id)
        .execute(&state.db)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
