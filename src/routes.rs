use axum::extract::{DefaultBodyLimit, Multipart, Path, State};
use axum::http::StatusCode;
use axum::response::Html;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::auth::{self, Admin, Tenant};
use crate::error::AppError;
use crate::ingest::{self, Input};
use crate::persona;
use crate::rag;
use crate::AppState;

const MAX_UPLOAD_BYTES: usize = 25 * 1024 * 1024;

/// The public policy pages, with the operator's contact address filled in.
fn legal(state: &AppState, page: &str) -> Html<String> {
    let email = state.cfg.contact_email.trim();
    let email = if email.is_empty() { "lienhe@halocomai.com" } else { email };
    Html(page.replace("{{CONTACT_EMAIL}}", email))
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/", get(|State(s): State<AppState>| async move { Html(crate::zalo::with_site_verification(&s, include_str!("../web/index.html"))) }))
        .route("/health", get(|| async { "ok" }))
        .route("/privacy", get(|State(s): State<AppState>| async move { legal(&s, include_str!("../web/legal/privacy.html")) }))
        .route("/terms", get(|State(s): State<AppState>| async move { legal(&s, include_str!("../web/legal/terms.html")) }))
        .route("/data-deletion", get(|State(s): State<AppState>| async move { legal(&s, include_str!("../web/legal/data-deletion.html")) }))
        .route("/icon.png", get(|| async { ([(axum::http::header::CONTENT_TYPE, "image/png")], include_bytes!("../web/legal/icon-1024.png").as_slice()) }))
        .route("/v1/personas", get(|| async { Json(persona::ALL) }))
        .route("/admin/tenants", post(create_tenant))
        .route(
            "/v1/instruction-template",
            get(|| async { include_str!("../templates/instructions.vi.md") }),
        )
        .route("/v1/notebooks", post(create_notebook).get(list_notebooks))
        .route("/v1/notebooks/{id}", delete(delete_notebook).patch(update_notebook))
        .route("/v1/notebooks/{id}/sources", get(list_sources))
        .route("/v1/notebooks/{id}/sources/file", post(add_file))
        .route("/v1/notebooks/{id}/sources/url", post(add_url))
        .route("/v1/notebooks/{id}/sources/text", post(add_text))
        .route("/v1/sources/{id}", delete(delete_source).get(get_source).patch(update_source))
        .route("/v1/notebooks/{id}/chat", post(chat))
        .route("/v1/notebooks/{id}/orders", get(list_orders))
        .route("/v1/notebooks/{id}/handoffs", get(list_handoffs))
        .route("/v1/conversations/{id}/messages", get(list_messages))
        .route("/v1/conversations/{id}/resume", post(resume_conversation))
        .layer(DefaultBodyLimit::max(MAX_UPLOAD_BYTES))
}

#[derive(Serialize, sqlx::FromRow)]
struct Notebook {
    id: Uuid,
    name: String,
    instructions: String,
    persona: String,
    /// Minutes of silence before the assistant follows up.
    followup_minutes: i32,
    /// Follow-ups per silence; 0 turns them off.
    followup_max: i32,
    /// Minutes staff may leave a customer unanswered before the assistant resumes; 0 = never.
    resume_minutes: i32,
    /// Introduce itself as an AI assistant in the first reply.
    disclose_ai: bool,
    /// The public chat page is `/c/{public_token}`; it answers only while `public_enabled`.
    public_token: Option<String>,
    public_enabled: bool,
    created_at: DateTime<Utc>,
}

#[derive(Serialize, sqlx::FromRow)]
struct Source {
    id: Uuid,
    notebook_id: Uuid,
    kind: String,
    title: String,
    origin: Option<String>,
    status: String,
    error: Option<String>,
    chunk_count: i32,
    created_at: DateTime<Utc>,
}

const SOURCE_COLUMNS: &str =
    "id, notebook_id, kind, title, origin, status, error, chunk_count, created_at";

fn required(value: &str, field: &str) -> Result<String, AppError> {
    let value = value.trim();
    if value.is_empty() {
        return Err(AppError::BadRequest(format!("'{field}' is required")));
    }
    Ok(value.to_string())
}

async fn owned_notebook(state: &AppState, tenant: &Tenant, id: Uuid) -> Result<Notebook, AppError> {
    sqlx::query_as::<_, Notebook>(
        "SELECT id, name, instructions, persona, followup_minutes, followup_max, resume_minutes, disclose_ai, public_token, public_enabled, created_at FROM notebooks WHERE id = $1 AND tenant_id = $2",
    )
    .bind(id)
    .bind(tenant.id)
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::NotFound)
}

// ---- tenants ----

#[derive(Deserialize)]
struct CreateTenant {
    name: String,
}

async fn create_tenant(
    State(state): State<AppState>,
    _admin: Admin,
    Json(body): Json<CreateTenant>,
) -> Result<Json<Value>, AppError> {
    let name = required(&body.name, "name")?;
    let tenant_id = Uuid::new_v4();
    let (key, hash) = auth::new_api_key();

    let mut tx = state.db.begin().await?;
    sqlx::query("INSERT INTO tenants (id, name) VALUES ($1, $2)")
        .bind(tenant_id)
        .bind(&name)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO api_keys (id, tenant_id, key_hash) VALUES ($1, $2, $3)")
        .bind(Uuid::new_v4())
        .bind(tenant_id)
        .bind(hash)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;

    // The key is shown once; only its hash is stored.
    Ok(Json(json!({ "tenant_id": tenant_id, "name": name, "api_key": key })))
}

// ---- notebooks ----

#[derive(Deserialize)]
struct CreateNotebook {
    name: String,
    #[serde(default)]
    instructions: String,
    persona: Option<String>,
}

async fn create_notebook(
    State(state): State<AppState>,
    tenant: Tenant,
    Json(body): Json<CreateNotebook>,
) -> Result<Json<Notebook>, AppError> {
    let name = required(&body.name, "name")?;
    let persona = body.persona.unwrap_or_else(|| persona::DEFAULT.to_string());
    if persona::get(&persona).is_none() {
        return Err(AppError::BadRequest("unknown 'persona'".into()));
    }
    let notebook = sqlx::query_as::<_, Notebook>(
        "INSERT INTO notebooks (id, tenant_id, name, instructions, persona) VALUES ($1, $2, $3, $4, $5)
         RETURNING id, name, instructions, persona, followup_minutes, followup_max, resume_minutes, disclose_ai, public_token, public_enabled, created_at",
    )
    .bind(Uuid::new_v4())
    .bind(tenant.id)
    .bind(name)
    .bind(body.instructions)
    .bind(persona)
    .fetch_one(&state.db)
    .await?;
    Ok(Json(notebook))
}

async fn list_notebooks(
    State(state): State<AppState>,
    tenant: Tenant,
) -> Result<Json<Vec<Notebook>>, AppError> {
    let notebooks = sqlx::query_as::<_, Notebook>(
        "SELECT id, name, instructions, persona, followup_minutes, followup_max, resume_minutes, disclose_ai, public_token, public_enabled, created_at FROM notebooks
         WHERE tenant_id = $1 ORDER BY created_at DESC",
    )
    .bind(tenant.id)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(notebooks))
}

#[derive(Deserialize)]
struct UpdateNotebook {
    name: Option<String>,
    instructions: Option<String>,
    persona: Option<String>,
    disclose_ai: Option<bool>,
    followup_minutes: Option<i32>,
    followup_max: Option<i32>,
    resume_minutes: Option<i32>,
}

async fn update_notebook(
    State(state): State<AppState>,
    tenant: Tenant,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdateNotebook>,
) -> Result<Json<Notebook>, AppError> {
    let name = body.name.as_deref().map(|n| required(n, "name")).transpose()?;
    if body.persona.as_deref().is_some_and(|p| persona::get(p).is_none()) {
        return Err(AppError::BadRequest("unknown 'persona'".into()));
    }
    if body.followup_minutes.is_some_and(|m| !(1..=720).contains(&m)) {
        return Err(AppError::BadRequest("'followup_minutes' must be between 1 and 720".into()));
    }
    if body.resume_minutes.is_some_and(|m| !(0..=1440).contains(&m)) {
        return Err(AppError::BadRequest("'resume_minutes' must be between 0 and 1440".into()));
    }
    if body.followup_max.is_some_and(|m| !(0..=5).contains(&m)) {
        return Err(AppError::BadRequest("'followup_max' must be between 0 and 5".into()));
    }
    sqlx::query_as::<_, Notebook>(
        "UPDATE notebooks SET name = COALESCE($3, name), instructions = COALESCE($4, instructions),
             followup_minutes = COALESCE($5, followup_minutes), followup_max = COALESCE($6, followup_max),
             persona = COALESCE($7, persona), disclose_ai = COALESCE($8, disclose_ai),
             resume_minutes = COALESCE($9, resume_minutes)
         WHERE id = $1 AND tenant_id = $2
         RETURNING id, name, instructions, persona, followup_minutes, followup_max, resume_minutes, disclose_ai, public_token, public_enabled, created_at",
    )
    .bind(id)
    .bind(tenant.id)
    .bind(name)
    .bind(body.instructions)
    .bind(body.followup_minutes)
    .bind(body.followup_max)
    .bind(body.persona)
    .bind(body.disclose_ai)
    .bind(body.resume_minutes)
    .fetch_optional(&state.db)
    .await?
    .map(Json)
    .ok_or(AppError::NotFound)
}

async fn delete_notebook(
    State(state): State<AppState>,
    tenant: Tenant,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    let done = sqlx::query("DELETE FROM notebooks WHERE id = $1 AND tenant_id = $2")
        .bind(id)
        .bind(tenant.id)
        .execute(&state.db)
        .await?;
    if done.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }
    Ok(StatusCode::NO_CONTENT)
}

// ---- sources ----

async fn insert_source(
    state: &AppState,
    tenant: &Tenant,
    notebook_id: Uuid,
    kind: &str,
    title: &str,
    origin: Option<&str>,
) -> Result<Source, AppError> {
    let source = sqlx::query_as::<_, Source>(&format!(
        "INSERT INTO sources (id, tenant_id, notebook_id, kind, title, origin)
         VALUES ($1, $2, $3, $4, $5, $6) RETURNING {SOURCE_COLUMNS}"
    ))
    .bind(Uuid::new_v4())
    .bind(tenant.id)
    .bind(notebook_id)
    .bind(kind)
    .bind(title)
    .bind(origin)
    .fetch_one(&state.db)
    .await?;
    Ok(source)
}

async fn list_sources(
    State(state): State<AppState>,
    tenant: Tenant,
    Path(id): Path<Uuid>,
) -> Result<Json<Vec<Source>>, AppError> {
    owned_notebook(&state, &tenant, id).await?;
    let sources = sqlx::query_as::<_, Source>(&format!(
        "SELECT {SOURCE_COLUMNS} FROM sources WHERE notebook_id = $1 ORDER BY created_at DESC"
    ))
    .bind(id)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(sources))
}

async fn add_file(
    State(state): State<AppState>,
    tenant: Tenant,
    Path(id): Path<Uuid>,
    mut multipart: Multipart,
) -> Result<(StatusCode, Json<Source>), AppError> {
    owned_notebook(&state, &tenant, id).await?;
    let bad = |e: axum::extract::multipart::MultipartError| AppError::BadRequest(e.to_string());

    while let Some(field) = multipart.next_field().await.map_err(bad)? {
        if field.name() != Some("file") {
            continue;
        }
        let name = field.file_name().unwrap_or("upload.txt").to_string();
        let bytes = field.bytes().await.map_err(bad)?.to_vec();
        if bytes.is_empty() {
            return Err(AppError::BadRequest("the uploaded file is empty".into()));
        }
        let source = insert_source(&state, &tenant, id, "file", &name, None).await?;
        ingest::spawn(state.clone(), tenant.id, id, source.id, Input::File { name, bytes });
        return Ok((StatusCode::ACCEPTED, Json(source)));
    }
    Err(AppError::BadRequest("multipart field 'file' is required".into()))
}

#[derive(Deserialize)]
struct AddUrl {
    url: String,
}

async fn add_url(
    State(state): State<AppState>,
    tenant: Tenant,
    Path(id): Path<Uuid>,
    Json(body): Json<AddUrl>,
) -> Result<(StatusCode, Json<Source>), AppError> {
    owned_notebook(&state, &tenant, id).await?;
    let url = required(&body.url, "url")?;
    let source = insert_source(&state, &tenant, id, "url", &url, Some(&url)).await?;
    ingest::spawn(state.clone(), tenant.id, id, source.id, Input::Url(url));
    Ok((StatusCode::ACCEPTED, Json(source)))
}

#[derive(Deserialize)]
struct AddText {
    title: String,
    text: String,
}

async fn add_text(
    State(state): State<AppState>,
    tenant: Tenant,
    Path(id): Path<Uuid>,
    Json(body): Json<AddText>,
) -> Result<(StatusCode, Json<Source>), AppError> {
    owned_notebook(&state, &tenant, id).await?;
    let title = required(&body.title, "title")?;
    let text = required(&body.text, "text")?;
    let source = insert_source(&state, &tenant, id, "text", &title, None).await?;
    sqlx::query("UPDATE sources SET content = $2 WHERE id = $1")
        .bind(source.id)
        .bind(&text)
        .execute(&state.db)
        .await?;
    ingest::spawn(state.clone(), tenant.id, id, source.id, Input::Text(text));
    Ok((StatusCode::ACCEPTED, Json(source)))
}

async fn delete_source(
    State(state): State<AppState>,
    tenant: Tenant,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    let done = sqlx::query("DELETE FROM sources WHERE id = $1 AND tenant_id = $2")
        .bind(id)
        .bind(tenant.id)
        .execute(&state.db)
        .await?;
    if done.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Longest text a single source may hold when edited by hand.
const MAX_SOURCE_CHARS: usize = 200_000;

/// One source with the text the assistant learned from it.
async fn get_source(
    State(state): State<AppState>,
    tenant: Tenant,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, AppError> {
    let row: Option<(Uuid, String, String, Option<String>, String, Option<String>, Option<String>, i32)> = sqlx::query_as(
        "SELECT id, kind, title, origin, status, error, content, chunk_count FROM sources WHERE id = $1 AND tenant_id = $2",
    )
    .bind(id)
    .bind(tenant.id)
    .fetch_optional(&state.db)
    .await?;
    let (id, kind, title, origin, status, error, content, chunk_count) = row.ok_or(AppError::NotFound)?;
    // Sources added before the text was kept: rebuild it from the stored passages.
    let content = match content {
        Some(text) => text,
        None => {
            let parts: Vec<(String,)> = sqlx::query_as("SELECT content FROM chunks WHERE source_id = $1 ORDER BY ordinal")
                .bind(id)
                .fetch_all(&state.db)
                .await?;
            parts.into_iter().map(|(p,)| p).collect::<Vec<_>>().join("\n\n")
        }
    };
    Ok(Json(json!({
        "id": id, "kind": kind, "title": title, "origin": origin, "status": status,
        "error": error, "content": content, "chunk_count": chunk_count,
    })))
}

#[derive(Deserialize)]
struct UpdateSource {
    title: Option<String>,
    content: Option<String>,
}

/// Renames a source, or replaces its text. New text is learned again in the
/// background; a file or web page edited this way becomes a note.
async fn update_source(
    State(state): State<AppState>,
    tenant: Tenant,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdateSource>,
) -> Result<Json<Source>, AppError> {
    let current: Option<(Uuid, String, Option<String>)> =
        sqlx::query_as("SELECT notebook_id, status, content FROM sources WHERE id = $1 AND tenant_id = $2")
            .bind(id)
            .bind(tenant.id)
            .fetch_optional(&state.db)
            .await?;
    let (notebook_id, status, old_content) = current.ok_or(AppError::NotFound)?;
    let title = body.title.as_deref().map(|t| required(t, "title")).transpose()?;
    let content = body.content.as_deref().map(|c| required(c, "content")).transpose()?;
    if content.as_ref().is_some_and(|c| c.chars().count() > MAX_SOURCE_CHARS) {
        return Err(AppError::BadRequest(format!("Nội dung quá dài (tối đa {MAX_SOURCE_CHARS} ký tự). Hãy tách thành nhiều ghi chú.")));
    }
    let changed = content.filter(|c| old_content.as_deref() != Some(c.as_str()));
    if changed.is_some() && status == "processing" {
        return Err(AppError::BadRequest("Nguồn này đang được xử lý, thử lại sau ít giây.".into()));
    }
    if let Some(title) = &title {
        sqlx::query("UPDATE sources SET title = $2 WHERE id = $1").bind(id).bind(title).execute(&state.db).await?;
    }
    if let Some(text) = &changed {
        sqlx::query("UPDATE sources SET kind = 'text', content = $2, status = 'processing', error = NULL WHERE id = $1")
            .bind(id)
            .bind(text)
            .execute(&state.db)
            .await?;
        ingest::spawn(state.clone(), tenant.id, notebook_id, id, Input::Text(text.clone()));
    }
    let source = sqlx::query_as::<_, Source>(&format!("SELECT {SOURCE_COLUMNS} FROM sources WHERE id = $1"))
        .bind(id)
        .fetch_one(&state.db)
        .await?;
    Ok(Json(source))
}

// ---- chat ----

#[derive(Deserialize)]
struct ChatRequest {
    message: String,
    conversation_id: Option<Uuid>,
    /// Customer id on an outside channel (Messenger PSID, Zalo user id).
    external_id: Option<String>,
    /// The customer's display name, so the assistant can address them by it.
    customer_name: Option<String>,
    #[serde(default)]
    web_search: bool,
    /// Set false to get the answer without " [n]" markers (Messenger, Zalo).
    citation_markers: Option<bool>,
}

async fn chat(
    State(state): State<AppState>,
    tenant: Tenant,
    Path(id): Path<Uuid>,
    Json(body): Json<ChatRequest>,
) -> Result<Json<rag::ChatOutput>, AppError> {
    let notebook = owned_notebook(&state, &tenant, id).await?;
    let message = required(&body.message, "message")?;
    if message.chars().count() > 4000 {
        return Err(AppError::BadRequest("'message' is longer than 4000 characters".into()));
    }
    let output = rag::chat(
        &state,
        rag::ChatInput {
            tenant_id: tenant.id,
            notebook_id: notebook.id,
            message,
            conversation_id: body.conversation_id,
            external_id: body.external_id.filter(|v| !v.trim().is_empty()),
            customer_name: body.customer_name,
            web_search: body.web_search,
            citation_markers: body.citation_markers.unwrap_or(true),
            resume: false,
            stored: false,
            extra_note: None,
        },
    )
    .await?;
    Ok(Json(output))
}

// ---- orders and handoffs (for the shop's staff) ----

#[derive(Serialize, sqlx::FromRow)]
struct Order {
    id: Uuid,
    code: String,
    conversation_id: Option<Uuid>,
    items: sqlx::types::Json<Value>,
    subtotal: i64,
    shipping_fee: Option<i64>,
    total: i64,
    recipient_name: String,
    phone: String,
    address: String,
    payment_method: Option<String>,
    note: Option<String>,
    status: String,
    created_at: DateTime<Utc>,
    platform: String,
}

async fn list_orders(
    State(state): State<AppState>,
    tenant: Tenant,
    Path(id): Path<Uuid>,
) -> Result<Json<Vec<Order>>, AppError> {
    owned_notebook(&state, &tenant, id).await?;
    let orders = sqlx::query_as::<_, Order>(&format!(
        "SELECT o.id, o.code, o.conversation_id, o.items, o.subtotal, o.shipping_fee, o.total, o.recipient_name,
                o.phone, o.address, o.payment_method, o.note, o.status, o.created_at, {} AS platform
         FROM orders o LEFT JOIN conversations c ON c.id = o.conversation_id
         WHERE o.notebook_id = $1 ORDER BY o.created_at DESC LIMIT 200",
        crate::stats::platform_sql("c.external_id")
    ))
    .bind(id)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(orders))
}

#[derive(Serialize, sqlx::FromRow)]
struct Handoff {
    conversation_id: Uuid,
    external_id: Option<String>,
    handoff_at: DateTime<Utc>,
    last_message: Option<String>,
}

/// Conversations waiting for a staff member, oldest first.
async fn list_handoffs(
    State(state): State<AppState>,
    tenant: Tenant,
    Path(id): Path<Uuid>,
) -> Result<Json<Vec<Handoff>>, AppError> {
    owned_notebook(&state, &tenant, id).await?;
    let handoffs = sqlx::query_as::<_, Handoff>(
        "SELECT c.id AS conversation_id, c.external_id, c.handoff_at,
                (SELECT m.content FROM messages m
                 WHERE m.conversation_id = c.id AND m.role = 'user'
                 ORDER BY m.id DESC LIMIT 1) AS last_message
         FROM conversations c
         WHERE c.notebook_id = $1 AND c.handoff_at IS NOT NULL
         ORDER BY c.handoff_at",
    )
    .bind(id)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(handoffs))
}

#[derive(Serialize, sqlx::FromRow)]
struct Message {
    role: String,
    /// For assistant-side messages: "ai" or "staff".
    sender: String,
    content: String,
    /// Written and kept, but the channel refused to deliver it.
    undelivered: bool,
    created_at: DateTime<Utc>,
}

async fn list_messages(
    State(state): State<AppState>,
    tenant: Tenant,
    Path(id): Path<Uuid>,
) -> Result<Json<Vec<Message>>, AppError> {
    let messages = sqlx::query_as::<_, Message>(
        "SELECT m.role, m.sender, m.content, m.undelivered, m.created_at
         FROM messages m JOIN conversations c ON c.id = m.conversation_id
         WHERE c.id = $1 AND c.tenant_id = $2 ORDER BY m.id",
    )
    .bind(id)
    .bind(tenant.id)
    .fetch_all(&state.db)
    .await?;
    if messages.is_empty() {
        return Err(AppError::NotFound);
    }
    Ok(Json(messages))
}

/// Staff are done: the assistant answers this conversation again.
async fn resume_conversation(
    State(state): State<AppState>,
    tenant: Tenant,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    let done = sqlx::query("UPDATE conversations SET handoff_at = NULL WHERE id = $1 AND tenant_id = $2")
        .bind(id)
        .bind(tenant.id)
        .execute(&state.db)
        .await?;
    if done.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }
    Ok(StatusCode::NO_CONTENT)
}
