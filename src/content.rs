//! Content calendar: the short videos a shop plans to make, each with an
//! AI-written script and the times to shoot and post it, plus the planner chat
//! that creates and schedules them from the owner's plain-language requests.
//! Reminders for those times are sent by `notify`.

use std::time::Instant;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDateTime, TimeZone, Utc, Weekday};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::ai::{self, Ask, Tier};
use crate::auth::User;
use crate::error::AppError;
use crate::library::{self, Pack};
use crate::{brand, guard, llm, notify, plan, AppState};

pub const PLATFORMS: [&str; 5] = ["facebook", "tiktok", "youtube", "instagram", "zalo"];
const STATUSES: [&str; 6] = ["idea", "planned", "shot", "edited", "posted", "skipped"];
const MAX_TITLE_CHARS: usize = 200;
const MAX_TEXT_CHARS: usize = 8000;
const MAX_SCRIPT_BYTES: usize = 60_000;
const MAX_TURNS: i64 = 30;
const MAX_MESSAGE_CHARS: usize = 4000;
/// Shop knowledge shown to the planner; longer knowledge bases are listed by title.
const KNOWLEDGE_BUDGET_CHARS: usize = 30_000;
const HISTORY_LIMIT: i64 = 300;
pub const GOALS: [&str; 3] = ["brand", "engage", "enroll"];

/// Vietnam is UTC+7 all year; every time the owner sees or types is Vietnam time.
pub fn vn() -> FixedOffset {
    FixedOffset::east_opt(7 * 3600).expect("valid offset")
}

pub fn weekday_vi(day: Weekday) -> &'static str {
    match day {
        Weekday::Mon => "Thứ Hai",
        Weekday::Tue => "Thứ Ba",
        Weekday::Wed => "Thứ Tư",
        Weekday::Thu => "Thứ Năm",
        Weekday::Fri => "Thứ Sáu",
        Weekday::Sat => "Thứ Bảy",
        Weekday::Sun => "Chủ Nhật",
    }
}

/// "Thứ Bảy 05/12 lúc 19:30", in Vietnam time.
pub fn when_vi(at: DateTime<Utc>) -> String {
    let local = at.with_timezone(&vn());
    format!("{} {} lúc {}", weekday_vi(local.weekday()), local.format("%d/%m"), local.format("%H:%M"))
}

/// Price per million tokens (input, output) in USD, for usage reports.
pub fn price_per_mtok(model: &str) -> (f64, f64) {
    match model {
        m if m.starts_with("claude-fable-5-2") || m.starts_with("claude-mythos-5-2") => (8.0, 40.0),
        m if m.starts_with("claude-fable") || m.starts_with("claude-mythos") => (10.0, 50.0),
        m if m.starts_with("claude-opus-5-5") => (4.0, 20.0),
        m if m.starts_with("claude-opus") => (5.0, 25.0),
        m if m.starts_with("claude-sonnet-4") => (3.0, 15.0),
        m if m.starts_with("claude-sonnet") => (2.0, 10.0),
        m if m.starts_with("claude-haiku-5") => (0.10, 0.50),
        m if m.starts_with("claude-haiku") => (1.0, 5.0),
        _ => (4.0, 20.0),
    }
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/content", get(list_items).post(create_item))
        .route("/v1/content/usage", get(usage))
        .route("/v1/content/planner", get(history).post(planner_turn))
        .route("/v1/content/planner/reset", post(reset))
        .route("/v1/content/{id}", get(get_item).patch(update_item).delete(delete_item))
        .route("/v1/content/{id}/rewrite", post(rewrite))
        .route("/v1/content/{id}/interview", post(interview))
        .route("/v1/content/{id}/script", post(generate_script))
        .route("/v1/content/{id}/check", post(check_script_now))
        .route("/v1/content/{id}/acknowledge", post(acknowledge))
        .route("/v1/content/{id}/approve", post(approve_script))
        .route("/v1/content/{id}/results", get(list_results).post(add_result))
        .route("/v1/content/{id}/link-post", post(link_post))
        .route("/v1/content-templates", get(list_templates))
        .route("/v1/content-templates/{id}", axum::routing::delete(delete_template))
}

#[derive(Serialize, sqlx::FromRow, Clone)]
pub struct Item {
    pub id: Uuid,
    pub notebook_id: Option<Uuid>,
    pub title: String,
    pub format: String,
    pub platforms: Vec<String>,
    pub status: String,
    pub shoot_at: Option<DateTime<Utc>>,
    pub publish_at: Option<DateTime<Utc>>,
    pub brief: String,
    pub script: Value,
    pub notes: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub profile_id: Option<Uuid>,
    pub plan_id: Option<Uuid>,
    pub campaign_id: Option<Uuid>,
    pub segment_id: Option<Uuid>,
    pub goal: Option<String>,
    pub pillar: String,
    pub difficulty: Option<i16>,
    pub template_ids: Vec<String>,
    pub series_key: Option<String>,
    pub series_order: Option<i32>,
    /// Quick interview before writing: { questions: [...], answers: { id: text } }
    pub interview: Value,
    /// draft (no script yet), review (written, waiting for approval), approved
    pub script_status: String,
    /// Guard results: { issues, acknowledged, blocking, ai_checked, checked_at }
    pub checks: Value,
    pub approved_by: Option<Uuid>,
    pub approved_at: Option<DateTime<Utc>>,
}

const ITEM_COLUMNS: &str = "id, notebook_id, title, format, platforms, status, shoot_at, publish_at, brief, script, notes, created_at, \
     updated_at, profile_id, plan_id, campaign_id, segment_id, goal, pillar, difficulty, template_ids, series_key, series_order, \
     interview, script_status, checks, approved_by, approved_at";

pub async fn owned_item(state: &AppState, tenant_id: Uuid, id: Uuid) -> Result<Item, AppError> {
    sqlx::query_as::<_, Item>(&format!("SELECT {ITEM_COLUMNS} FROM content_items WHERE id = $1 AND tenant_id = $2"))
        .bind(id)
        .bind(tenant_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or(AppError::NotFound)
}

async fn owned_notebook(state: &AppState, tenant_id: Uuid, id: Option<Uuid>) -> Result<Option<Uuid>, AppError> {
    let Some(id) = id else { return Ok(None) };
    let found: Option<(Uuid,)> = sqlx::query_as("SELECT id FROM notebooks WHERE id = $1 AND tenant_id = $2")
        .bind(id)
        .bind(tenant_id)
        .fetch_optional(&state.db)
        .await?;
    found.map(|(id,)| Some(id)).ok_or(AppError::NotFound)
}

// ---------- validation ----------

fn clean_title(raw: &str) -> Result<String, String> {
    let title = raw.trim();
    if title.is_empty() {
        return Err("Tên video không được để trống.".into());
    }
    Ok(title.chars().take(MAX_TITLE_CHARS).collect())
}

fn clean_text(raw: &str) -> String {
    raw.trim().chars().take(MAX_TEXT_CHARS).collect()
}

fn clean_platforms(raw: &[String]) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for p in raw {
        let p = p.trim().to_lowercase();
        if !PLATFORMS.contains(&p.as_str()) {
            return Err(format!("Nền tảng không hợp lệ: {p}. Chọn trong: {}.", PLATFORMS.join(", ")));
        }
        if !out.contains(&p) {
            out.push(p);
        }
    }
    Ok(out)
}

fn check_status(status: &str) -> Result<(), String> {
    if STATUSES.contains(&status) {
        Ok(())
    } else {
        Err(format!("Trạng thái không hợp lệ: {status}."))
    }
}

fn check_script(script: &Value) -> Result<(), String> {
    if !(script.is_object() || script.is_null()) {
        return Err("Kịch bản phải là một đối tượng JSON.".into());
    }
    if script.to_string().len() > MAX_SCRIPT_BYTES {
        return Err("Kịch bản quá dài.".into());
    }
    Ok(())
}

/// Times may be planned up to a year ahead; a day in the past is allowed so
/// an item can still be moved to "earlier today".
fn check_time(at: Option<DateTime<Utc>>) -> Result<(), String> {
    if let Some(at) = at {
        let now = Utc::now();
        if at < now - Duration::days(1) || at > now + Duration::days(366) {
            return Err("Thời gian phải nằm trong khoảng từ hôm qua đến một năm tới.".into());
        }
    }
    Ok(())
}

/// "2026-12-05 19:30" (or with a T) in Vietnam time.
pub fn parse_local(raw: &str) -> Result<DateTime<Utc>, String> {
    let text = raw.trim().replace('T', " ");
    let text = text.get(..16).unwrap_or(&text);
    let naive = NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M")
        .map_err(|_| format!("'{raw}' is not a time in the form YYYY-MM-DD HH:MM"))?;
    let at = vn()
        .from_local_datetime(&naive)
        .single()
        .ok_or_else(|| format!("'{raw}' is not a valid time"))?
        .with_timezone(&Utc);
    let now = Utc::now();
    if at < now - Duration::minutes(5) {
        return Err(format!("{raw} is in the past; it is now {}", now.with_timezone(&vn()).format("%Y-%m-%d %H:%M")));
    }
    if at > now + Duration::days(366) {
        return Err(format!("{raw} is more than a year away"));
    }
    Ok(at)
}

fn bad(message: String) -> AppError {
    AppError::BadRequest(message)
}

// ---------- items ----------

#[derive(Deserialize)]
struct Range {
    from: Option<DateTime<Utc>>,
    to: Option<DateTime<Utc>>,
}

async fn list_items(State(state): State<AppState>, user: User, Query(range): Query<Range>) -> Result<Json<Vec<Item>>, AppError> {
    let from = range.from.unwrap_or_else(|| Utc::now() - Duration::days(40));
    let to = range.to.unwrap_or_else(|| Utc::now() + Duration::days(80));
    if to <= from || to - from > Duration::days(400) {
        return Err(bad("Khoảng thời gian không hợp lệ.".into()));
    }
    // Unscheduled items (ideas) are always included, so they are never lost.
    let items = sqlx::query_as::<_, Item>(&format!(
        "SELECT {ITEM_COLUMNS} FROM content_items
         WHERE tenant_id = $1
           AND ((shoot_at >= $2 AND shoot_at < $3) OR (publish_at >= $2 AND publish_at < $3)
                OR (shoot_at IS NULL AND publish_at IS NULL))
         ORDER BY COALESCE(publish_at, shoot_at, created_at)
         LIMIT 1000"
    ))
    .bind(user.tenant_id)
    .bind(from)
    .bind(to)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(items))
}

async fn get_item(State(state): State<AppState>, user: User, Path(id): Path<Uuid>) -> Result<Json<Value>, AppError> {
    let item = owned_item(&state, user.tenant_id, id).await?;
    let reminders: Vec<(String, DateTime<Utc>, String, Value)> = sqlx::query_as(
        "SELECT kind, due_at, status, deliveries FROM reminders WHERE item_id = $1 AND user_id = $2 ORDER BY due_at DESC LIMIT 20",
    )
    .bind(id)
    .bind(user.id)
    .fetch_all(&state.db)
    .await?;
    let mut out = json!(item);
    out["reminders"] = json!(reminders
        .into_iter()
        .map(|(kind, due_at, status, deliveries)| json!({ "kind": kind, "due_at": due_at, "status": status, "deliveries": deliveries }))
        .collect::<Vec<_>>());
    let revisions: Vec<(String, String, Option<String>, DateTime<Utc>)> = sqlx::query_as(
        "SELECT r.kind, r.instruction, u.username, r.created_at FROM script_revisions r LEFT JOIN users u ON u.id = r.user_id
         WHERE r.item_id = $1 AND r.tenant_id = $2 ORDER BY r.id DESC LIMIT 15",
    )
    .bind(id)
    .bind(user.tenant_id)
    .fetch_all(&state.db)
    .await?;
    out["revisions"] = json!(revisions
        .into_iter()
        .map(|(kind, instruction, by, at)| json!({ "kind": kind, "instruction": instruction, "by": by, "created_at": at }))
        .collect::<Vec<_>>());
    out["results"] = json!(results_of(&state, user.tenant_id, id).await?);
    let posts: Vec<(String, String, String, Option<i32>, DateTime<Utc>)> = sqlx::query_as(
        "SELECT post_id, message, permalink, views, created_time FROM channel_posts WHERE tenant_id = $1 AND item_id = $2",
    )
    .bind(user.tenant_id)
    .bind(id)
    .fetch_all(&state.db)
    .await?;
    out["posts"] = json!(posts
        .into_iter()
        .map(|(post_id, message, permalink, views, at)| json!({ "post_id": post_id, "message": message.chars().take(200).collect::<String>(), "permalink": permalink, "views": views, "created_time": at }))
        .collect::<Vec<_>>());
    if let Some(cid) = item.campaign_id {
        if let Ok(c) = brand::campaign(&state, user.tenant_id, cid).await {
            out["campaign"] = json!({ "id": c.id, "code": c.code, "name": c.name });
        }
    }
    if let Some(sid) = item.segment_id {
        if let Ok(s) = brand::segment(&state, user.tenant_id, sid).await {
            out["segment"] = json!({ "id": s.id, "name": s.name });
        }
    }
    Ok(Json(out))
}

#[derive(Deserialize)]
struct NewItem {
    title: String,
    #[serde(default)]
    format: String,
    #[serde(default)]
    platforms: Vec<String>,
    status: Option<String>,
    shoot_at: Option<DateTime<Utc>>,
    publish_at: Option<DateTime<Utc>>,
    #[serde(default)]
    brief: String,
    script: Option<Value>,
    #[serde(default)]
    notes: String,
    notebook_id: Option<Uuid>,
}

pub struct Draft {
    pub notebook_id: Option<Uuid>,
    pub title: String,
    pub format: String,
    pub platforms: Vec<String>,
    pub status: String,
    pub shoot_at: Option<DateTime<Utc>>,
    pub publish_at: Option<DateTime<Utc>>,
    pub brief: String,
    pub script: Value,
    pub notes: String,
    pub profile_id: Option<Uuid>,
    pub plan_id: Option<Uuid>,
    pub campaign_id: Option<Uuid>,
    pub segment_id: Option<Uuid>,
    pub goal: Option<String>,
    pub pillar: String,
    pub difficulty: Option<i16>,
    pub template_ids: Vec<String>,
    pub series_key: Option<String>,
    pub series_order: Option<i32>,
}

impl Default for Draft {
    fn default() -> Self {
        Draft {
            notebook_id: None,
            title: String::new(),
            format: String::new(),
            platforms: Vec::new(),
            status: "idea".into(),
            shoot_at: None,
            publish_at: None,
            brief: String::new(),
            script: json!({}),
            notes: String::new(),
            profile_id: None,
            plan_id: None,
            campaign_id: None,
            segment_id: None,
            goal: None,
            pillar: String::new(),
            difficulty: None,
            template_ids: Vec::new(),
            series_key: None,
            series_order: None,
        }
    }
}

pub async fn insert_item(state: &AppState, tenant_id: Uuid, user_id: Option<Uuid>, d: Draft) -> Result<Item, AppError> {
    let profile_id = match d.profile_id {
        Some(id) => Some(id),
        None => brand::load(state, tenant_id).await?.filter(|p| p.started()).map(|p| p.id),
    };
    let item = sqlx::query_as::<_, Item>(&format!(
        "INSERT INTO content_items (id, tenant_id, notebook_id, title, format, platforms, status, shoot_at, publish_at, brief, script, notes, created_by,
                profile_id, plan_id, campaign_id, segment_id, goal, pillar, difficulty, template_ids, series_key, series_order)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $22, $23)
         RETURNING {ITEM_COLUMNS}"
    ))
    .bind(Uuid::new_v4())
    .bind(tenant_id)
    .bind(d.notebook_id)
    .bind(d.title)
    .bind(d.format)
    .bind(d.platforms)
    .bind(d.status)
    .bind(d.shoot_at)
    .bind(d.publish_at)
    .bind(d.brief)
    .bind(d.script)
    .bind(d.notes)
    .bind(user_id)
    .bind(profile_id)
    .bind(d.plan_id)
    .bind(d.campaign_id)
    .bind(d.segment_id)
    .bind(d.goal)
    .bind(d.pillar)
    .bind(d.difficulty)
    .bind(d.template_ids)
    .bind(d.series_key)
    .bind(d.series_order)
    .fetch_one(&state.db)
    .await?;
    notify::reschedule(state, item.id).await?;
    if has_scenes(&item.script) {
        // A script written with the item (by the assistant) is checked right away.
        let mut item = item;
        code_check(state, tenant_id, &mut item).await?;
        item.script_status = "review".into();
        sqlx::query("UPDATE content_items SET checks = $2, script_status = 'review' WHERE id = $1")
            .bind(item.id)
            .bind(&item.checks)
            .execute(&state.db)
            .await?;
        return Ok(item);
    }
    Ok(item)
}

/// Who changed a script and how, for the learning loop.
pub struct Edit<'a> {
    pub kind: &'a str,
    pub instruction: &'a str,
    pub user_id: Option<Uuid>,
}

pub fn has_scenes(script: &Value) -> bool {
    script["scenes"].as_array().is_some_and(|s| !s.is_empty())
}

/// Saves an item. A changed script is checked again, loses its approval and is
/// recorded as a revision (the learning loop reads those).
pub async fn save_item(state: &AppState, tenant_id: Uuid, item: &Item, edit: Option<Edit<'_>>) -> Result<Item, AppError> {
    let before: Option<(Value, Value, Option<Uuid>)> =
        sqlx::query_as("SELECT script, checks, campaign_id FROM content_items WHERE id = $1 AND tenant_id = $2")
            .bind(item.id)
            .bind(tenant_id)
            .fetch_optional(&state.db)
            .await?;
    let (old_script, old_checks, old_campaign) = before.ok_or(AppError::NotFound)?;
    let mut item = item.clone();
    let script_changed = old_script != item.script;
    if script_changed || old_campaign != item.campaign_id {
        item.checks = old_checks;
        code_check(state, tenant_id, &mut item).await?;
    }
    if script_changed {
        item.script_status = if has_scenes(&item.script) { "review".into() } else { "draft".into() };
        item.approved_by = None;
        item.approved_at = None;
    }
    let saved = sqlx::query_as::<_, Item>(&format!(
        "UPDATE content_items SET title = $2, format = $3, platforms = $4, status = $5, shoot_at = $6, publish_at = $7,
                brief = $8, script = $9, notes = $10, notebook_id = $11, campaign_id = $12, segment_id = $13, goal = $14,
                pillar = $15, difficulty = $16, template_ids = $17, series_key = $18, series_order = $19, interview = $20,
                script_status = $21, checks = $22, approved_by = $23, approved_at = $24, updated_at = now()
         WHERE id = $1 RETURNING {ITEM_COLUMNS}"
    ))
    .bind(item.id)
    .bind(&item.title)
    .bind(&item.format)
    .bind(&item.platforms)
    .bind(&item.status)
    .bind(item.shoot_at)
    .bind(item.publish_at)
    .bind(&item.brief)
    .bind(&item.script)
    .bind(&item.notes)
    .bind(item.notebook_id)
    .bind(item.campaign_id)
    .bind(item.segment_id)
    .bind(&item.goal)
    .bind(&item.pillar)
    .bind(item.difficulty)
    .bind(&item.template_ids)
    .bind(&item.series_key)
    .bind(item.series_order)
    .bind(&item.interview)
    .bind(&item.script_status)
    .bind(&item.checks)
    .bind(item.approved_by)
    .bind(item.approved_at)
    .fetch_one(&state.db)
    .await?;
    if script_changed && has_scenes(&saved.script) {
        if let Some(edit) = edit {
            let kind = if has_scenes(&old_script) { edit.kind } else { "generate" };
            sqlx::query(
                "INSERT INTO script_revisions (tenant_id, item_id, kind, instruction, before, after, user_id) VALUES ($1, $2, $3, $4, $5, $6, $7)",
            )
            .bind(tenant_id)
            .bind(saved.id)
            .bind(kind)
            .bind(ai::clip(edit.instruction, 2000))
            .bind(&old_script)
            .bind(&saved.script)
            .bind(edit.user_id)
            .execute(&state.db)
            .await?;
        }
    }
    notify::reschedule(state, saved.id).await?;
    Ok(saved)
}

async fn create_item(State(state): State<AppState>, user: User, Json(body): Json<NewItem>) -> Result<(StatusCode, Json<Item>), AppError> {
    let status = body.status.unwrap_or_else(|| {
        if body.shoot_at.is_none() && body.publish_at.is_none() { "idea".into() } else { "planned".into() }
    });
    check_status(&status).map_err(bad)?;
    check_time(body.shoot_at).map_err(bad)?;
    check_time(body.publish_at).map_err(bad)?;
    let script = body.script.unwrap_or_else(|| json!({}));
    check_script(&script).map_err(bad)?;
    let draft = Draft {
        notebook_id: owned_notebook(&state, user.tenant_id, body.notebook_id).await?,
        title: clean_title(&body.title).map_err(bad)?,
        format: body.format.trim().chars().take(80).collect(),
        platforms: clean_platforms(&body.platforms).map_err(bad)?,
        status,
        shoot_at: body.shoot_at,
        publish_at: body.publish_at,
        brief: clean_text(&body.brief),
        script,
        notes: clean_text(&body.notes),
        ..Draft::default()
    };
    let item = insert_item(&state, user.tenant_id, Some(user.id), draft).await?;
    Ok((StatusCode::CREATED, Json(item)))
}

/// Tells a field that was left out (keep) from one sent as null (clear).
pub fn present<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d).map(Some)
}

#[derive(Deserialize)]
struct ItemPatch {
    title: Option<String>,
    format: Option<String>,
    platforms: Option<Vec<String>>,
    status: Option<String>,
    #[serde(default, deserialize_with = "present")]
    shoot_at: Option<Option<DateTime<Utc>>>,
    #[serde(default, deserialize_with = "present")]
    publish_at: Option<Option<DateTime<Utc>>>,
    brief: Option<String>,
    script: Option<Value>,
    notes: Option<String>,
    #[serde(default, deserialize_with = "present")]
    notebook_id: Option<Option<Uuid>>,
    pillar: Option<String>,
    #[serde(default, deserialize_with = "present")]
    goal: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    difficulty: Option<Option<i16>>,
    template_ids: Option<Vec<String>>,
    #[serde(default, deserialize_with = "present")]
    campaign_id: Option<Option<Uuid>>,
    #[serde(default, deserialize_with = "present")]
    segment_id: Option<Option<Uuid>>,
}

async fn update_item(
    State(state): State<AppState>,
    user: User,
    Path(id): Path<Uuid>,
    Json(body): Json<ItemPatch>,
) -> Result<Json<Item>, AppError> {
    let mut item = owned_item(&state, user.tenant_id, id).await?;
    if let Some(title) = body.title {
        item.title = clean_title(&title).map_err(bad)?;
    }
    if let Some(format) = body.format {
        item.format = format.trim().chars().take(80).collect();
    }
    if let Some(platforms) = body.platforms {
        item.platforms = clean_platforms(&platforms).map_err(bad)?;
    }
    if let Some(status) = body.status {
        check_status(&status).map_err(bad)?;
        item.status = status;
    }
    if let Some(at) = body.shoot_at {
        if at != item.shoot_at {
            check_time(at).map_err(bad)?;
        }
        item.shoot_at = at;
    }
    if let Some(at) = body.publish_at {
        if at != item.publish_at {
            check_time(at).map_err(bad)?;
        }
        item.publish_at = at;
    }
    if let Some(brief) = body.brief {
        item.brief = clean_text(&brief);
    }
    if let Some(script) = body.script {
        check_script(&script).map_err(bad)?;
        item.script = script;
    }
    if let Some(notes) = body.notes {
        item.notes = clean_text(&notes);
    }
    if let Some(notebook_id) = body.notebook_id {
        item.notebook_id = owned_notebook(&state, user.tenant_id, notebook_id).await?;
    }
    if let Some(pillar) = body.pillar {
        item.pillar = pillar.trim().chars().take(60).collect();
    }
    if let Some(goal) = body.goal {
        if goal.as_deref().is_some_and(|g| !GOALS.contains(&g)) {
            return Err(bad("Mục tiêu không hợp lệ.".into()));
        }
        item.goal = goal;
    }
    if let Some(difficulty) = body.difficulty {
        item.difficulty = difficulty.map(|d| d.clamp(1, 3));
    }
    if let Some(ids) = body.template_ids {
        item.template_ids = clean_templates(&state, user.tenant_id, &ids).await?;
    }
    if let Some(campaign_id) = body.campaign_id {
        if let Some(id) = campaign_id {
            brand::campaign(&state, user.tenant_id, id).await?;
        }
        item.campaign_id = campaign_id;
    }
    if let Some(segment_id) = body.segment_id {
        if let Some(id) = segment_id {
            brand::segment(&state, user.tenant_id, id).await?;
        }
        item.segment_id = segment_id;
    }
    // An idea that gets a date is now planned.
    if item.status == "idea" && (item.shoot_at.is_some() || item.publish_at.is_some()) {
        item.status = "planned".into();
    }
    let edit = Edit { kind: "owner_edit", instruction: "", user_id: Some(user.id) };
    Ok(Json(save_item(&state, user.tenant_id, &item, Some(edit)).await?))
}

/// Template ids an item may use: pack templates and the shop's own ("shop:<id>"), two at most.
async fn clean_templates(state: &AppState, tenant_id: Uuid, ids: &[String]) -> Result<Vec<String>, AppError> {
    let pack = pack_for(state, tenant_id).await?;
    let mut out = Vec::new();
    for id in ids.iter().map(|i| i.trim()).filter(|i| !i.is_empty()) {
        let ok = if let Some(own) = id.strip_prefix("shop:") {
            match Uuid::parse_str(own) {
                Ok(uuid) => sqlx::query_as::<_, (Uuid,)>("SELECT id FROM content_templates WHERE id = $1 AND tenant_id = $2")
                    .bind(uuid)
                    .bind(tenant_id)
                    .fetch_optional(&state.db)
                    .await?
                    .is_some(),
                Err(_) => false,
            }
        } else {
            pack.template(id).is_some()
        };
        if !ok {
            return Err(bad(format!("Không có mẫu {id}.")));
        }
        if !out.iter().any(|o: &String| o == id) {
            out.push(id.to_string());
        }
    }
    if out.len() > 2 {
        return Err(bad("Mỗi video dùng tối đa 2 mẫu.".into()));
    }
    Ok(out)
}

async fn delete_item(State(state): State<AppState>, user: User, Path(id): Path<Uuid>) -> Result<StatusCode, AppError> {
    let done = sqlx::query("DELETE FROM content_items WHERE id = $1 AND tenant_id = $2")
        .bind(id)
        .bind(user.tenant_id)
        .execute(&state.db)
        .await?;
    if done.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }
    crate::video::remove_item_media(&state, user.tenant_id, id);
    Ok(StatusCode::NO_CONTENT)
}

// ---------- AI usage ----------

/// Records the tokens of one model response. Failing to record never fails the request.
pub async fn log_usage(state: &AppState, tenant_id: Option<Uuid>, feature: &str, turn_id: Uuid, resp: &Value, started: Instant) {
    let usage = &resp["usage"];
    let tokens = |key: &str| usage[key].as_i64().unwrap_or(0) as i32;
    let model = resp["model"].as_str().unwrap_or("unknown");
    let result = sqlx::query(
        "INSERT INTO ai_usage (tenant_id, feature, turn_id, model, input_tokens, output_tokens, cache_read_tokens, duration_ms)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(tenant_id)
    .bind(feature)
    .bind(turn_id)
    .bind(model)
    .bind(tokens("input_tokens") + tokens("cache_creation_input_tokens"))
    .bind(tokens("output_tokens"))
    .bind(tokens("cache_read_input_tokens"))
    .bind(started.elapsed().as_millis().min(i32::MAX as u128) as i32)
    .execute(&state.db)
    .await;
    if let Err(e) = result {
        tracing::warn!(error = %e, "could not record AI usage");
    }
}

/// Planner and rewrite turns this month (a turn may call the model several times).
async fn turns_this_month(state: &AppState, tenant_id: Uuid) -> Result<i64, AppError> {
    let (turns,): (i64,) = sqlx::query_as(
        "SELECT count(DISTINCT turn_id) FROM ai_usage
         WHERE tenant_id = $1 AND feature IN ('planner', 'rewrite') AND created_at >= date_trunc('month', now())",
    )
    .bind(tenant_id)
    .fetch_one(&state.db)
    .await?;
    Ok(turns)
}

async fn usage(State(state): State<AppState>, user: User) -> Result<Json<Value>, AppError> {
    let rows: Vec<(String, String, i64, i64, i64, i64, i64)> = sqlx::query_as(
        "SELECT feature, model, count(*), COALESCE(sum(input_tokens), 0), COALESCE(sum(output_tokens), 0),
                COALESCE(sum(cache_read_tokens), 0), COALESCE(avg(duration_ms), 0)::bigint
         FROM ai_usage WHERE tenant_id = $1 AND created_at >= date_trunc('month', now())
         GROUP BY feature, model ORDER BY feature",
    )
    .bind(user.tenant_id)
    .fetch_all(&state.db)
    .await?;
    let mut total_usd = 0.0;
    let features: Vec<Value> = rows
        .into_iter()
        .map(|(feature, model, calls, input, output, cached, avg_ms)| {
            let (pin, pout) = price_per_mtok(&model);
            // Cache reads cost a tenth of fresh input.
            let usd = (input as f64 * pin + cached as f64 * pin * 0.1 + output as f64 * pout) / 1_000_000.0;
            total_usd += usd;
            json!({ "feature": feature, "model": model, "calls": calls, "input_tokens": input, "output_tokens": output,
                    "cache_read_tokens": cached, "avg_ms": avg_ms, "usd": (usd * 10000.0).round() / 10000.0 })
        })
        .collect();
    let turns = turns_this_month(&state, user.tenant_id).await?;
    let deliveries: Vec<(String, bool, i64)> = sqlx::query_as(
        "SELECT d->>'channel', COALESCE((d->>'ok')::boolean, false), count(*)
         FROM reminders r, jsonb_array_elements(r.deliveries) d
         WHERE r.tenant_id = $1 AND r.sent_at >= date_trunc('month', now())
         GROUP BY 1, 2 ORDER BY 1",
    )
    .bind(user.tenant_id)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(json!({
        "features": features,
        "total_usd": (total_usd * 10000.0).round() / 10000.0,
        "planner_turns": turns,
        "monthly_limit": state.settings().content_ai_monthly_limit,
        "deliveries": deliveries.into_iter().map(|(channel, ok, n)| json!({ "channel": channel, "ok": ok, "count": n })).collect::<Vec<_>>(),
    })))
}

// ---------- planner ----------

const PLANNER_PROMPT: &str = "\
You are the content planner inside Halocom AI, working for the owner of a Vietnamese shop who is \
not a marketer or a video editor. In ordinary chat they ask for video ideas, scripts and a posting \
schedule for short vertical videos (TikTok, Facebook Reels, YouTube Shorts, Instagram Reels, Zalo). \
You create and update items in the shop's content calendar with the tools. Reminders to shoot and \
to post are sent to the shop's staff automatically from the times you set, so times matter.

How to work:

- Reply in Vietnamese, briefly and warmly, in plain text: no markdown symbols (no *, #, tables); \
the chat shows plain text. Short lines and simple dashes are fine.
- When the request is clear enough, act straight away: create the items with complete scripts. \
Ask one or two short questions only when something essential is missing and cannot reasonably be \
assumed (for example which product, when the shop sells many and nothing points to one). \
Otherwise make sensible assumptions and state them in one line.
- Facts about products, prices, promotions and policies come only from the shop knowledge below. \
Never invent prices, ingredients, effects, certifications, guarantees, stock or promotions. If a \
script needs a fact the knowledge lacks, write around it or leave a clear placeholder such as \
[giá] and tell the owner. No absolute or medical claims (\"trị dứt điểm\", \"100% hiệu quả\", \
\"cam kết khỏi\"): Vietnamese advertising law forbids them.
- Scheduling, all in Vietnam time: good posting slots for Vietnamese audiences are 11:30-12:30 and \
19:30-21:30; never before 07:00 or after 22:30 unless asked. Usually at most one post a day. Shoot \
1-3 days before posting, in daylight (09:00-11:00 or 14:00-16:00), and put several videos in the \
same shoot session (same shoot_at) when they can share a set: owners prefer few shooting days. \
Nothing in the past. Look at the existing calendar: no clashes, no duplicates of existing videos.
- Asked only for ideas: list them briefly, or save them as items with status idea and no times, \
and offer to schedule them.
- The channel profile below (when there is one) is the shop's confirmed voice: who presents, \
pronouns, tone, hook style, structure, CTA, pillars, the owner's rules and what was learned from \
their edits. Every idea and script follows it. Set pillar to one of the profile's pillar keys.
- For a plan over one or more weeks (\"lên kế hoạch 2 tuần\", \"30 ngày tới\"), use create_plan, \
not many create_content calls: it checks the pillar mix and alternation and saves a draft plan the \
owner reviews and approves in the Lộ trình tab. Use create_content for one-off videos.
- When the owner states a lasting preference for all videos (\"đừng bao giờ nhắc giá trong video\", \
\"luôn kết bằng mời inbox\"), save it with update_profile_rule and say so.
- When the owner reports numbers for a posted video (\"video lốp xe được 358 view, 3 inbox\"), find \
it in the calendar and use record_results; ask which video only if it is unclear.
- Scripts you write are drafts: the owner checks the warnings and approves them in the video window.
- Each script is for one short vertical video of normally 20-60 seconds:
  hook: the first 1-3 seconds; a concrete question, surprising fact or visible result that stops \
the scroll, never a generic greeting.
  scenes: 4-9 scenes in order, each with its shot type, the exact words to say (natural spoken \
Vietnamese, the way this presenter talks, short sentences; empty when nothing is said), what the \
camera shows, its seconds, camera angle, location, props, framing, a short on-screen text (or \
empty), and one practical tip for filming on a phone. Scene seconds add up to duration_seconds.
  cta: one clear action that suits the channel (inbox the Page, comment, tap the cart link).
  caption: ready to paste, 1-3 short lines, at most two emoji. hashtags: 3-6 relevant ones.
  music: the mood or genre of background music, never a specific copyrighted song.
  shooting_notes: what to prepare: product, props, outfit, place.
  Vary the format across a plan: review, before/after, unboxing, how-to, behind the scenes, \
answering a customer question, top 3 reasons, myth vs fact, a day at the shop.
- To change, reschedule or rewrite an existing video, use update_content with its id; never \
create a second copy. Delete only when the owner clearly asks.
- After changes, sum up in one to three short lines what is scheduled, with dates written like \
\"Thứ Bảy 05/12 lúc 19:30\", so the owner can check. Don't paste whole scripts into the chat: \
they are in the calendar, where the owner opens them.";

/// The script of one video. The first fields are what `video-worker` reads;
/// the rest guide filming and record what the script is for.
pub fn script_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["hook", "scenes", "cta", "caption", "hashtags", "music", "duration_seconds", "shooting_notes",
                     "goal", "pillar", "audience", "posting", "campaign_code", "warnings"],
        "properties": {
            "hook": { "type": "string", "description": "What is said (or shown) in the first 1-3 seconds" },
            "scenes": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["shot", "line", "visual", "seconds", "tip", "angle", "location", "props", "framing", "on_screen_text"],
                    "properties": {
                        "shot": { "type": "string", "enum": ["talking", "product", "broll", "screen", "other"] },
                        "line": { "type": "string", "description": "Exact words spoken in this scene, empty if none" },
                        "visual": { "type": "string", "description": "What the camera shows" },
                        "seconds": { "type": "integer" },
                        "tip": { "type": "string", "description": "One practical tip for filming this on a phone" },
                        "angle": { "type": "string", "description": "Camera angle and distance, e.g. ngang tầm mắt, cận tay" },
                        "location": { "type": "string" },
                        "props": { "type": "string" },
                        "framing": { "type": "string", "description": "Where people and objects sit in the vertical frame" },
                        "on_screen_text": { "type": "string", "description": "Short text overlay, max 8 words, or empty" }
                    }
                }
            },
            "cta": { "type": "string" },
            "caption": { "type": "string" },
            "hashtags": { "type": "array", "items": { "type": "string" } },
            "music": { "type": "string" },
            "duration_seconds": { "type": "integer" },
            "shooting_notes": { "type": "string", "description": "What to prepare: people, outfit, props, place, consent" },
            "goal": { "type": "string", "enum": GOALS },
            "pillar": { "type": "string" },
            "audience": { "type": "string", "description": "Who this video speaks to" },
            "posting": {
                "type": "object", "additionalProperties": false, "required": ["platforms", "suggested_time"],
                "properties": { "platforms": platforms_schema(), "suggested_time": { "type": "string" } }
            },
            "campaign_code": { "type": "string", "description": "The campaign code when the video promotes one, else empty" },
            "warnings": { "type": "array", "items": { "type": "string" }, "description": "What the owner must check before filming" }
        }
    })
}

fn platforms_schema() -> Value {
    json!({ "type": "array", "items": { "type": "string", "enum": PLATFORMS } })
}

fn tools(rewrite_only: bool) -> Value {
    let time = |what: &str| {
        json!({ "type": ["string", "null"], "description": format!("{what}, Vietnam time, as YYYY-MM-DD HH:MM") })
    };
    let update = json!({
        "name": "update_content",
        "description": "Change an existing calendar item. Fields set to null stay as they are. \
To remove a shoot or posting time, pass the string \"none\". A new script replaces the old one entirely.",
        "strict": true,
        "input_schema": {
            "type": "object",
            "additionalProperties": false,
            "required": ["id", "title", "format", "platforms", "status", "shoot_at", "publish_at", "script", "notes"],
            "properties": {
                "id": { "type": "string" },
                "title": { "type": ["string", "null"] },
                "format": { "type": ["string", "null"] },
                "platforms": { "anyOf": [platforms_schema(), { "type": "null" }] },
                "status": { "anyOf": [{ "type": "string", "enum": STATUSES }, { "type": "null" }] },
                "shoot_at": time("New shooting time, \"none\" to clear"),
                "publish_at": time("New posting time, \"none\" to clear"),
                "script": { "anyOf": [script_schema(), { "type": "null" }] },
                "notes": { "type": ["string", "null"] }
            }
        }
    });
    if rewrite_only {
        return json!([update]);
    }
    json!([
        {
            "name": "create_content",
            "description": "Add a video to the content calendar. Give both times for a scheduled video; \
leave both null (and status idea) for an unscheduled idea.",
            "strict": true,
            "input_schema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["title", "format", "platforms", "status", "shoot_at", "publish_at", "brief", "script"],
                "properties": {
                    "title": { "type": "string", "description": "Short working title in Vietnamese" },
                    "format": { "type": "string", "description": "Video format, e.g. Review, Trước/sau, Unbox, Hướng dẫn" },
                    "platforms": platforms_schema(),
                    "status": { "type": "string", "enum": ["idea", "planned"] },
                    "shoot_at": time("When to shoot"),
                    "publish_at": time("When to post"),
                    "brief": { "type": "string", "description": "One or two lines: goal and angle of the video" },
                    "script": { "anyOf": [script_schema(), { "type": "null" }] }
                }
            }
        },
        update,
        {
            "name": "delete_content",
            "description": "Remove a video from the calendar, only when the owner asks.",
            "strict": true,
            "input_schema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["id"],
                "properties": { "id": { "type": "string" } }
            }
        },
        {
            "name": "create_plan",
            "description": "Build a checked content plan of 7, 14 or 30 days from the channel profile and save it as a draft \
in the Lộ trình tab for the owner to review and approve (approving puts the videos in the calendar). Mode campaign needs \
campaign_code, mode audience needs segment_name, mode brand follows the profile's pillars. Takes a minute or two.",
            "strict": true,
            "input_schema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["mode", "days", "per_week", "starts_on", "focus", "campaign_code", "segment_name", "template_ids"],
                "properties": {
                    "mode": { "type": "string", "enum": plan::MODES },
                    "days": { "type": "integer", "enum": [7, 14, 30] },
                    "per_week": { "type": ["integer", "null"], "description": "Videos per week; null for the stage's suggestion" },
                    "starts_on": { "type": ["string", "null"], "description": "First day, YYYY-MM-DD; null for tomorrow" },
                    "focus": { "type": "string", "description": "The owner's wishes for this plan, in Vietnamese, or empty" },
                    "campaign_code": { "type": ["string", "null"] },
                    "segment_name": { "type": ["string", "null"] },
                    "template_ids": { "type": "array", "items": { "type": "string" }, "description": "0-2 library template ids" }
                }
            }
        },
        {
            "name": "update_profile_rule",
            "description": "Add or remove a lasting rule in the channel profile that every future script follows.",
            "strict": true,
            "input_schema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["action", "list", "text"],
                "properties": {
                    "action": { "type": "string", "enum": ["add", "remove"] },
                    "list": { "type": "string", "enum": ["must", "never"], "description": "must: always do; never: never do" },
                    "text": { "type": "string", "description": "The rule in short Vietnamese" }
                }
            }
        },
        {
            "name": "record_results",
            "description": "Record the numbers of a posted video for one platform. Unknown numbers are null.",
            "strict": true,
            "input_schema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["id", "platform", "views", "avg_watch_seconds", "likes", "comments", "shares", "saves", "inbox", "leads", "note"],
                "properties": {
                    "id": { "type": "string" },
                    "platform": { "type": "string", "enum": PLATFORMS },
                    "views": { "type": ["integer", "null"] },
                    "avg_watch_seconds": { "type": ["number", "null"] },
                    "likes": { "type": ["integer", "null"] },
                    "comments": { "type": ["integer", "null"] },
                    "shares": { "type": ["integer", "null"] },
                    "saves": { "type": ["integer", "null"] },
                    "inbox": { "type": ["integer", "null"], "description": "Messages to the Page from this video" },
                    "leads": { "type": ["integer", "null"] },
                    "note": { "type": "string" }
                }
            }
        }
    ])
}

fn time_field(input: &Value, key: &str) -> Result<Option<Option<DateTime<Utc>>>, String> {
    match input[key].as_str() {
        None => Ok(None),
        Some(s) if s.trim().eq_ignore_ascii_case("none") => Ok(Some(None)),
        Some(s) => parse_local(s).map(|t| Some(Some(t))),
    }
}

fn change(kind: &str, item: &Item) -> Value {
    json!({ "type": kind, "id": item.id, "title": item.title, "shoot_at": item.shoot_at, "publish_at": item.publish_at })
}

/// Runs one planner tool call. `Ok` carries (result for the model, change shown to the owner).
async fn apply(state: &AppState, user: &User, notebook_id: Option<Uuid>, name: &str, input: &Value, instruction: &str) -> Result<(String, Value), String> {
    let failed = |e: AppError| {
        tracing::error!(error = ?e, "planner tool failed");
        "the change could not be saved because of a server error".to_string()
    };
    let item_id = |value: &Value| value.as_str().and_then(|s| Uuid::parse_str(s.trim()).ok()).ok_or("id is not an item id from the calendar".to_string());
    match name {
        "create_content" => {
            let shoot_at = time_field(input, "shoot_at")?.flatten();
            let publish_at = time_field(input, "publish_at")?.flatten();
            if let (Some(shoot), Some(publish)) = (shoot_at, publish_at) {
                if shoot > publish {
                    return Err("shoot_at must be before publish_at".into());
                }
            }
            let status = input["status"].as_str().unwrap_or("planned");
            let status = if shoot_at.is_none() && publish_at.is_none() { "idea" } else if status == "idea" { "planned" } else { status };
            let script = if input["script"].is_object() { input["script"].clone() } else { json!({}) };
            check_script(&script)?;
            let platforms: Vec<String> = input["platforms"].as_array().into_iter().flatten().filter_map(|p| p.as_str().map(String::from)).collect();
            let draft = Draft {
                notebook_id,
                title: clean_title(input["title"].as_str().unwrap_or(""))?,
                format: input["format"].as_str().unwrap_or("").trim().chars().take(80).collect(),
                platforms: clean_platforms(&platforms)?,
                status: status.into(),
                shoot_at,
                publish_at,
                brief: clean_text(input["brief"].as_str().unwrap_or("")),
                pillar: script["pillar"].as_str().unwrap_or("").trim().chars().take(60).collect(),
                goal: script["goal"].as_str().filter(|g| GOALS.contains(g)).map(String::from),
                script,
                ..Draft::default()
            };
            let item = insert_item(state, user.tenant_id, Some(user.id), draft).await.map_err(failed)?;
            Ok((format!("created; id {}", item.id), change("created", &item)))
        }
        "update_content" => {
            let id = item_id(&input["id"])?;
            let mut item = match owned_item(state, user.tenant_id, id).await {
                Ok(item) => item,
                Err(AppError::NotFound) => return Err("no calendar item with that id".into()),
                Err(e) => return Err(failed(e)),
            };
            if let Some(title) = input["title"].as_str() {
                item.title = clean_title(title)?;
            }
            if let Some(format) = input["format"].as_str() {
                item.format = format.trim().chars().take(80).collect();
            }
            if let Some(list) = input["platforms"].as_array() {
                let platforms: Vec<String> = list.iter().filter_map(|p| p.as_str().map(String::from)).collect();
                item.platforms = clean_platforms(&platforms)?;
            }
            if let Some(status) = input["status"].as_str() {
                check_status(status)?;
                item.status = status.into();
            }
            if let Some(at) = time_field(input, "shoot_at")? {
                item.shoot_at = at;
            }
            if let Some(at) = time_field(input, "publish_at")? {
                item.publish_at = at;
            }
            if let (Some(shoot), Some(publish)) = (item.shoot_at, item.publish_at) {
                if shoot > publish {
                    return Err("shoot_at must be before publish_at".into());
                }
            }
            if input["script"].is_object() {
                check_script(&input["script"])?;
                item.script = input["script"].clone();
            }
            if let Some(notes) = input["notes"].as_str() {
                item.notes = clean_text(notes);
            }
            if item.status == "idea" && (item.shoot_at.is_some() || item.publish_at.is_some()) {
                item.status = "planned".into();
            }
            if item.notebook_id.is_none() {
                item.notebook_id = notebook_id;
            }
            if item.pillar.is_empty() {
                item.pillar = item.script["pillar"].as_str().unwrap_or("").trim().chars().take(60).collect();
            }
            let edit = Edit { kind: "ai_instruction", instruction, user_id: Some(user.id) };
            let saved = save_item(state, user.tenant_id, &item, Some(edit)).await.map_err(failed)?;
            Ok(("updated".into(), change("updated", &saved)))
        }
        "delete_content" => {
            let id = item_id(&input["id"])?;
            let title: Option<(String,)> = sqlx::query_as("DELETE FROM content_items WHERE id = $1 AND tenant_id = $2 RETURNING title")
                .bind(id)
                .bind(user.tenant_id)
                .fetch_optional(&state.db)
                .await
                .map_err(|e| failed(e.into()))?;
            match title {
                Some((title,)) => Ok(("deleted".into(), json!({ "type": "deleted", "id": id, "title": title }))),
                None => Err("no calendar item with that id".into()),
            }
        }
        "create_plan" => {
            let mut campaign_id = None;
            if let Some(code) = input["campaign_code"].as_str().filter(|c| !c.trim().is_empty()) {
                let found: Option<(Uuid,)> = sqlx::query_as("SELECT id FROM content_campaigns WHERE tenant_id = $1 AND upper(code) = upper($2)")
                    .bind(user.tenant_id)
                    .bind(code.trim())
                    .fetch_optional(&state.db)
                    .await
                    .map_err(|e| failed(e.into()))?;
                campaign_id = Some(found.ok_or("no campaign with that code; list them from the context")?.0);
            }
            let mut segment_id = None;
            if let Some(name) = input["segment_name"].as_str().filter(|c| !c.trim().is_empty()) {
                let rows: Vec<(Uuid, String)> = sqlx::query_as("SELECT id, name FROM audience_segments WHERE tenant_id = $1")
                    .bind(user.tenant_id)
                    .fetch_all(&state.db)
                    .await
                    .map_err(|e| failed(e.into()))?;
                let wanted = library::fold(name);
                segment_id = Some(
                    rows.iter()
                        .find(|(_, n)| library::fold(n) == wanted)
                        .or_else(|| rows.iter().find(|(_, n)| library::fold(n).contains(&wanted)))
                        .ok_or("no audience segment with that name; list them from the context")?
                        .0,
                );
            }
            let starts_on = match input["starts_on"].as_str() {
                Some(d) => Some(chrono::NaiveDate::parse_from_str(d.trim(), "%Y-%m-%d").map_err(|_| "starts_on must be YYYY-MM-DD".to_string())?),
                None => None,
            };
            let request = plan::NewPlan {
                mode: input["mode"].as_str().unwrap_or("brand").to_string(),
                days: input["days"].as_i64().unwrap_or(14) as i32,
                per_week: input["per_week"].as_i64().map(|n| n as i32),
                starts_on,
                focus: input["focus"].as_str().unwrap_or("").to_string(),
                campaign_id,
                segment_id,
                template_ids: input["template_ids"].as_array().into_iter().flatten().filter_map(|t| t.as_str().map(String::from)).collect(),
                time: None,
            };
            match plan::generate(state, user, request).await {
                Ok(p) => {
                    let ideas = p.ideas.as_array().cloned().unwrap_or_default();
                    let titles: Vec<String> = ideas.iter().map(|i| format!("{} ({})", i["title"].as_str().unwrap_or(""), i["publish_at"].as_str().unwrap_or(""))).collect();
                    Ok((
                        format!("draft plan {} saved with {} ideas: {}. The owner reviews and approves it in the Lộ trình tab.", p.id, ideas.len(), titles.join("; ")),
                        json!({ "type": "plan", "id": p.id, "title": format!("Lộ trình {} ngày ({} video)", p.days, ideas.len()) }),
                    ))
                }
                Err(AppError::BadRequest(m)) | Err(AppError::Upstream(m)) | Err(AppError::Forbidden(m)) => Err(m),
                Err(e) => Err(failed(e)),
            }
        }
        "update_profile_rule" => {
            let rule = clean_text(input["text"].as_str().unwrap_or(""));
            if rule.is_empty() {
                return Err("text is empty".into());
            }
            let list = if input["list"] == "never" { "never" } else { "must" };
            let add = input["action"] != "remove";
            brand::change_rule(state, user, list, &rule, add).await.map_err(|e| match e {
                AppError::BadRequest(m) => m,
                e => failed(e),
            })?;
            Ok((format!("rule {}", if add { "added" } else { "removed" }), json!({ "type": "rule", "title": rule, "list": list, "added": add })))
        }
        "record_results" => {
            let id = item_id(&input["id"])?;
            let item = match owned_item(state, user.tenant_id, id).await {
                Ok(item) => item,
                Err(AppError::NotFound) => return Err("no calendar item with that id".into()),
                Err(e) => return Err(failed(e)),
            };
            let number = |key: &str| input[key].as_i64().filter(|n| *n >= 0).map(|n| n.min(i32::MAX as i64) as i32);
            let result = NewResult {
                platform: input["platform"].as_str().unwrap_or("facebook").to_string(),
                views: number("views"),
                avg_watch_seconds: input["avg_watch_seconds"].as_f64().filter(|n| *n >= 0.0).map(|n| n as f32),
                likes: number("likes"),
                comments: number("comments"),
                shares: number("shares"),
                saves: number("saves"),
                inbox: number("inbox"),
                leads: number("leads"),
                note: input["note"].as_str().unwrap_or("").to_string(),
            };
            store_result(state, user, &item, result).await.map_err(|e| match e {
                AppError::BadRequest(m) => m,
                e => failed(e),
            })?;
            Ok(("recorded".into(), json!({ "type": "results", "id": item.id, "title": item.title })))
        }
        _ => Err("unknown tool".into()),
    }
}

/// What the planner needs to know, in two parts: the shop's knowledge, which
/// rarely changes (cached across turns), then today and the calendar.
async fn context(state: &AppState, user: &User, notebook_id: Option<Uuid>) -> Result<(String, String), AppError> {
    let mut knowledge = knowledge(state, notebook_id).await?;
    let profile = brand::load(state, user.tenant_id).await?.filter(|p| p.started());
    if let Some(p) = &profile {
        knowledge.push_str(&format!("\n\n{}", brand::profile_text(p)));
        let examples = brand::examples_text(state, user.tenant_id, p).await?;
        if !examples.is_empty() {
            knowledge.push_str(&format!("\n{examples}"));
        }
    } else {
        knowledge.push_str("\n\n(The shop has no channel profile yet; it can be made in the Kênh tab.)\n");
    }
    let now = Utc::now().with_timezone(&vn());
    let mut out = format!(
        "## Today\n\nNow: {} {} (Vietnam time, UTC+7).\nNext 21 days: ",
        weekday_vi(now.weekday()),
        now.format("%d/%m/%Y %H:%M")
    );
    let days: Vec<String> = (0..21)
        .map(|d| {
            let day = now + Duration::days(d);
            format!("{} {}", weekday_vi(day.weekday()), day.format("%Y-%m-%d"))
        })
        .collect();
    out.push_str(&days.join(", "));

    let (shop,): (String,) = sqlx::query_as("SELECT name FROM tenants WHERE id = $1").bind(user.tenant_id).fetch_one(&state.db).await?;
    out.push_str(&format!("\n\n## Shop\n\n{shop}\n\n## Content calendar (last 7 days and upcoming)\n\n"));
    let items = sqlx::query_as::<_, Item>(&format!(
        "SELECT {ITEM_COLUMNS} FROM content_items WHERE tenant_id = $1
           AND (COALESCE(publish_at, shoot_at) >= now() - interval '7 days' OR (publish_at IS NULL AND shoot_at IS NULL))
         ORDER BY COALESCE(publish_at, shoot_at, created_at) LIMIT 120"
    ))
    .bind(user.tenant_id)
    .fetch_all(&state.db)
    .await?;
    if items.is_empty() {
        out.push_str("(empty)\n");
    }
    let local = |at: Option<DateTime<Utc>>| {
        at.map(|t| {
            let t = t.with_timezone(&vn());
            format!("{} {}", weekday_vi(t.weekday()), t.format("%Y-%m-%d %H:%M"))
        })
        .unwrap_or_else(|| "-".into())
    };
    for item in &items {
        let hook = item.script["hook"].as_str().unwrap_or("");
        out.push_str(&format!(
            "- id={} | title: {} | format: {} | status: {} | shoot: {} | post: {} | platforms: {} | hook: {}\n",
            item.id,
            item.title,
            item.format,
            item.status,
            local(item.shoot_at),
            local(item.publish_at),
            item.platforms.join(","),
            hook.chars().take(120).collect::<String>()
        ));
        if !item.pillar.is_empty() || item.script_status != "draft" {
            out.pop();
            out.push_str(&format!(" | pillar: {} | script: {}\n", item.pillar, item.script_status));
        }
    }
    let campaigns: Vec<(String, String, Option<chrono::NaiveDate>)> = sqlx::query_as(
        "SELECT code, name, ends_on FROM content_campaigns WHERE tenant_id = $1 AND NOT archived ORDER BY created_at DESC LIMIT 20",
    )
    .bind(user.tenant_id)
    .fetch_all(&state.db)
    .await?;
    if !campaigns.is_empty() {
        out.push_str("\n## Campaigns (for create_plan mode campaign)\n\n");
        for (code, name, ends) in campaigns {
            out.push_str(&format!("- {code}: {name}{}\n", ends.map(|d| format!(" (đến {})", d.format("%d/%m/%Y"))).unwrap_or_default()));
        }
    }
    let segments: Vec<(String,)> = sqlx::query_as("SELECT name FROM audience_segments WHERE tenant_id = $1 ORDER BY created_at LIMIT 20")
        .bind(user.tenant_id)
        .fetch_all(&state.db)
        .await?;
    if !segments.is_empty() {
        out.push_str(&format!(
            "\n## Audience segments (for create_plan mode audience)\n\n{}\n",
            segments.into_iter().map(|(n,)| format!("- {n}")).collect::<Vec<_>>().join("\n")
        ));
    }
    if let Some(p) = &profile {
        let pack = p.pack();
        out.push_str(&format!(
            "\n## Library templates (ids for create_plan)\n\n{}\n",
            pack.templates.iter().map(|t| format!("- {}: {} ({}, {})", t.id, t.name, t.pillar, t.format)).collect::<Vec<_>>().join("\n")
        ));
    }
    Ok((knowledge, out))
}

pub async fn knowledge(state: &AppState, notebook_id: Option<Uuid>) -> Result<String, AppError> {
    let mut out = String::from("## Shop knowledge\n\n");
    let Some(notebook_id) = notebook_id else {
        out.push_str("(No assistant selected: the shop's products are unknown. Ask what the video is about if needed.)\n");
        return Ok(out);
    };
    let (name, instructions): (String, String) = sqlx::query_as("SELECT name, instructions FROM notebooks WHERE id = $1")
        .bind(notebook_id)
        .fetch_one(&state.db)
        .await?;
    out.push_str(&format!("From the shop's AI assistant \"{name}\".\n"));
    let instructions = instructions.trim();
    if !instructions.is_empty() {
        out.push_str(&format!(
            "<shop_instructions>\n{}\n</shop_instructions>\n",
            instructions.chars().take(3000).collect::<String>()
        ));
    }
    let sources: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT title, content FROM sources WHERE notebook_id = $1 AND status = 'ready' ORDER BY created_at")
            .bind(notebook_id)
            .fetch_all(&state.db)
            .await?;
    if sources.is_empty() {
        out.push_str("(The knowledge base is empty.)\n");
    }
    let mut budget = KNOWLEDGE_BUDGET_CHARS;
    for (title, content) in sources {
        match content {
            Some(text) if text.chars().count() <= budget => {
                budget -= text.chars().count();
                out.push_str(&format!("<note title=\"{title}\">\n{text}\n</note>\n"));
            }
            _ => out.push_str(&format!("<note title=\"{title}\" content=\"not shown\"/>\n")),
        }
    }
    Ok(out)
}

pub struct PlannerOutcome {
    pub reply: String,
    pub changes: Vec<Value>,
}

/// One planner turn: the model may call tools several times before it answers.
async fn run(
    state: &AppState,
    user: &User,
    notebook_id: Option<Uuid>,
    mut messages: Vec<Value>,
    rewrite_only: bool,
    feature: &str,
    viewing: Option<String>,
) -> Result<PlannerOutcome, AppError> {
    // Built once: thinking blocks are bound to the system prompt, so it must not
    // change between the passes of one turn.
    let (knowledge, mut today) = context(state, user, notebook_id).await?;
    if let Some(note) = viewing {
        today.push_str(&format!("\n\n## What the owner has open\n\n{note}\n"));
    }
    // The owner's last message, recorded with the script edits it causes.
    let instruction: String = messages
        .last()
        .and_then(|m| m["content"].as_str())
        .map(|t| t.chars().take(2000).collect())
        .unwrap_or_default();
    let system = json!([
        { "type": "text", "text": format!("{PLANNER_PROMPT}\n\n{knowledge}"), "cache_control": { "type": "ephemeral" } },
        { "type": "text", "text": today },
    ]);
    let mut reply = String::new();
    let mut changes: Vec<Value> = Vec::new();
    let turn_id = Uuid::new_v4();
    for _ in 0..8 {
        let request = json!({
            "model": state.settings().planner_model,
            "max_tokens": 16000,
            "system": system,
            "messages": messages,
            "output_config": { "effort": state.settings().planner_effort },
            "tools": tools(rewrite_only),
            // Later passes of this turn resend the same prefix plus tool results.
            "cache_control": { "type": "ephemeral" },
        });
        let started = Instant::now();
        let resp = llm::send(state, &request, false).await?;
        log_usage(state, Some(user.tenant_id), feature, turn_id, &resp, started).await;
        let content = resp["content"].as_array().cloned().unwrap_or_default();
        for block in content.iter().filter(|b| b["type"] == "text") {
            let text = block["text"].as_str().unwrap_or("").trim();
            if !text.is_empty() {
                if !reply.is_empty() {
                    reply.push_str("\n\n");
                }
                reply.push_str(text);
            }
        }
        if resp["stop_reason"] == "refusal" {
            break;
        }
        if resp["stop_reason"] != "tool_use" {
            break;
        }
        let mut results = Vec::new();
        for block in content.iter().filter(|b| b["type"] == "tool_use") {
            let outcome = apply(state, user, notebook_id, block["name"].as_str().unwrap_or(""), &block["input"], &instruction).await;
            let (text, is_error) = match outcome {
                Ok((text, change)) => {
                    changes.push(change);
                    (text, false)
                }
                Err(message) => (message, true),
            };
            results.push(json!({ "type": "tool_result", "tool_use_id": block["id"], "content": text, "is_error": is_error }));
        }
        messages.push(json!({ "role": "assistant", "content": content }));
        messages.push(json!({ "role": "user", "content": results }));
    }
    if reply.is_empty() {
        reply = if changes.is_empty() {
            "Mình chưa xử lý được yêu cầu này, bạn nói rõ hơn giúp mình nhé.".into()
        } else {
            "Mình đã cập nhật lịch.".into()
        };
    }
    Ok(PlannerOutcome { reply, changes })
}

#[derive(Deserialize)]
struct PlannerRequest {
    message: String,
    notebook_id: Option<Uuid>,
    /// What the owner has open: { tab, item_id, plan_id }
    #[serde(default)]
    viewing: Value,
}

/// A line telling the assistant which tab, video or plan the owner is looking at.
async fn viewing_note(state: &AppState, tenant_id: Uuid, viewing: &Value) -> Option<String> {
    let mut out = Vec::new();
    if let Some(tab) = viewing["tab"].as_str() {
        out.push(format!("Tab: {}", tab.chars().take(30).collect::<String>()));
    }
    if let Some(id) = viewing["item_id"].as_str().and_then(|s| Uuid::parse_str(s).ok()) {
        if let Ok(item) = owned_item(state, tenant_id, id).await {
            out.push(format!(
                "Video open: id={} \"{}\" (status {}, script {}). \"This video\" means this one. Its script: {}",
                item.id,
                item.title,
                item.status,
                item.script_status,
                item.script.to_string().chars().take(6000).collect::<String>()
            ));
        }
    }
    if let Some(id) = viewing["plan_id"].as_str().and_then(|s| Uuid::parse_str(s).ok()) {
        let plan: Option<(i32, Value, String)> = sqlx::query_as("SELECT days, ideas, status FROM content_plans WHERE id = $1 AND tenant_id = $2")
            .bind(id)
            .bind(tenant_id)
            .fetch_optional(&state.db)
            .await
            .ok()
            .flatten();
        if let Some((days, ideas, status)) = plan {
            let titles: Vec<String> = ideas.as_array().into_iter().flatten().map(|i| format!("{} ({})", i["title"].as_str().unwrap_or(""), i["publish_at"].as_str().unwrap_or(""))).collect();
            out.push(format!(
                "Plan open: {days} days, {status}, ideas: {}. The assistant cannot edit a draft plan's ideas; the owner uses the buttons in the Lộ trình tab (replace, add, delete), or create_plan for a new one.",
                titles.join("; ")
            ));
        }
    }
    (!out.is_empty()).then(|| out.join("\n"))
}

/// The saved planner chat since the last "start over", as the model should see it.
async fn saved_turns(state: &AppState, tenant_id: Uuid) -> Result<Vec<(String, String)>, AppError> {
    let mut rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT role, content FROM planner_messages
         WHERE tenant_id = $1
           AND id > COALESCE((SELECT max(id) FROM planner_messages WHERE tenant_id = $1 AND role = 'reset'), 0)
         ORDER BY id DESC LIMIT $2",
    )
    .bind(tenant_id)
    .bind(MAX_TURNS)
    .fetch_all(&state.db)
    .await?;
    rows.reverse();
    while rows.first().is_some_and(|(role, _)| role != "user") {
        rows.remove(0);
    }
    Ok(rows)
}

async fn planner_turn(State(state): State<AppState>, user: User, Json(body): Json<PlannerRequest>) -> Result<Json<Value>, AppError> {
    let message = body.message.trim().to_string();
    if message.is_empty() {
        return Err(bad("Bạn nhập yêu cầu trước nhé.".into()));
    }
    if message.chars().count() > MAX_MESSAGE_CHARS {
        return Err(bad(format!("Tin nhắn dài quá, tối đa {MAX_MESSAGE_CHARS} ký tự.")));
    }
    ai::allow(&state, user.tenant_id)?;
    let notebook_id = match owned_notebook(&state, user.tenant_id, body.notebook_id).await? {
        Some(id) => Some(id),
        None => brand::load(&state, user.tenant_id).await?.and_then(|p| p.notebook_id),
    };

    // Alternating turns, ending with the owner's new message.
    let mut messages: Vec<Value> = Vec::new();
    for (role, content) in saved_turns(&state, user.tenant_id).await?.into_iter().chain([("user".to_string(), message.clone())]) {
        match messages.last_mut() {
            Some(last) if last["role"] == role.as_str() => {
                let joined = format!("{}\n\n{}", last["content"].as_str().unwrap_or(""), content.trim());
                last["content"] = json!(joined);
            }
            _ => messages.push(json!({ "role": role, "content": content.trim() })),
        }
    }
    let viewing = viewing_note(&state, user.tenant_id, &body.viewing).await;
    let outcome = run(&state, &user, notebook_id, messages, false, "planner", viewing).await?;

    let mut tx = state.db.begin().await?;
    sqlx::query("INSERT INTO planner_messages (tenant_id, user_id, role, content) VALUES ($1, $2, 'user', $3)")
        .bind(user.tenant_id)
        .bind(user.id)
        .bind(&message)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO planner_messages (tenant_id, user_id, role, content, changes) VALUES ($1, $2, 'assistant', $3, $4)")
        .bind(user.tenant_id)
        .bind(user.id)
        .bind(&outcome.reply)
        .bind(json!(outcome.changes))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(json!({ "reply": outcome.reply, "changes": outcome.changes })))
}

async fn history(State(state): State<AppState>, user: User) -> Result<Json<Value>, AppError> {
    let mut rows: Vec<(String, String, Value, DateTime<Utc>)> = sqlx::query_as(
        "SELECT role, content, changes, created_at FROM planner_messages WHERE tenant_id = $1 ORDER BY id DESC LIMIT $2",
    )
    .bind(user.tenant_id)
    .bind(HISTORY_LIMIT)
    .fetch_all(&state.db)
    .await?;
    rows.reverse();
    Ok(Json(json!(rows
        .into_iter()
        .map(|(role, content, changes, at)| json!({ "role": role, "content": content, "changes": changes, "created_at": at }))
        .collect::<Vec<_>>())))
}

async fn reset(State(state): State<AppState>, user: User) -> Result<StatusCode, AppError> {
    sqlx::query("INSERT INTO planner_messages (tenant_id, user_id, role) VALUES ($1, $2, 'reset')")
        .bind(user.tenant_id)
        .bind(user.id)
        .execute(&state.db)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------- scripts: interview, writing, checks, approval ----------

/// The industry pack that guides and guards this shop's scripts.
pub async fn pack_for(state: &AppState, tenant_id: Uuid) -> Result<&'static Pack, AppError> {
    if let Some(p) = brand::load(state, tenant_id).await? {
        return Ok(p.pack());
    }
    let (name,): (String,) = sqlx::query_as("SELECT name FROM tenants WHERE id = $1").bind(tenant_id).fetch_one(&state.db).await?;
    Ok(library::pack(library::guess(&name)))
}

/// The quick interview as text: each question with the owner's answer.
fn answers_text(item: &Item) -> String {
    let answers = &item.interview["answers"];
    item.interview["questions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|q| {
            let answer = answers[q["id"].as_str()?].as_str()?.trim();
            (!answer.is_empty()).then(|| format!("- {} {}", q["text"].as_str().unwrap_or(""), answer))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The assistant whose knowledge backs this item's facts.
async fn item_notebook(state: &AppState, tenant_id: Uuid, item: &Item) -> Result<Option<Uuid>, AppError> {
    if item.notebook_id.is_some() {
        return Ok(item.notebook_id);
    }
    if let Some(id) = brand::load(state, tenant_id).await?.and_then(|p| p.notebook_id) {
        return Ok(Some(id));
    }
    let first: Option<(Uuid,)> = sqlx::query_as("SELECT id FROM notebooks WHERE tenant_id = $1 ORDER BY created_at LIMIT 1")
        .bind(tenant_id)
        .fetch_optional(&state.db)
        .await?;
    Ok(first.map(|(id,)| id))
}

/// Money amounts a script may mention: campaign, knowledge, and what the owner wrote.
async fn known_for(state: &AppState, tenant_id: Uuid, item: &Item) -> Result<Vec<i64>, AppError> {
    let notebook = item_notebook(state, tenant_id, item).await?;
    let mut known = guard::known_amounts(state, tenant_id, notebook, item.campaign_id).await?;
    for text in [answers_text(item), item.notes.clone()] {
        known.extend(guard::money(&text).into_iter().map(|m| m.amount));
    }
    Ok(known)
}

type Dates = (Option<chrono::NaiveDate>, Option<chrono::NaiveDate>);

async fn campaign_dates(state: &AppState, tenant_id: Uuid, id: Option<Uuid>) -> Result<Dates, AppError> {
    let Some(id) = id else { return Ok((None, None)) };
    let row: Option<Dates> = sqlx::query_as("SELECT starts_on, ends_on FROM content_campaigns WHERE id = $1 AND tenant_id = $2")
        .bind(id)
        .bind(tenant_id)
        .fetch_optional(&state.db)
        .await?;
    Ok(row.unwrap_or((None, None)))
}

/// The free code checks; keeps the owner's ticks that still apply.
pub async fn code_check(state: &AppState, tenant_id: Uuid, item: &mut Item) -> Result<(), AppError> {
    if !has_scenes(&item.script) && item.script["hook"].as_str().unwrap_or("").trim().is_empty() {
        item.checks = json!({});
        return Ok(());
    }
    let pack = pack_for(state, tenant_id).await?;
    let known = known_for(state, tenant_id, item).await?;
    let dates = campaign_dates(state, tenant_id, item.campaign_id).await?;
    let issues = guard::code_checks(pack, &item.title, &item.script, &known, dates);
    item.checks = guard::record(&item.checks, issues, false);
    Ok(())
}

/// Code checks plus the AI review, saved on the item.
async fn full_check(state: &AppState, tenant_id: Uuid, item: &mut Item) -> Result<(), AppError> {
    let pack = pack_for(state, tenant_id).await?;
    let known = known_for(state, tenant_id, item).await?;
    let dates = campaign_dates(state, tenant_id, item.campaign_id).await?;
    let mut issues = guard::code_checks(pack, &item.title, &item.script, &known, dates);
    let notebook = item_notebook(state, tenant_id, item).await?;
    let mut sources = knowledge(state, notebook).await?;
    if let Some(id) = item.campaign_id {
        if let Ok(c) = brand::campaign(state, tenant_id, id).await {
            sources.push_str(&format!("\n\n{}", brand::campaign_text(&c)));
        }
    }
    let answers = answers_text(item);
    if !answers.is_empty() {
        sources.push_str(&format!("\n\nThe owner's own answers:\n{answers}"));
    }
    // Who the presenter is (name, school, experience) is in the profile the owner wrote or confirmed.
    if let Some(p) = brand::load(state, tenant_id).await?.filter(|p| p.started()) {
        let c = &p.profile["character"];
        let facts: Vec<String> = ["name", "role", "experience", "area", "strengths", "story"]
            .iter()
            .filter_map(|k| c[*k].as_str().map(str::trim).filter(|v| !v.is_empty()).map(|v| format!("{k}: {v}")))
            .chain(p.profile["positioning"]["unique"].as_array().into_iter().flatten().filter_map(|v| v.as_str()).map(|v| format!("unique: {v}")))
            .chain(Some(&p.channel["auto"]["page_name"]).and_then(|v| v.as_str()).map(|v| format!("Facebook Page: {v}")))
            .chain(Some(&p.channel["auto"]["about"]).and_then(|v| v.as_str()).filter(|v| !v.trim().is_empty()).map(|v| format!("Page description: {v}")))
            .collect();
        if !facts.is_empty() {
            sources.push_str(&format!("\n\nAbout the presenter (from the channel profile the owner confirmed):\n{}", facts.join("\n")));
        }
    }
    issues.extend(guard::ai_review(state, tenant_id, pack, item, &sources).await?);
    item.checks = guard::record(&item.checks, issues, true);
    sqlx::query("UPDATE content_items SET checks = $2 WHERE id = $1 AND tenant_id = $3")
        .bind(item.id)
        .bind(&item.checks)
        .bind(tenant_id)
        .execute(&state.db)
        .await?;
    Ok(())
}

const SCRIPT_PROMPT: &str = "\
You write the script of one short vertical video (TikTok, Facebook Reels, YouTube Shorts) for a \
Vietnamese small business, in the exact voice of the channel profile. The owner films it on a \
phone, often alone, so it must be easy to shoot and sound like them, not like an ad agency.

Voice and words
- Spoken lines are natural spoken Vietnamese the way this presenter talks: their pronouns for \
themself and for viewers, their tone and warmth, short sentences of about 5-15 words, one idea per \
sentence, everyday words. No written-style connectors (\"Bên cạnh đó\", \"Ngoài ra\", \"Tóm lại\"), \
no slogans, no marketing clichés.
- The owner's rules and the preferences learned from their edits (in the profile) override \
everything else about style.

Structure
- hook: the first 1-3 seconds, said and usually also shown as on-screen text: a concrete mistake, \
a question viewers ask themselves, a surprising fact from the sources or a visible result, in the \
profile's hook style and the template's hook pattern. Never a greeting or self-introduction first.
- scenes: 4-8 scenes in order (3 for very short videos). The first scene delivers the hook. Each \
scene: shot type; the exact line (empty if only visuals); what the camera shows; seconds; camera \
angle and distance; location; props; framing in the 9:16 frame; a short on-screen text (max 8 \
words, or empty); one practical phone-filming tip for that scene (light, stability, sound, angle).
- Length: the template's duration range, else the profile's length, else 25-45 seconds. \
duration_seconds is the sum of scene seconds.
- The middle delivers what the hook promised, concretely: steps, an example, a story with a real \
detail. The end follows the profile's ending and a CTA that fits the goal: engage asks a specific \
question to comment on or to save the video; enroll invites viewers to message the Page, without \
pressure; brand invites them to follow for the next video (series: tease the next part).
- With a template, follow its outline and storytelling. With the owner's interview answers, build \
the video around those real details.

Facts and safety
- Facts (prices, fees, schedules, course content, hours, distances, pass rates, laws, fines, exam \
rules, results, names) only from the shop knowledge, the campaign, and the owner's answers and \
notes. A missing price becomes \"[giá]\"; other missing facts are written around. Never invent \
testimonials, numbers or quotes. Never say which authority or law a rule or fee comes from (a \
ministry, a decree, a law number) unless the source says so; never name an organisation, brand or \
place that is not in the profile or the sources.
- Never promise results, never use the industry's forbidden phrases. Campaign prices, gifts and \
deadlines are written exactly as in the campaign.
- Filming must be safe and legal, following the industry notes (people on camera only with their \
consent, no personal data on screen).
- warnings: short Vietnamese notes of what the owner must check before filming (facts to verify, \
consent to ask); empty when there is nothing.

Other fields
- caption: 1-3 short lines ready to paste, in the same voice, at most two emoji. hashtags: 3-6 \
relevant ones, lower case without accents (#hoclaixe). music: mood or genre only, never a specific \
song. shooting_notes: what to prepare overall. pillar: the profile pillar key. audience: who it \
speaks to. posting: where and when to post. campaign_code: the campaign code when the video \
promotes it, else empty.

Everything except JSON keys and enum values is in Vietnamese.";

/// Everything about this one video, as the request to the writer.
async fn video_brief(state: &AppState, tenant_id: Uuid, item: &Item, pack: &Pack) -> Result<String, AppError> {
    let mut out = format!("## The video\n\nTitle: {}\n", item.title);
    if !item.brief.trim().is_empty() {
        out.push_str(&format!("Idea: {}\n", item.brief.trim()));
    }
    if let Some(hook) = item.script["hook"].as_str().filter(|h| !h.trim().is_empty()) {
        if !has_scenes(&item.script) {
            out.push_str(&format!("Draft hook from the plan (improve it if you can): {hook}\n"));
        }
    }
    out.push_str(&format!(
        "Format: {}\nPillar: {}\nGoal: {}\nDifficulty to film: {}\nPlatforms: {}\nPosting: {}\n",
        if item.format.is_empty() { "free" } else { &item.format },
        if item.pillar.is_empty() { "choose from the profile".to_string() } else { format!("{} ({})", item.pillar, pack.pillar_name(&item.pillar)) },
        item.goal.as_deref().unwrap_or("choose"),
        item.difficulty.map(|d| d.to_string()).unwrap_or_else(|| "any".into()),
        if item.platforms.is_empty() { "facebook".to_string() } else { item.platforms.join(", ") },
        item.publish_at.map(when_vi).unwrap_or_else(|| "not scheduled".into())
    ));
    for id in &item.template_ids {
        if let Some(t) = pack.template(id) {
            out.push_str(&format!(
                "\nTemplate \"{}\" ({}): hook pattern {}. Angle: {}. Story: {}. Pacing: {}. CTA: {}. Engagement: {}. {}-{} seconds. \
Example hook: \"{}\". Outline: {}\n",
                t.name,
                t.id,
                t.hook_pattern,
                t.angle,
                t.storytelling,
                t.pacing,
                t.cta,
                t.engagement,
                t.duration[0],
                t.duration[1],
                t.example_hook,
                t.outline.join(" > ")
            ));
        } else if let Some(own) = id.strip_prefix("shop:").and_then(|u| Uuid::parse_str(u).ok()) {
            let row: Option<(String, Value)> = sqlx::query_as("SELECT name, formula FROM content_templates WHERE id = $1 AND tenant_id = $2")
                .bind(own)
                .bind(tenant_id)
                .fetch_optional(&state.db)
                .await?;
            if let Some((name, formula)) = row {
                out.push_str(&format!("\nThe shop's own template \"{name}\" (from a script the owner approved): {formula}\n"));
            }
        }
    }
    if let Some(id) = item.campaign_id {
        if let Ok(c) = brand::campaign(state, tenant_id, id).await {
            out.push_str(&format!("\n{}\n", brand::campaign_text(&c)));
        }
    }
    if let Some(id) = item.segment_id {
        if let Ok(s) = brand::segment(state, tenant_id, id).await {
            out.push_str(&format!("\n{}\n", brand::segment_text(&s)));
        }
    }
    if let Some(key) = item.series_key.as_deref().filter(|k| !k.is_empty()) {
        let parts: Vec<(Uuid, String, Option<i32>)> = sqlx::query_as(
            "SELECT id, title, series_order FROM content_items WHERE tenant_id = $1 AND series_key = $2 ORDER BY series_order NULLS LAST, publish_at",
        )
        .bind(tenant_id)
        .bind(key)
        .fetch_all(&state.db)
        .await?;
        out.push_str(&format!(
            "\nSeries \"{key}\", this is part {} of {}: {}\n",
            item.series_order.map(|n| n.to_string()).unwrap_or_else(|| "?".into()),
            parts.len(),
            parts
                .iter()
                .map(|(id, t, n)| format!("{}. {}{}", n.unwrap_or(0), t, if *id == item.id { " (this one)" } else { "" }))
                .collect::<Vec<_>>()
                .join("; ")
        ));
    }
    let answers = answers_text(item);
    if !answers.is_empty() {
        out.push_str(&format!("\nThe owner's answers to the quick interview (real details to use):\n{answers}\n"));
    }
    if !item.notes.trim().is_empty() {
        out.push_str(&format!("\nThe owner's notes: {}\n", item.notes.trim()));
    }
    Ok(out)
}

/// Problems in a script the model wrote, for it to fix before the owner sees it.
fn check_written(pack: &Pack, title: &str, v: &Value, known: &[i64]) -> Result<(), String> {
    let mut problems = Vec::new();
    let scenes = v["scenes"].as_array().cloned().unwrap_or_default();
    if !(3..=10).contains(&scenes.len()) {
        problems.push(format!("use 3 to 10 scenes (there are {})", scenes.len()));
    }
    if v["hook"].as_str().unwrap_or("").trim().is_empty() {
        problems.push("the hook is empty".into());
    }
    for (i, scene) in scenes.iter().enumerate() {
        if scene["seconds"].as_i64().is_none_or(|s| !(1..=40).contains(&s)) {
            problems.push(format!("scene {}: seconds must be 1 to 40", i + 1));
        }
        if scene["line"].as_str().unwrap_or("").split_whitespace().count() > 70 {
            problems.push(format!("scene {}: the line is too long for one shot; split it", i + 1));
        }
    }
    for issue in guard::code_checks(pack, title, v, known, (None, None)) {
        match issue.level.as_str() {
            "block" => problems.push(format!("{}: \"{}\" is not allowed ({}). Rewrite it.", issue.field, issue.quote, issue.reason)),
            "price" => problems.push(format!(
                "{}: the amount \"{}\" is not in the shop knowledge, the campaign or the owner's answers. Use an amount from those sources or write [giá].",
                issue.field, issue.quote
            )),
            _ => {}
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join("\n"))
    }
}

/// Tidies a written script: total length, hashtags.
fn finish_script(mut v: Value) -> Value {
    let total: i64 = v["scenes"].as_array().into_iter().flatten().filter_map(|s| s["seconds"].as_i64()).sum();
    v["duration_seconds"] = json!(total);
    let mut tags: Vec<String> = Vec::new();
    for tag in v["hashtags"].as_array().into_iter().flatten().filter_map(|t| t.as_str()) {
        let clean: String = tag.trim().trim_start_matches('#').chars().filter(|c| !c.is_whitespace()).collect();
        if !clean.is_empty() && !tags.iter().any(|t| t.eq_ignore_ascii_case(&format!("#{clean}"))) {
            tags.push(format!("#{clean}"));
        }
    }
    tags.truncate(8);
    v["hashtags"] = json!(tags);
    v
}

enum Write<'a> {
    /// A new script (first one, regenerate or template swap), with an optional wish.
    Fresh(&'a str),
    /// Change the current script as the owner asks.
    Rewrite(&'a str),
}

/// Writes or rewrites an item's script in the channel's voice, saves it as a
/// revision and runs the guards.
async fn write_script(state: &AppState, user: &User, item: &Item, mode: Write<'_>, kind: &str) -> Result<Item, AppError> {
    ai::allow(state, user.tenant_id)?;
    let profile = brand::load(state, user.tenant_id).await?.filter(|p| p.started());
    let pack = pack_for(state, user.tenant_id).await?;
    let notebook = item_notebook(state, user.tenant_id, item).await?;
    let styles: Vec<&str> = profile.iter().flat_map(|p| [p.primary_style.as_str(), p.secondary_style.as_deref().unwrap_or("")]).collect();
    let mut fixed = format!("{SCRIPT_PROMPT}\n\n{}", brand::pack_text(pack, false, &styles));
    if let Some(p) = &profile {
        fixed.push_str(&format!("\n\n{}", brand::profile_text(p)));
        let examples = brand::examples_text(state, user.tenant_id, p).await?;
        if !examples.is_empty() {
            fixed.push_str(&format!("\n{examples}"));
        }
    } else {
        fixed.push_str("\n\n(No channel profile yet: write in a warm, plain, trustworthy voice, the owner speaking as themself.)");
    }
    let now = Utc::now().with_timezone(&vn());
    let system = vec![
        ai::cached(fixed),
        ai::cached(knowledge(state, notebook).await?),
        ai::plain(format!("Today: {} {}", weekday_vi(now.weekday()), now.format("%d/%m/%Y"))),
    ];
    let mut request = video_brief(state, user.tenant_id, item, pack).await?;
    let instruction = match mode {
        Write::Fresh(wish) => {
            if has_scenes(&item.script) {
                request.push_str(&format!(
                    "\nThe current script did not satisfy the owner; write a clearly different version (another hook and angle).\nCurrent script: {}\n",
                    item.script
                ));
            }
            if !wish.trim().is_empty() {
                request.push_str(&format!("\nThe owner's wish for this script: {}\n", wish.trim()));
            }
            request.push_str("\nWrite the script.");
            wish
        }
        Write::Rewrite(what) => {
            request.push_str(&format!(
                "\nCurrent script (JSON): {}\n\nThe owner asks: \"{}\"\nApply exactly what is asked. Keep everything else (scenes, facts, length, voice) unless the request implies changing it.",
                item.script,
                what.trim()
            ));
            what
        }
    };
    let known = known_for(state, user.tenant_id, item).await?;
    let title = item.title.clone();
    let ask = Ask { max_tokens: 12000, ..Ask::new("script", Tier::Main, system, request, script_schema()) };
    let value = ai::json(state, Some(user.tenant_id), ask, |v| check_written(pack, &title, v, &known)).await?;
    let mut next = item.clone();
    next.script = finish_script(value);
    if next.pillar.is_empty() {
        next.pillar = next.script["pillar"].as_str().unwrap_or("").trim().chars().take(60).collect();
    }
    if next.goal.is_none() {
        next.goal = next.script["goal"].as_str().filter(|g| GOALS.contains(g)).map(String::from);
    }
    if next.notebook_id.is_none() {
        next.notebook_id = notebook;
    }
    let edit = Edit { kind, instruction, user_id: Some(user.id) };
    let mut saved = save_item(state, user.tenant_id, &next, Some(edit)).await?;
    if let Err(e) = full_check(state, user.tenant_id, &mut saved).await {
        // The script is kept; approval runs the check again.
        tracing::warn!(error = ?e, "AI check after writing failed");
    }
    Ok(saved)
}

#[derive(Deserialize)]
struct RewriteRequest {
    #[serde(default)]
    instruction: String,
}

/// "Ask AI to change": rewrites this script as the owner says.
async fn rewrite(State(state): State<AppState>, user: User, Path(id): Path<Uuid>, Json(body): Json<RewriteRequest>) -> Result<Json<Value>, AppError> {
    let item = owned_item(&state, user.tenant_id, id).await?;
    let instruction: String = body.instruction.trim().chars().take(MAX_MESSAGE_CHARS).collect();
    let fresh = if has_scenes(&item.script) {
        let what = if instruction.is_empty() { "Viết lại cho hay hơn: hook mạnh hơn, lời thoại tự nhiên hơn, cảnh quay cụ thể hơn." } else { &instruction };
        write_script(&state, &user, &item, Write::Rewrite(what), "ai_instruction").await?
    } else {
        write_script(&state, &user, &item, Write::Fresh(&instruction), "generate").await?
    };
    Ok(Json(json!({ "reply": "Mình đã viết lại kịch bản, bạn xem trong tab Kịch bản nhé.", "changes": [change("updated", &fresh)], "item": fresh })))
}

const INTERVIEW_PROMPT: &str = "\
Before the script of one short video is written, ask the owner 2 or 3 quick questions whose \
answers make the video concrete and true to them: a real situation or student story (no full \
names needed), the most common mistake they see, a detail or number from their own work, a \
personal opinion, what viewers should do after watching. Never ask what the shop knowledge, the \
campaign or the profile already answers, and never ask for prices that are not needed. Each \
question is short Vietnamese (max 15 words) with 2-4 short answer options the owner can tap: \
realistic guesses for this shop (they can also type their own). id is a short ascii slug.";

/// "Quick interview": two or three questions to tap before the script is written.
async fn interview(State(state): State<AppState>, user: User, Path(id): Path<Uuid>) -> Result<Json<Item>, AppError> {
    ai::allow(&state, user.tenant_id)?;
    let item = owned_item(&state, user.tenant_id, id).await?;
    let pack = pack_for(&state, user.tenant_id).await?;
    let profile = brand::load(&state, user.tenant_id).await?.filter(|p| p.started());
    let notebook = item_notebook(&state, user.tenant_id, &item).await?;
    let mut fixed = format!("{INTERVIEW_PROMPT}\n\n## Industry\n{}", pack.context.join("\n"));
    if let Some(p) = &profile {
        fixed.push_str(&format!("\n\n{}", brand::profile_text(p)));
    }
    let system = vec![ai::cached(fixed), ai::cached(knowledge(&state, notebook).await?)];
    let request = video_brief(&state, user.tenant_id, &item, pack).await?;
    let schema = json!({
        "type": "object", "additionalProperties": false, "required": ["questions"],
        "properties": { "questions": { "type": "array", "items": {
            "type": "object", "additionalProperties": false, "required": ["id", "text", "options"],
            "properties": { "id": { "type": "string" }, "text": { "type": "string" }, "options": { "type": "array", "items": { "type": "string" } } }
        } } }
    });
    let ask = Ask { max_tokens: 3000, timeout: 90, ..Ask::new("script", Tier::Fast, system, request, schema) };
    let value = ai::json(&state, Some(user.tenant_id), ask, |v| {
        let qs = v["questions"].as_array().cloned().unwrap_or_default();
        if !(2..=3).contains(&qs.len()) {
            return Err(format!("ask 2 or 3 questions (there are {})", qs.len()));
        }
        if qs.iter().any(|q| q["options"].as_array().is_none_or(|o| !(2..=4).contains(&o.len()))) {
            return Err("each question needs 2 to 4 options".into());
        }
        Ok(())
    })
    .await?;
    let questions: Vec<Value> = value["questions"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(i, q)| {
            let slug: String = q["id"].as_str().unwrap_or("").chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').take(30).collect();
            json!({
                "id": if slug.is_empty() { format!("q{}", i + 1) } else { format!("{slug}-{}", i + 1) },
                "text": ai::clip(q["text"].as_str().unwrap_or(""), 200),
                "options": ai::strings(&q["options"], 4, 150),
            })
        })
        .collect();
    let interview = json!({ "questions": questions, "answers": {}, "at": Utc::now() });
    let saved = sqlx::query_as::<_, Item>(&format!(
        "UPDATE content_items SET interview = $3, updated_at = now() WHERE id = $1 AND tenant_id = $2 RETURNING {ITEM_COLUMNS}"
    ))
    .bind(id)
    .bind(user.tenant_id)
    .bind(interview)
    .fetch_one(&state.db)
    .await?;
    Ok(Json(saved))
}

#[derive(Deserialize, Default)]
struct ScriptRequest {
    #[serde(default)]
    answers: std::collections::HashMap<String, String>,
    template_ids: Option<Vec<String>>,
    #[serde(default)]
    wish: String,
}

/// "Write the script" (also "write again" and "switch template").
async fn generate_script(State(state): State<AppState>, user: User, Path(id): Path<Uuid>, body: Option<Json<ScriptRequest>>) -> Result<Json<Item>, AppError> {
    let body = body.map(|b| b.0).unwrap_or_default();
    let mut item = owned_item(&state, user.tenant_id, id).await?;
    let mut kind = if has_scenes(&item.script) { "regenerate" } else { "generate" };
    if let Some(ids) = body.template_ids {
        let ids = clean_templates(&state, user.tenant_id, &ids).await?;
        if ids != item.template_ids {
            if has_scenes(&item.script) {
                kind = "template_swap";
            }
            item.template_ids = ids;
        }
    }
    if !body.answers.is_empty() {
        let answers: serde_json::Map<String, Value> = body
            .answers
            .into_iter()
            .take(6)
            .map(|(k, v)| (k.chars().take(40).collect::<String>(), json!(v.trim().chars().take(600).collect::<String>())))
            .collect();
        if !item.interview.is_object() {
            item.interview = json!({});
        }
        item.interview["answers"] = Value::Object(answers);
    }
    sqlx::query("UPDATE content_items SET interview = $2, template_ids = $3 WHERE id = $1 AND tenant_id = $4")
        .bind(item.id)
        .bind(&item.interview)
        .bind(&item.template_ids)
        .bind(user.tenant_id)
        .execute(&state.db)
        .await?;
    let wish: String = body.wish.trim().chars().take(MAX_MESSAGE_CHARS).collect();
    Ok(Json(write_script(&state, &user, &item, Write::Fresh(&wish), kind).await?))
}

/// "Check again": code checks and the AI review.
async fn check_script_now(State(state): State<AppState>, user: User, Path(id): Path<Uuid>) -> Result<Json<Item>, AppError> {
    ai::allow(&state, user.tenant_id)?;
    let mut item = owned_item(&state, user.tenant_id, id).await?;
    if !has_scenes(&item.script) {
        return Err(bad("Chưa có kịch bản để kiểm tra.".into()));
    }
    full_check(&state, user.tenant_id, &mut item).await?;
    Ok(Json(item))
}

#[derive(Deserialize)]
struct AckRequest {
    id: String,
    #[serde(default = "yes")]
    done: bool,
}

fn yes() -> bool {
    true
}

/// The owner ticks (or unticks) one warning as checked.
async fn acknowledge(State(state): State<AppState>, user: User, Path(id): Path<Uuid>, Json(body): Json<AckRequest>) -> Result<Json<Item>, AppError> {
    let mut item = owned_item(&state, user.tenant_id, id).await?;
    if body.done {
        guard::acknowledge(&mut item.checks, std::slice::from_ref(&body.id), user.id, &user.username);
    } else if let Some(list) = item.checks["acknowledged"].as_array_mut() {
        list.retain(|a| a["id"] != body.id.as_str());
        // Unticking a warning of an approved script sends it back to review.
        if item.script_status == "approved" {
            item.script_status = "review".into();
            item.approved_at = None;
            item.approved_by = None;
        }
    }
    let saved = sqlx::query_as::<_, Item>(&format!(
        "UPDATE content_items SET checks = $3, script_status = $4, approved_at = $5, approved_by = $6
         WHERE id = $1 AND tenant_id = $2 RETURNING {ITEM_COLUMNS}"
    ))
    .bind(id)
    .bind(user.tenant_id)
    .bind(&item.checks)
    .bind(&item.script_status)
    .bind(item.approved_at)
    .bind(item.approved_by)
    .fetch_one(&state.db)
    .await?;
    Ok(Json(saved))
}

#[derive(Deserialize, Default)]
struct ApproveRequest {
    #[serde(default)]
    acknowledged: Vec<String>,
    #[serde(default)]
    save_template: bool,
    #[serde(default)]
    use_as_example: bool,
}

/// "Approve script": only when nothing blocks and every warning is ticked.
async fn approve_script(State(state): State<AppState>, user: User, Path(id): Path<Uuid>, body: Option<Json<ApproveRequest>>) -> Result<Json<Item>, AppError> {
    let body = body.map(|b| b.0).unwrap_or_default();
    let mut item = owned_item(&state, user.tenant_id, id).await?;
    if !has_scenes(&item.script) {
        return Err(bad("Chưa có kịch bản để duyệt.".into()));
    }
    if !item.checks["ai_checked"].as_bool().unwrap_or(false) {
        ai::allow(&state, user.tenant_id)?;
        full_check(&state, user.tenant_id, &mut item).await?;
    }
    guard::acknowledge(&mut item.checks, &body.acknowledged, user.id, &user.username);
    sqlx::query("UPDATE content_items SET checks = $2 WHERE id = $1").bind(item.id).bind(&item.checks).execute(&state.db).await?;
    guard::approval_blockers(&item.checks).map_err(AppError::BadRequest)?;
    let saved = sqlx::query_as::<_, Item>(&format!(
        "UPDATE content_items SET script_status = 'approved', approved_by = $3, approved_at = now(), updated_at = now()
         WHERE id = $1 AND tenant_id = $2 RETURNING {ITEM_COLUMNS}"
    ))
    .bind(id)
    .bind(user.tenant_id)
    .bind(user.id)
    .fetch_one(&state.db)
    .await?;
    if body.use_as_example {
        brand::add_example(&state, user.tenant_id, saved.id).await?;
    }
    if body.save_template {
        let outline: Vec<String> = saved.script["scenes"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|s| format!("[{}s] {}", s["seconds"].as_i64().unwrap_or(0), s["line"].as_str().filter(|l| !l.is_empty()).or(s["visual"].as_str()).unwrap_or("")))
            .collect();
        let formula = json!({
            "format": saved.format, "pillar": saved.pillar, "goal": saved.goal,
            "hook": saved.script["hook"], "outline": outline, "cta": saved.script["cta"],
            "duration_seconds": saved.script["duration_seconds"],
        });
        sqlx::query(
            "INSERT INTO content_templates (id, tenant_id, name, pillar, formula, origin, item_id) VALUES ($1, $2, $3, $4, $5, 'approved_script', $6)",
        )
        .bind(Uuid::new_v4())
        .bind(user.tenant_id)
        .bind(&saved.title)
        .bind(&saved.pillar)
        .bind(formula)
        .bind(saved.id)
        .execute(&state.db)
        .await?;
    }
    Ok(Json(saved))
}

// ---------- results ----------

#[derive(Deserialize)]
pub struct NewResult {
    pub platform: String,
    pub views: Option<i32>,
    pub avg_watch_seconds: Option<f32>,
    pub likes: Option<i32>,
    pub comments: Option<i32>,
    pub shares: Option<i32>,
    pub saves: Option<i32>,
    pub inbox: Option<i32>,
    pub leads: Option<i32>,
    #[serde(default)]
    pub note: String,
}

/// Records the owner's numbers for one platform; the video counts as posted.
async fn store_result(state: &AppState, user: &User, item: &Item, r: NewResult) -> Result<(), AppError> {
    let platform = r.platform.trim().to_lowercase();
    if !PLATFORMS.contains(&platform.as_str()) {
        return Err(bad(format!("Nền tảng không hợp lệ: {platform}.")));
    }
    let numbers = [r.views, r.likes, r.comments, r.shares, r.saves, r.inbox, r.leads];
    if numbers.iter().all(|n| n.is_none()) && r.avg_watch_seconds.is_none() {
        return Err(bad("Bạn nhập ít nhất một con số nhé.".into()));
    }
    if numbers.iter().flatten().any(|n| *n < 0) || r.avg_watch_seconds.is_some_and(|s| !(0.0..=3600.0).contains(&s)) {
        return Err(bad("Số liệu không hợp lệ.".into()));
    }
    sqlx::query(
        "INSERT INTO content_results (tenant_id, item_id, platform, source, views, avg_watch_seconds, likes, comments, shares, saves, inbox, leads, note, created_by)
         VALUES ($1, $2, $3, 'manual', $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)",
    )
    .bind(user.tenant_id)
    .bind(item.id)
    .bind(&platform)
    .bind(r.views)
    .bind(r.avg_watch_seconds)
    .bind(r.likes)
    .bind(r.comments)
    .bind(r.shares)
    .bind(r.saves)
    .bind(r.inbox)
    .bind(r.leads)
    .bind(clean_text(&r.note))
    .bind(user.id)
    .execute(&state.db)
    .await?;
    sqlx::query("UPDATE content_items SET status = 'posted', updated_at = now() WHERE id = $1 AND status <> 'posted'")
        .bind(item.id)
        .execute(&state.db)
        .await?;
    Ok(())
}

#[derive(sqlx::FromRow, Serialize)]
struct ResultRow {
    id: i64,
    platform: String,
    source: String,
    views: Option<i32>,
    avg_watch_seconds: Option<f32>,
    likes: Option<i32>,
    comments: Option<i32>,
    shares: Option<i32>,
    saves: Option<i32>,
    inbox: Option<i32>,
    leads: Option<i32>,
    note: String,
    measured_at: DateTime<Utc>,
}

async fn results_of(state: &AppState, tenant_id: Uuid, item_id: Uuid) -> Result<Vec<ResultRow>, AppError> {
    Ok(sqlx::query_as::<_, ResultRow>(
        "SELECT id, platform, source, views, avg_watch_seconds, likes, comments, shares, saves, inbox, leads, note, measured_at
         FROM content_results WHERE item_id = $1 AND tenant_id = $2 ORDER BY measured_at DESC LIMIT 50",
    )
    .bind(item_id)
    .bind(tenant_id)
    .fetch_all(&state.db)
    .await?)
}

async fn list_results(State(state): State<AppState>, user: User, Path(id): Path<Uuid>) -> Result<Json<Vec<ResultRow>>, AppError> {
    owned_item(&state, user.tenant_id, id).await?;
    Ok(Json(results_of(&state, user.tenant_id, id).await?))
}

async fn add_result(State(state): State<AppState>, user: User, Path(id): Path<Uuid>, Json(body): Json<NewResult>) -> Result<Json<Vec<ResultRow>>, AppError> {
    let item = owned_item(&state, user.tenant_id, id).await?;
    store_result(&state, &user, &item, body).await?;
    Ok(Json(results_of(&state, user.tenant_id, id).await?))
}

#[derive(Deserialize)]
struct LinkRequest {
    post_id: Option<String>,
}

/// Says which Page post is this video (or none); its numbers then follow the Page.
async fn link_post(State(state): State<AppState>, user: User, Path(id): Path<Uuid>, Json(body): Json<LinkRequest>) -> Result<Json<Value>, AppError> {
    owned_item(&state, user.tenant_id, id).await?;
    let mut tx = state.db.begin().await?;
    sqlx::query("UPDATE channel_posts SET item_id = NULL WHERE tenant_id = $1 AND item_id = $2")
        .bind(user.tenant_id)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM content_results WHERE tenant_id = $1 AND item_id = $2 AND source = 'facebook'")
        .bind(user.tenant_id)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    if let Some(post_id) = body.post_id.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
        let done = sqlx::query("UPDATE channel_posts SET item_id = $3 WHERE tenant_id = $1 AND post_id = $2")
            .bind(user.tenant_id)
            .bind(post_id)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        if done.rows_affected() == 0 {
            return Err(AppError::NotFound);
        }
    }
    tx.commit().await?;
    brand::record_facebook_results(&state, user.tenant_id, Some(id)).await?;
    Ok(Json(json!({ "results": results_of(&state, user.tenant_id, id).await? })))
}

async fn list_templates(State(state): State<AppState>, user: User) -> Result<Json<Value>, AppError> {
    let rows: Vec<(Uuid, String, String, Value, String, Option<Uuid>, DateTime<Utc>)> = sqlx::query_as(
        "SELECT id, name, pillar, formula, origin, item_id, created_at FROM content_templates WHERE tenant_id = $1 ORDER BY created_at DESC LIMIT 100",
    )
    .bind(user.tenant_id)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(json!(rows
        .into_iter()
        .map(|(id, name, pillar, formula, origin, item_id, at)| json!({
            "id": format!("shop:{id}"), "name": name, "pillar": pillar, "formula": formula, "origin": origin, "item_id": item_id, "created_at": at
        }))
        .collect::<Vec<_>>())))
}

async fn delete_template(State(state): State<AppState>, user: User, Path(id): Path<String>) -> Result<StatusCode, AppError> {
    let id = Uuid::parse_str(id.trim_start_matches("shop:")).map_err(|_| AppError::NotFound)?;
    let done = sqlx::query("DELETE FROM content_templates WHERE id = $1 AND tenant_id = $2").bind(id).bind(user.tenant_id).execute(&state.db).await?;
    if done.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_vietnam_local_time() {
        let at = (Utc::now() + Duration::days(2)).with_timezone(&vn());
        let text = at.format("%Y-%m-%d %H:%M").to_string();
        let parsed = parse_local(&text).unwrap();
        assert_eq!(parsed.with_timezone(&vn()).format("%Y-%m-%d %H:%M").to_string(), text);
        assert!(parse_local(&at.format("%Y-%m-%dT%H:%M").to_string()).is_ok());
        assert!(parse_local("2020-01-01 10:00").is_err());
        assert!(parse_local("tomorrow").is_err());
    }

    #[test]
    fn platforms_are_checked_and_deduplicated() {
        let input = vec!["TikTok".to_string(), "tiktok".to_string(), "facebook".to_string()];
        assert_eq!(clean_platforms(&input).unwrap(), ["tiktok", "facebook"]);
        assert!(clean_platforms(&["myspace".to_string()]).is_err());
    }

    #[test]
    fn prices_follow_model_family() {
        assert_eq!(price_per_mtok("claude-opus-5-5"), (4.0, 20.0));
        assert_eq!(price_per_mtok("claude-sonnet-5-5"), (2.0, 10.0));
        assert_eq!(price_per_mtok("claude-haiku-5-5"), (0.10, 0.50));
    }
}
