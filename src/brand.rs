//! Channel profile ("hồ sơ kênh"): who presents the channel, how they talk and
//! film, which content pillars it rests on, and how ready the channel is
//! (build the base, build trust, or convert). One profile per shop for now.
//!
//! Also here: reading the shop's Facebook Page (posts, reels and their numbers)
//! into `channel_posts`, campaigns and audience segments that plans and scripts
//! draw on, the learning loop over the owner's script edits, and suggestions
//! from published results.

use std::collections::HashMap;
use std::time::Duration as StdDuration;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, patch, post, put};
use axum::{Json, Router};
use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::ai::{self, Ask, Tier};
use crate::auth::User;
use crate::content::{self, present};
use crate::error::AppError;
use crate::library::{self, Pack, Readiness};
use crate::AppState;

const MAX_PROFILE_BYTES: usize = 40_000;
const MAX_LEARNED: usize = 12;
/// Unlearned script edits that trigger a learning pass.
const LEARN_AFTER: i64 = 5;
/// Published videos with numbers needed before suggestions make sense.
const INSIGHT_MIN: usize = 6;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/library", get(library_index))
        .route("/v1/brand-profile", get(get_profile).post(start_profile).patch(update_profile))
        .route("/v1/brand-profile/suggest", post(suggest))
        .route("/v1/brand-profile/suggest-section", post(suggest_section))
        .route("/v1/library/suggest", post(suggest_templates))
        .route("/v1/brand-profile/analyze", post(analyze))
        .route("/v1/brand-profile/sync", post(sync_now))
        .route("/v1/brand-profile/posts", get(list_posts))
        .route("/v1/brand-profile/channel", put(update_channel))
        .route("/v1/brand-profile/confirm", post(confirm))
        .route("/v1/brand-profile/versions", get(versions))
        .route("/v1/brand-profile/versions/{version}/restore", post(restore))
        .route("/v1/brand-profile/learned", put(save_learned))
        .route("/v1/brand-profile/learn", post(learn_now))
        .route("/v1/brand-profile/performance", get(performance))
        .route("/v1/brand-profile/insights", post(insights))
        .route("/v1/brand-profile/insights/apply", post(apply_insight))
        .route("/v1/campaigns", get(list_campaigns).post(create_campaign))
        .route("/v1/campaigns/{id}", patch(update_campaign).delete(delete_campaign))
        .route("/v1/segments", get(list_segments).post(create_segment))
        .route("/v1/segments/{id}", patch(update_segment).delete(delete_segment))
        .route("/v1/segments/{id}/analyze", post(analyze_segment))
}

fn bad(message: impl Into<String>) -> AppError {
    AppError::BadRequest(message.into())
}

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or("").trim()
}

fn joined(v: &Value) -> String {
    ai::strings(v, 20, 300).join("; ")
}

// ---------- profile row ----------

#[derive(Serialize, sqlx::FromRow, Clone)]
pub struct Profile {
    pub id: Uuid,
    pub notebook_id: Option<Uuid>,
    pub page_id: Option<String>,
    pub industry: String,
    pub primary_style: String,
    pub secondary_style: Option<String>,
    pub profile: Value,
    pub channel: Value,
    pub stage: Option<String>,
    pub stage_note: String,
    pub status: String,
    pub learned: Value,
    pub examples: Vec<Uuid>,
    pub version: i32,
    pub synced_at: Option<DateTime<Utc>>,
    pub sync_error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

const PROFILE_COLUMNS: &str = "id, notebook_id, page_id, industry, primary_style, secondary_style, profile, channel, stage, \
     stage_note, status, learned, examples, version, synced_at, sync_error, created_at, updated_at";

impl Profile {
    pub fn pack(&self) -> &'static Pack {
        library::pack(&self.industry)
    }
    /// A profile exists once a style was picked; before that the row only holds Page numbers.
    pub fn started(&self) -> bool {
        !self.primary_style.is_empty()
    }
}

pub async fn load(state: &AppState, tenant_id: Uuid) -> Result<Option<Profile>, AppError> {
    Ok(sqlx::query_as::<_, Profile>(&format!("SELECT {PROFILE_COLUMNS} FROM brand_profiles WHERE tenant_id = $1"))
        .bind(tenant_id)
        .fetch_optional(&state.db)
        .await?)
}

/// The shop's profile, which features that write content need.
pub async fn require(state: &AppState, tenant_id: Uuid) -> Result<Profile, AppError> {
    match load(state, tenant_id).await? {
        Some(p) if p.started() => Ok(p),
        _ => Err(bad("Bạn tạo hồ sơ kênh trước nhé (tab Kênh).")),
    }
}

/// The profile row, created bare (industry guessed, Page and assistant picked) if missing.
async fn ensure(state: &AppState, tenant_id: Uuid) -> Result<Profile, AppError> {
    if let Some(p) = load(state, tenant_id).await? {
        return Ok(p);
    }
    let (shop,): (String,) = sqlx::query_as("SELECT name FROM tenants WHERE id = $1").bind(tenant_id).fetch_one(&state.db).await?;
    let notebooks: Vec<(Uuid, String)> = sqlx::query_as("SELECT id, name FROM notebooks WHERE tenant_id = $1 ORDER BY created_at")
        .bind(tenant_id)
        .fetch_all(&state.db)
        .await?;
    let page: Option<(String, Option<Uuid>)> = sqlx::query_as(
        "SELECT external_id, notebook_id FROM channels WHERE tenant_id = $1 AND kind = 'messenger' ORDER BY created_at LIMIT 1",
    )
    .bind(tenant_id)
    .fetch_optional(&state.db)
    .await?;
    let names = std::iter::once(shop.clone()).chain(notebooks.iter().map(|(_, n)| n.clone())).collect::<Vec<_>>().join(" ");
    let industry = library::guess(&names);
    let notebook_id = page.as_ref().and_then(|(_, n)| *n).or(notebooks.first().map(|(id, _)| *id));
    sqlx::query("INSERT INTO brand_profiles (id, tenant_id, notebook_id, page_id, industry) VALUES ($1, $2, $3, $4, $5) ON CONFLICT (tenant_id) DO NOTHING")
        .bind(Uuid::new_v4())
        .bind(tenant_id)
        .bind(notebook_id)
        .bind(page.map(|(p, _)| p))
        .bind(industry)
        .execute(&state.db)
        .await?;
    load(state, tenant_id).await?.ok_or(AppError::NotFound)
}

fn snapshot(p: &Profile) -> Value {
    json!({
        "industry": p.industry, "primary_style": p.primary_style, "secondary_style": p.secondary_style,
        "profile": p.profile, "learned": p.learned, "notebook_id": p.notebook_id, "examples": p.examples,
    })
}

/// Saves every editable field as a new version.
async fn save(state: &AppState, tenant_id: Uuid, p: &Profile, user_id: Option<Uuid>, note: &str) -> Result<Profile, AppError> {
    let mut tx = state.db.begin().await?;
    let saved = sqlx::query_as::<_, Profile>(&format!(
        "UPDATE brand_profiles SET notebook_id = $2, page_id = $3, industry = $4, primary_style = $5, secondary_style = $6,
                profile = $7, channel = $8, stage = $9, stage_note = $10, status = $11, learned = $12, examples = $13,
                version = version + 1, updated_at = now()
         WHERE id = $1 AND tenant_id = $14 RETURNING {PROFILE_COLUMNS}"
    ))
    .bind(p.id)
    .bind(p.notebook_id)
    .bind(&p.page_id)
    .bind(&p.industry)
    .bind(&p.primary_style)
    .bind(&p.secondary_style)
    .bind(&p.profile)
    .bind(&p.channel)
    .bind(&p.stage)
    .bind(&p.stage_note)
    .bind(&p.status)
    .bind(&p.learned)
    .bind(&p.examples)
    .bind(tenant_id)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO brand_profile_versions (profile_id, version, snapshot, note, changed_by) VALUES ($1, $2, $3, $4, $5)")
        .bind(saved.id)
        .bind(saved.version)
        .bind(snapshot(&saved))
        .bind(note)
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(saved)
}

/// Saves the Page numbers and readiness only, without a new version.
async fn save_channel(state: &AppState, p: &Profile) -> Result<(), AppError> {
    sqlx::query("UPDATE brand_profiles SET channel = $2, stage = $3, stage_note = $4, updated_at = now() WHERE id = $1")
        .bind(p.id)
        .bind(&p.channel)
        .bind(&p.stage)
        .bind(&p.stage_note)
        .execute(&state.db)
        .await?;
    Ok(())
}

// ---------- library ----------

#[derive(Deserialize)]
struct LibraryQuery {
    industry: Option<String>,
}

async fn library_index(_user: User, Query(q): Query<LibraryQuery>) -> Json<Value> {
    let pack = library::pack(q.industry.as_deref().unwrap_or(library::DEFAULT));
    Json(json!({
        "packs": library::all().iter().map(|p| json!({ "id": p.id, "name": p.name })).collect::<Vec<_>>(),
        "pack": pack,
    }))
}

// ---------- readiness ----------

#[derive(Debug, Default, Clone, Copy)]
pub struct Metrics {
    pub followers: Option<f64>,
    pub avg_views: Option<f64>,
    pub posts_per_week: Option<f64>,
    pub inbox_per_month: Option<f64>,
}

/// The owner's number when given, otherwise the one read from the Page.
pub fn metrics(channel: &Value) -> Metrics {
    let get = |key: &str| channel[key].as_f64().or_else(|| channel["auto"][key].as_f64());
    Metrics {
        followers: get("followers"),
        avg_views: get("avg_views"),
        posts_per_week: get("posts_per_week"),
        inbox_per_month: get("inbox_per_month"),
    }
}

fn number(v: f64) -> String {
    let rounded = (v * 10.0).round() / 10.0;
    if rounded.fract() == 0.0 {
        let s = (rounded as i64).to_string();
        // 12345 -> 12.345
        let mut out = String::new();
        for (i, c) in s.chars().rev().enumerate() {
            if i > 0 && i % 3 == 0 && c != '-' {
                out.push('.');
            }
            out.push(c);
        }
        out.chars().rev().collect()
    } else {
        format!("{rounded}").replace('.', ",")
    }
}

/// The stage of a channel by the pack's thresholds, with the reasons in plain Vietnamese.
pub fn compute_stage(r: &Readiness, m: &Metrics) -> (&'static str, Vec<String>) {
    let mut gaps = Vec::new();
    match m.followers {
        Some(f) if f >= r.min_followers as f64 => {}
        Some(f) => gaps.push(format!("{} người theo dõi, chưa tới {}", number(f), number(r.min_followers as f64))),
        None => gaps.push("chưa có số người theo dõi".into()),
    }
    match m.avg_views {
        Some(v) if v >= r.trust_min_avg_views => {}
        Some(v) => gaps.push(format!("trung bình {} lượt xem mỗi video, chưa tới {}", number(v), number(r.trust_min_avg_views))),
        None => gaps.push("chưa có số lượt xem trung bình".into()),
    }
    match m.posts_per_week {
        Some(p) if p >= r.min_posts_per_week => {}
        Some(p) => gaps.push(format!("đăng {} bài mỗi tuần, chưa đều (cần từ {})", number(p), number(r.min_posts_per_week))),
        None => gaps.push("chưa rõ tần suất đăng".into()),
    }
    if !gaps.is_empty() {
        return ("foundation", gaps);
    }
    let views = m.avg_views.unwrap_or(0.0);
    let inbox = m.inbox_per_month.unwrap_or(0.0);
    let mut missing = Vec::new();
    if views < r.convert_min_avg_views {
        missing.push(format!("lượt xem trung bình {} (mức đẩy tuyển sinh cần từ {})", number(views), number(r.convert_min_avg_views)));
    }
    if inbox < r.convert_min_inbox_per_month as f64 {
        missing.push(format!(
            "{} tin nhắn mỗi tháng (mức đẩy tuyển sinh cần từ {})",
            number(inbox),
            r.convert_min_inbox_per_month
        ));
    }
    if missing.is_empty() {
        ("convert", vec![format!("lượt xem trung bình {} và {} tin nhắn mỗi tháng: kênh đã đủ sức đẩy tuyển sinh", number(views), number(inbox))])
    } else {
        ("trust", missing)
    }
}

/// Videos per week to plan: the stage's suggestion, never more than the owner can shoot.
pub fn recommended_per_week(pack: &Pack, stage: &str, channel: &Value) -> i64 {
    let suggested = pack.stage(stage).map(|s| s.per_week).unwrap_or(3);
    match channel["capacity_per_week"].as_i64() {
        Some(cap) if cap >= 1 => suggested.min(cap),
        _ => suggested,
    }
}

fn stage_view(p: &Profile) -> Value {
    let pack = p.pack();
    let m = metrics(&p.channel);
    let (stage, reasons) = compute_stage(&pack.readiness, &m);
    let stage = p.stage.clone().unwrap_or_else(|| stage.to_string());
    json!({
        "stage": stage,
        "label": pack.stage(&stage).map(|s| s.label.clone()).unwrap_or_default(),
        "description": pack.stage(&stage).map(|s| s.description.clone()).unwrap_or_default(),
        "reasons": reasons,
        "per_week": recommended_per_week(pack, &stage, &p.channel),
        "metrics": { "followers": m.followers, "avg_views": m.avg_views, "posts_per_week": m.posts_per_week, "inbox_per_month": m.inbox_per_month },
        "note": p.stage_note,
    })
}

const STAGE_PROMPT: &str = "\
You advise the owner of a small Vietnamese business on their short-video channel. Given the channel \
numbers, the stage computed from them and the owner's 3-month goal, write 3 or 4 short sentences in \
plain Vietnamese (no markdown): what the stage means for them now, whether the goal fits that stage \
(say so kindly if it is too ambitious, and what would be realistic), and the one or two things to \
focus on next. Use the pronoun \"bạn\" for the owner and \"mình\" for yourself. Never promise numbers of customers, students \
or sales. If numbers are missing, say what to enter for a better assessment.";

/// Recomputes the stage and, when asked or when it changed, the AI note.
async fn refresh_stage(state: &AppState, tenant_id: Uuid, p: &mut Profile, with_note: bool) -> Result<(), AppError> {
    let pack = p.pack();
    let m = metrics(&p.channel);
    let (stage, reasons) = compute_stage(&pack.readiness, &m);
    let changed = p.stage.as_deref() != Some(stage);
    p.stage = Some(stage.to_string());
    if !(with_note || changed || p.stage_note.is_empty()) {
        return Ok(());
    }
    let s = pack.stage(stage);
    let user = format!(
        "Industry: {}\nStage: {} ({})\nWhy: {}\nNumbers: followers {:?}, average views per video {:?}, posts per week {:?}, \
messages per month {:?}\nVideos the owner can shoot per week: {}\nSuggested videos per week: {}\nOwner's 3-month goal: {}",
        pack.name,
        s.map(|s| s.label.as_str()).unwrap_or(stage),
        s.map(|s| s.description.as_str()).unwrap_or(""),
        reasons.join("; "),
        m.followers,
        m.avg_views,
        m.posts_per_week,
        m.inbox_per_month,
        p.channel["capacity_per_week"].as_i64().map(|c| c.to_string()).unwrap_or_else(|| "not given".into()),
        recommended_per_week(pack, stage, &p.channel),
        Some(text(&p.channel["goal_3m"])).filter(|g| !g.is_empty()).unwrap_or("not given"),
    );
    let schema = json!({ "type": "object", "additionalProperties": false, "required": ["note"], "properties": { "note": { "type": "string" } } });
    let ask = Ask { max_tokens: 1500, timeout: 60, ..Ask::new("profile", Tier::Fast, vec![ai::cached(STAGE_PROMPT)], user, schema) };
    match ai::json(state, Some(tenant_id), ask, |v| if text(&v["note"]).is_empty() { Err("note is empty".into()) } else { Ok(()) }).await {
        Ok(v) => p.stage_note = ai::clip(text(&v["note"]), 1200),
        Err(e) => tracing::warn!(error = ?e, "stage note failed"),
    }
    Ok(())
}

// ---------- profile content ----------

/// A draft profile copied from a style; the owner fills in the rest.
fn from_style(pack: &Pack, primary: &library::Style, secondary: Option<&library::Style>, stage: &str, name: &str, about: &str) -> Value {
    let mix = pack.stage(stage).or_else(|| pack.stage("foundation")).map(|s| s.mix.clone()).unwrap_or_default();
    let mut avoid = primary.avoid.clone();
    if let Some(s) = secondary {
        avoid.extend(s.avoid.iter().cloned());
    }
    avoid.dedup();
    json!({
        "character": { "name": name, "role": about, "experience": "", "strengths": "", "area": "", "story": "" },
        "positioning": { "difference": "", "audience": "", "unique": [] },
        "voice": {
            "self_pronoun": primary.self_pronoun, "audience_pronoun": primary.audience_pronoun,
            "warmth": primary.warmth, "humor": primary.humor, "tone": primary.tone,
            "words_use": [], "words_avoid": avoid,
        },
        "structure": {
            "hook_style": primary.structure.hook_style, "pacing": primary.structure.pacing,
            "ending": primary.structure.ending, "cta": primary.structure.cta, "duration": "30-45 giây",
        },
        "visual": { "filming": primary.filming, "editing": primary.editing, "subtitle": "Phụ đề chữ to, dễ đọc trên điện thoại", "colors": "" },
        "pillars": mix.iter().map(|m| json!({
            "key": m.key, "name": pack.pillar_name(&m.key), "share": m.share,
            "description": pack.pillar(&m.key).map(|p| p.description.clone()).unwrap_or_default(),
        })).collect::<Vec<_>>(),
        "rules": { "must": [], "never": [] },
    })
}

fn obj(fields: &[&str]) -> Value {
    let props: serde_json::Map<String, Value> = fields.iter().map(|f| (f.to_string(), json!({ "type": "string" }))).collect();
    json!({ "type": "object", "additionalProperties": false, "required": fields, "properties": props })
}

fn string_list() -> Value {
    json!({ "type": "array", "items": { "type": "string" } })
}

fn profile_schema(pack: &Pack) -> Value {
    let keys: Vec<&str> = pack.pillars.iter().map(|p| p.key.as_str()).collect();
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["character", "positioning", "voice", "structure", "visual", "pillars", "rules"],
        "properties": {
            "character": obj(&["name", "role", "experience", "strengths", "area", "story"]),
            "positioning": {
                "type": "object", "additionalProperties": false, "required": ["difference", "audience", "unique"],
                "properties": { "difference": { "type": "string" }, "audience": { "type": "string" }, "unique": string_list() }
            },
            "voice": {
                "type": "object", "additionalProperties": false,
                "required": ["self_pronoun", "audience_pronoun", "warmth", "humor", "tone", "words_use", "words_avoid"],
                "properties": {
                    "self_pronoun": { "type": "string" }, "audience_pronoun": { "type": "string" },
                    "warmth": { "type": "integer", "description": "1 (formal) to 5 (very warm)" },
                    "humor": { "type": "integer", "description": "1 (serious) to 5 (very playful)" },
                    "tone": { "type": "string" }, "words_use": string_list(), "words_avoid": string_list()
                }
            },
            "structure": obj(&["hook_style", "pacing", "ending", "cta", "duration"]),
            "visual": obj(&["filming", "editing", "subtitle", "colors"]),
            "pillars": {
                "type": "array",
                "items": {
                    "type": "object", "additionalProperties": false, "required": ["key", "share", "description"],
                    "properties": {
                        "key": { "type": "string", "enum": keys },
                        "share": { "type": "integer", "description": "percent of videos" },
                        "description": { "type": "string" }
                    }
                }
            },
            "rules": {
                "type": "object", "additionalProperties": false, "required": ["must", "never"],
                "properties": { "must": string_list(), "never": string_list() }
            }
        }
    })
}

/// Problems in a profile the model wrote, for it to fix.
fn check_ai_profile(v: &Value) -> Result<(), String> {
    let mut problems = Vec::new();
    let pillars = v["pillars"].as_array().cloned().unwrap_or_default();
    if !(3..=6).contains(&pillars.len()) {
        problems.push(format!("pillars must have 3 to 6 entries (has {})", pillars.len()));
    }
    let mut keys: Vec<&str> = pillars.iter().filter_map(|p| p["key"].as_str()).collect();
    keys.sort_unstable();
    if keys.windows(2).any(|w| w[0] == w[1]) {
        problems.push("each pillar key may appear once".into());
    }
    let sum: i64 = pillars.iter().filter_map(|p| p["share"].as_i64()).sum();
    if sum != 100 {
        problems.push(format!("pillar shares must add up to 100 (they add up to {sum})"));
    }
    if pillars.iter().any(|p| p["share"].as_i64().is_none_or(|s| !(5..=60).contains(&s))) {
        problems.push("each pillar share must be between 5 and 60".into());
    }
    for key in ["warmth", "humor"] {
        if v["voice"][key].as_i64().is_none_or(|n| !(1..=5).contains(&n)) {
            problems.push(format!("voice.{key} must be 1 to 5"));
        }
    }
    if problems.is_empty() { Ok(()) } else { Err(problems.join("\n")) }
}

/// Adds pillar names, keeps the analysis notes, trims text.
fn finish_profile(pack: &Pack, mut v: Value, extra: Option<Value>) -> Value {
    if let Some(list) = v["pillars"].as_array_mut() {
        for p in list.iter_mut() {
            let key = p["key"].as_str().unwrap_or("").to_string();
            p["name"] = json!(pack.pillar_name(&key));
        }
    }
    if let Some(extra) = extra {
        v["analysis"] = extra;
    }
    v
}

/// The templates the owner picked as references survive the AI rewriting the profile.
fn keep_references(profile: &mut Value, refs: Option<Value>) {
    if let (Some(refs), Some(obj)) = (refs, profile.as_object_mut()) {
        obj.insert("references".into(), refs);
    }
}

/// Checks a profile the owner edited. Pillars they make up get a key from their name.
fn check_owner_profile(pack: &Pack, mut v: Value) -> Result<Value, String> {
    if !v.is_object() {
        return Err("Hồ sơ không hợp lệ.".into());
    }
    if v.to_string().len() > MAX_PROFILE_BYTES {
        return Err("Hồ sơ dài quá, bạn rút gọn bớt nhé.".into());
    }
    let mut seen = Vec::new();
    let mut sum = 0;
    if let Some(list) = v["pillars"].as_array_mut() {
        if list.len() > 8 {
            return Err("Tối đa 8 trụ cột nội dung.".into());
        }
        for p in list.iter_mut() {
            let name = ai::clip(text(&p["name"]), 80);
            let mut key = ai::clip(text(&p["key"]), 60);
            if key.is_empty() {
                key = library::fold(&name).split(|c: char| !c.is_alphanumeric()).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("-");
            }
            if key.is_empty() {
                return Err("Mỗi trụ cột cần có tên.".into());
            }
            if seen.contains(&key) {
                return Err(format!("Trụ cột \"{}\" bị trùng.", if name.is_empty() { &key } else { &name }));
            }
            let share = p["share"].as_i64().or_else(|| p["share"].as_f64().map(|f| f.round() as i64)).unwrap_or(0);
            if !(0..=100).contains(&share) {
                return Err("Tỷ lệ mỗi trụ cột từ 0 đến 100%.".into());
            }
            sum += share;
            p["key"] = json!(key);
            p["share"] = json!(share);
            p["name"] = json!(if name.is_empty() { pack.pillar_name(&key) } else { name });
            seen.push(key);
        }
        if !list.is_empty() && sum != 100 {
            return Err(format!("Tổng tỷ lệ các trụ cột phải bằng 100% (đang là {sum}%)."));
        }
    }
    Ok(v)
}

fn style_text(s: &library::Style) -> String {
    format!(
        "{} ({}): {}\n  Tone: {}. Says \"{}\" for themself and \"{}\" to viewers. Warmth {}/5, humour {}/5.\n  Hooks: {}\n  \
Structure: hook {}; pacing {}; ending {}; CTA {}\n  Filming: {}\n  Editing: {}\n  Avoid: {}\n  \
Sample \"{}\": hook \"{}\"; {}; CTA \"{}\"",
        s.name,
        s.id,
        s.description,
        s.tone,
        s.self_pronoun,
        s.audience_pronoun,
        s.warmth,
        s.humor,
        s.hooks.join(" | "),
        s.structure.hook_style,
        s.structure.pacing,
        s.structure.ending,
        s.structure.cta,
        s.filming,
        s.editing,
        s.avoid.join("; "),
        s.sample.title,
        s.sample.hook,
        s.sample.scenes.iter().map(|sc| format!("[{} {}s] {} / {}", sc.shot, sc.seconds, sc.line, sc.visual)).collect::<Vec<_>>().join(" "),
        s.sample.cta
    )
}

/// The industry pack as prompt text: context, pillars and styles.
pub fn pack_text(pack: &Pack, all_styles: bool, styles: &[&str]) -> String {
    let mut out = format!("## Industry: {}\n\n{}\n\n### Content pillars\n", pack.name, pack.context.join("\n"));
    for p in &pack.pillars {
        out.push_str(&format!("- {} ({}): {} Goal: {}\n", p.key, p.name, p.description, p.goal));
    }
    out.push_str("\n### Styles\n");
    for s in &pack.styles {
        if all_styles || styles.contains(&s.id.as_str()) {
            out.push_str(&format!("- {}\n", style_text(s)));
        } else {
            out.push_str(&format!("- {} ({}): {}\n", s.name, s.id, s.short));
        }
    }
    out
}

/// The channel profile as prompt text, for everything that writes content.
pub fn profile_text(p: &Profile) -> String {
    let pack = p.pack();
    let v = &p.profile;
    let mut out = format!("## Channel profile ({})\n\n", if p.status == "confirmed" { "confirmed by the owner" } else { "draft" });
    if let Some(s) = pack.style(&p.primary_style) {
        out.push_str(&format!("Main style: {}\n", style_text(s)));
    }
    if let Some(s) = p.secondary_style.as_deref().and_then(|id| pack.style(id)) {
        out.push_str(&format!("Secondary style (use for some videos): {} - {}\n", s.name, s.short));
    }
    let c = &v["character"];
    out.push_str(&format!(
        "\nPresenter: {} - {}. Experience: {}. Strengths: {}. Area: {}. Story: {}\n",
        text(&c["name"]),
        text(&c["role"]),
        text(&c["experience"]),
        text(&c["strengths"]),
        text(&c["area"]),
        text(&c["story"])
    ));
    let pos = &v["positioning"];
    out.push_str(&format!(
        "Positioning: {}. Audience: {}. What sets them apart: {}\n",
        text(&pos["difference"]),
        text(&pos["audience"]),
        joined(&pos["unique"])
    ));
    let voice = &v["voice"];
    out.push_str(&format!(
        "Voice: says \"{}\" for themself and \"{}\" to viewers; warmth {}/5; humour {}/5; tone: {}. Likes to say: {}. Never says: {}\n",
        text(&voice["self_pronoun"]),
        text(&voice["audience_pronoun"]),
        voice["warmth"].as_i64().unwrap_or(3),
        voice["humor"].as_i64().unwrap_or(2),
        text(&voice["tone"]),
        joined(&voice["words_use"]),
        joined(&voice["words_avoid"])
    ));
    let st = &v["structure"];
    out.push_str(&format!(
        "Video structure: hook {}; pacing {}; ending {}; CTA {}; length {}\n",
        text(&st["hook_style"]),
        text(&st["pacing"]),
        text(&st["ending"]),
        text(&st["cta"]),
        text(&st["duration"])
    ));
    let vis = &v["visual"];
    out.push_str(&format!(
        "Look: filming {}; editing {}; subtitles {}; colours {}\n",
        text(&vis["filming"]),
        text(&vis["editing"]),
        text(&vis["subtitle"]),
        text(&vis["colors"])
    ));
    out.push_str("Content pillars (key: name, share of videos):\n");
    for pl in v["pillars"].as_array().into_iter().flatten() {
        out.push_str(&format!("- {}: {} ({}%) {}\n", text(&pl["key"]), text(&pl["name"]), pl["share"].as_i64().unwrap_or(0), text(&pl["description"])));
    }
    let must = joined(&v["rules"]["must"]);
    let never = joined(&v["rules"]["never"]);
    if !must.is_empty() || !never.is_empty() {
        out.push_str(&format!("Owner's rules (always follow). Always: {must}. Never: {never}\n"));
    }
    let learned: Vec<String> = p.learned.as_array().into_iter().flatten().filter_map(|l| l["text"].as_str().map(String::from)).collect();
    if !learned.is_empty() {
        out.push_str(&format!("Learned from the owner's past edits (follow these): {}\n", learned.join("; ")));
    }
    if let Some(stage) = p.stage.as_deref().and_then(|s| pack.stage(s)) {
        out.push_str(&format!("Channel stage: {} - {}\n", stage.label, stage.description));
    }
    out
}

/// Up to three approved scripts of this shop, as examples of what the owner likes.
pub async fn examples_text(state: &AppState, tenant_id: Uuid, p: &Profile) -> Result<String, AppError> {
    let rows: Vec<(String, Value)> = sqlx::query_as(
        "SELECT title, script FROM content_items WHERE tenant_id = $1 AND script_status = 'approved'
           AND (id = ANY($2) OR cardinality($2) = 0)
         ORDER BY (id = ANY($2)) DESC, approved_at DESC NULLS LAST LIMIT 3",
    )
    .bind(tenant_id)
    .bind(&p.examples)
    .fetch_all(&state.db)
    .await?;
    if rows.is_empty() {
        return Ok(String::new());
    }
    let mut out = String::from("## Scripts the owner approved (match their taste, don't copy)\n\n");
    for (title, script) in rows {
        let lines: Vec<String> = script["scenes"].as_array().into_iter().flatten().filter_map(|s| s["line"].as_str()).filter(|l| !l.is_empty()).map(String::from).collect();
        out.push_str(&format!(
            "- \"{}\": hook \"{}\" / {} / CTA \"{}\"\n",
            title,
            text(&script["hook"]),
            lines.join(" / ").chars().take(700).collect::<String>(),
            text(&script["cta"])
        ));
    }
    Ok(out)
}

// ---------- profile endpoints ----------

async fn get_profile(State(state): State<AppState>, user: User) -> Result<Json<Value>, AppError> {
    let profile = load(&state, user.tenant_id).await?;
    let (shop,): (String,) = sqlx::query_as("SELECT name FROM tenants WHERE id = $1").bind(user.tenant_id).fetch_one(&state.db).await?;
    let notebooks: Vec<(Uuid, String)> = sqlx::query_as("SELECT id, name FROM notebooks WHERE tenant_id = $1 ORDER BY created_at")
        .bind(user.tenant_id)
        .fetch_all(&state.db)
        .await?;
    let pages: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT external_id, name FROM channels WHERE tenant_id = $1 AND kind = 'messenger' ORDER BY created_at")
            .bind(user.tenant_id)
            .fetch_all(&state.db)
            .await?;
    let unlearned: (i64,) = sqlx::query_as("SELECT count(*) FROM script_revisions WHERE tenant_id = $1 AND learned_at IS NULL")
        .bind(user.tenant_id)
        .fetch_one(&state.db)
        .await?;
    let names = std::iter::once(shop.clone()).chain(notebooks.iter().map(|(_, n)| n.clone())).collect::<Vec<_>>().join(" ");
    let industry = profile.as_ref().map(|p| p.industry.clone()).unwrap_or_else(|| library::guess(&names).to_string());
    Ok(Json(json!({
        "profile": profile,
        "stage": profile.as_ref().map(stage_view),
        "industry": industry,
        "shop": shop,
        "notebooks": notebooks.into_iter().map(|(id, name)| json!({ "id": id, "name": name })).collect::<Vec<_>>(),
        "pages": pages.into_iter().map(|(id, name)| json!({ "id": id, "name": name })).collect::<Vec<_>>(),
        "unlearned": unlearned.0,
    })))
}

/// Shop name and Page description, to prefill who presents the channel.
fn presenter(shop: &str, p: &Profile) -> (String, String) {
    let page = &p.channel["auto"];
    let name = Some(text(&page["page_name"])).filter(|n| !n.is_empty()).unwrap_or(shop).to_string();
    (name, ai::clip(text(&page["about"]), 300))
}

#[derive(Deserialize)]
struct StartRequest {
    style: String,
    secondary: Option<String>,
    industry: Option<String>,
}

/// "Pick a style": copies the style into a draft profile. No AI.
async fn start_profile(State(state): State<AppState>, user: User, Json(body): Json<StartRequest>) -> Result<Json<Value>, AppError> {
    let mut p = ensure(&state, user.tenant_id).await?;
    if let Some(industry) = body.industry.filter(|i| library::exists(i)) {
        p.industry = industry;
    }
    let pack = p.pack();
    let primary = pack.style(&body.style).ok_or_else(|| bad("Phong cách không có trong thư viện."))?;
    let secondary = body.secondary.as_deref().filter(|s| !s.is_empty() && *s != primary.id).map(|s| pack.style(s).ok_or_else(|| bad("Phong cách phụ không có trong thư viện."))).transpose()?;
    let (shop,): (String,) = sqlx::query_as("SELECT name FROM tenants WHERE id = $1").bind(user.tenant_id).fetch_one(&state.db).await?;
    let (name, about) = presenter(&shop, &p);
    refresh_stage(&state, user.tenant_id, &mut p, false).await?;
    let stage = p.stage.clone().unwrap_or_else(|| "foundation".into());
    let refs = p.profile.get("references").cloned();
    p.profile = from_style(pack, primary, secondary, &stage, &name, &about);
    keep_references(&mut p.profile, refs);
    p.primary_style = primary.id.clone();
    p.secondary_style = secondary.map(|s| s.id.clone());
    p.status = "draft".into();
    let saved = save(&state, user.tenant_id, &p, Some(user.id), &format!("Chọn phong cách {}", primary.name)).await?;
    Ok(Json(json!({ "profile": saved, "stage": stage_view(&saved) })))
}

/// Style scores from the five questions: (style, points), best first.
pub fn score_answers(pack: &Pack, answers: &HashMap<String, usize>) -> Vec<(String, i64)> {
    let mut scores: HashMap<String, i64> = pack.styles.iter().map(|s| (s.id.clone(), 0)).collect();
    for q in &pack.questions {
        if let Some(option) = answers.get(&q.id).and_then(|i| q.options.get(*i)) {
            for (style, points) in &option.scores {
                *scores.entry(style.clone()).or_default() += points;
            }
        }
    }
    let mut out: Vec<(String, i64)> = scores.into_iter().collect();
    // Ties keep the pack's order, so results are stable.
    out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| {
        let pos = |id: &str| pack.styles.iter().position(|s| s.id == id).unwrap_or(usize::MAX);
        pos(&a.0).cmp(&pos(&b.0))
    }));
    out
}

/// The main style and, when it scores close enough, a secondary one.
pub fn pick_styles(scores: &[(String, i64)]) -> (String, Option<String>) {
    let primary = scores.first().map(|s| s.0.clone()).unwrap_or_default();
    let top = scores.first().map(|s| s.1).unwrap_or(0);
    let secondary = scores.get(1).filter(|s| top > 0 && s.1 * 10 >= top * 6).map(|s| s.0.clone());
    (primary, secondary)
}

const PROFILE_PROMPT: &str = "\
You build the channel profile of a Vietnamese small business that makes short vertical videos \
(TikTok, Facebook Reels, YouTube Shorts). The profile tells later AI steps who presents the channel, \
how they talk and film, and what the content rests on. It must sound like this real person, not \
like a marketing template.

Rules:
- Write every value in natural Vietnamese, short and concrete, as the owner would recognise \
themself. No markdown.
- Use only facts found in the sources (Page description, knowledge, posts, the owner's own words). \
Never invent years of experience, numbers of students or customers, awards, certificates, prices \
or results. Leave a field as an empty string when the sources say nothing about it.
- Base voice, structure and visual on the chosen styles, adjusted to what the sources show about \
the person. words_use: 3-8 expressions that fit them (taken from their posts when available). \
words_avoid: words and claims to stay away from, including what the industry forbids.
- pillars: 3-6 pillars from the industry list, shares in percent adding up to exactly 100, each \
5-60, matching the channel stage mix unless the sources clearly call for something else; the \
description says what this channel's videos in that pillar are about.
- rules.must and rules.never: a few concrete rules for every script (e.g. always end by inviting \
viewers to message the Page; never promise a pass). Include the industry's legal limits.
- warmth and humor are 1-5.";

#[derive(Deserialize)]
struct SuggestRequest {
    answers: HashMap<String, usize>,
    #[serde(default)]
    about: String,
}

/// Page facts for prompts: name, description, numbers, best posts.
async fn page_text(state: &AppState, tenant_id: Uuid, p: &Profile, limit: i64) -> Result<String, AppError> {
    let auto = &p.channel["auto"];
    let mut out = String::new();
    if !text(&auto["page_name"]).is_empty() {
        out.push_str(&format!(
            "## Facebook Page\n\nName: {}\nCategory: {}\nDescription: {}\nFollowers: {}\n",
            text(&auto["page_name"]),
            text(&auto["category"]),
            text(&auto["about"]),
            auto["followers"]
        ));
    }
    let posts = top_posts(state, tenant_id, limit, &[]).await?;
    if !posts.is_empty() {
        out.push_str("\n### Posts (best first)\n");
        out.push_str(&posts_text(&posts));
    }
    Ok(out)
}

#[derive(sqlx::FromRow, Serialize, Clone)]
pub struct Post {
    pub post_id: String,
    pub video_id: Option<String>,
    pub created_time: DateTime<Utc>,
    pub message: String,
    pub permalink: String,
    pub status_type: String,
    pub is_reel: bool,
    pub length_seconds: Option<f32>,
    pub views: Option<i32>,
    pub viewers: Option<i32>,
    pub avg_watch_seconds: Option<f32>,
    pub replays: Option<i32>,
    pub clicks: Option<i32>,
    pub reactions: i32,
    pub comments: i32,
    pub shares: i32,
    pub item_id: Option<Uuid>,
    pub fetched_at: DateTime<Utc>,
}

const POST_COLUMNS: &str = "post_id, video_id, created_time, message, permalink, status_type, is_reel, length_seconds, views, viewers, \
     avg_watch_seconds, replays, clicks, reactions, comments, shares, item_id, fetched_at";

/// Posts with text, ranked by engagement (or the ones asked for).
async fn top_posts(state: &AppState, tenant_id: Uuid, limit: i64, ids: &[String]) -> Result<Vec<Post>, AppError> {
    Ok(sqlx::query_as::<_, Post>(&format!(
        "SELECT {POST_COLUMNS} FROM channel_posts
         WHERE tenant_id = $1 AND length(trim(message)) > 0 AND (cardinality($2::text[]) = 0 OR post_id = ANY($2))
         ORDER BY (reactions + comments * 2 + shares * 3 + COALESCE(views, 0) / 50.0) DESC, created_time DESC
         LIMIT $3"
    ))
    .bind(tenant_id)
    .bind(ids)
    .bind(limit)
    .fetch_all(&state.db)
    .await?)
}

fn posts_text(posts: &[Post]) -> String {
    let mut out = String::new();
    for (i, p) in posts.iter().enumerate() {
        let kind = if p.is_reel { "reel" } else if p.video_id.is_some() { "video" } else { "post" };
        let mut stats = format!("{} reactions, {} comments, {} shares", p.reactions, p.comments, p.shares);
        if let Some(v) = p.views {
            stats.push_str(&format!(", {v} views"));
        }
        if let Some(w) = p.avg_watch_seconds {
            stats.push_str(&format!(", average watch {w:.1}s"));
        }
        if let Some(l) = p.length_seconds {
            stats.push_str(&format!(", length {l:.0}s"));
        }
        out.push_str(&format!(
            "{}. [{} {}] ({})\n{}\n\n",
            i + 1,
            kind,
            p.created_time.with_timezone(&content::vn()).format("%d/%m/%Y"),
            stats,
            p.message.chars().take(1500).collect::<String>()
        ));
    }
    out
}

/// "Answer 5 questions": code picks the styles, the model fills in the profile.
async fn suggest(State(state): State<AppState>, user: User, Json(body): Json<SuggestRequest>) -> Result<Json<Value>, AppError> {
    ai::allow(&state, user.tenant_id)?;
    let mut p = ensure(&state, user.tenant_id).await?;
    let pack = p.pack();
    if body.answers.len() < pack.questions.len() {
        return Err(bad("Bạn trả lời đủ 5 câu nhé."));
    }
    let scores = score_answers(pack, &body.answers);
    let (primary, secondary) = pick_styles(&scores);
    let mut answers_text = String::new();
    for q in &pack.questions {
        if let Some(o) = body.answers.get(&q.id).and_then(|i| q.options.get(*i)) {
            answers_text.push_str(&format!("- {} {}\n", q.text, o.label));
        }
    }
    refresh_stage(&state, user.tenant_id, &mut p, false).await?;
    let stage = p.stage.clone().unwrap_or_else(|| "foundation".into());
    let knowledge = content::knowledge(&state, p.notebook_id).await?;
    let page = page_text(&state, user.tenant_id, &p, 5).await?;
    let (shop,): (String,) = sqlx::query_as("SELECT name FROM tenants WHERE id = $1").bind(user.tenant_id).fetch_one(&state.db).await?;
    let mix = pack.stage(&stage).map(|s| s.mix.iter().map(|m| format!("{} {}%", m.key, m.share)).collect::<Vec<_>>().join(", ")).unwrap_or_default();
    let system = vec![
        ai::cached(format!("{PROFILE_PROMPT}\n\n{}", pack_text(pack, false, &[primary.as_str(), secondary.as_deref().unwrap_or("")]))),
        ai::plain(format!("{knowledge}\n\n{page}")),
    ];
    let user_text = format!(
        "Shop: {shop}\nChosen main style: {primary}\nChosen secondary style: {}\nChannel stage: {stage} (pillar mix for this stage: {mix})\n\n\
The owner's answers:\n{answers_text}\nWhat the owner says about themself: {}\n\nWrite the profile.",
        secondary.clone().unwrap_or_else(|| "none".into()),
        if body.about.trim().is_empty() { "(nothing)" } else { body.about.trim() }
    );
    let ask = Ask { max_tokens: 8000, ..Ask::new("profile", Tier::Main, system, user_text, profile_schema(pack)) };
    let value = ai::json(&state, Some(user.tenant_id), ask, check_ai_profile).await?;
    let refs = p.profile.get("references").cloned();
    p.profile = finish_profile(pack, value, Some(json!({ "source": "questions", "scores": scores.iter().take(4).map(|(s, n)| json!({ "style": s, "points": n })).collect::<Vec<_>>() })));
    keep_references(&mut p.profile, refs);
    p.primary_style = primary;
    p.secondary_style = secondary;
    p.status = "draft".into();
    let saved = save(&state, user.tenant_id, &p, Some(user.id), "Tạo từ 5 câu hỏi").await?;
    Ok(Json(json!({ "profile": saved, "stage": stage_view(&saved), "scores": scores })))
}

#[derive(Deserialize)]
struct AnalyzeRequest {
    #[serde(default)]
    texts: Vec<String>,
    #[serde(default)]
    post_ids: Vec<String>,
    #[serde(default)]
    about: String,
}

fn analysis_schema(pack: &Pack) -> Value {
    let styles: Vec<&str> = pack.styles.iter().map(|s| s.id.as_str()).collect();
    let mut secondary = styles.clone();
    secondary.push("none");
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["primary_style", "secondary_style", "style_reason", "findings", "profile"],
        "properties": {
            "primary_style": { "type": "string", "enum": styles },
            "secondary_style": { "type": "string", "enum": secondary },
            "style_reason": { "type": "string" },
            "findings": {
                "type": "object",
                "additionalProperties": false,
                "required": ["voice", "hooks", "structure", "topics", "strengths", "gaps"],
                "properties": {
                    "voice": { "type": "string" },
                    "hooks": string_list(),
                    "structure": { "type": "string" },
                    "topics": string_list(),
                    "strengths": string_list(),
                    "gaps": string_list()
                }
            },
            "profile": profile_schema(pack)
        }
    })
}

const ANALYZE_PROMPT: &str = "\
First analyse the existing content: how the person writes and talks (pronouns, warmth, typical \
words), how the posts open (hooks, quote them), how they are built, which topics they cover, what \
works best by the numbers given (reactions, comments, shares, views, watch time) and what is \
missing for a short-video channel. findings are short Vietnamese sentences for the owner; strengths \
and gaps cite concrete posts or numbers. Then pick the main style (and a secondary one, or \"none\") \
from the library that is closest to how this person already is, explain why in one or two \
sentences (style_reason), and write the profile from that analysis.";

/// "Analyse my content": reads the best Page posts (or pasted texts) and drafts the profile.
async fn analyze(State(state): State<AppState>, user: User, Json(body): Json<AnalyzeRequest>) -> Result<Json<Value>, AppError> {
    ai::allow(&state, user.tenant_id)?;
    let mut p = ensure(&state, user.tenant_id).await?;
    let texts: Vec<String> = body.texts.iter().map(|t| ai::clip(t, 3000)).filter(|t| !t.is_empty()).take(8).collect();
    if texts.is_empty() && p.page_id.is_some() && p.synced_at.is_none_or(|t| t < Utc::now() - Duration::hours(6)) {
        if let Err(e) = sync(&state, user.tenant_id).await {
            tracing::warn!(error = ?e, "sync before analysis failed");
        }
        p = ensure(&state, user.tenant_id).await?;
    }
    let posts = if texts.is_empty() { top_posts(&state, user.tenant_id, 8, &body.post_ids).await? } else { Vec::new() };
    if texts.is_empty() && posts.len() < 2 {
        return Err(bad("Chưa có đủ bài để phân tích. Bạn nối Fanpage, hoặc dán 3-5 bài cũ (caption, lời thoại) vào ô bên dưới nhé."));
    }
    let pack = p.pack();
    refresh_stage(&state, user.tenant_id, &mut p, false).await?;
    let stage = p.stage.clone().unwrap_or_else(|| "foundation".into());
    let mix = pack.stage(&stage).map(|s| s.mix.iter().map(|m| format!("{} {}%", m.key, m.share)).collect::<Vec<_>>().join(", ")).unwrap_or_default();
    let knowledge = content::knowledge(&state, p.notebook_id).await?;
    let (shop,): (String,) = sqlx::query_as("SELECT name FROM tenants WHERE id = $1").bind(user.tenant_id).fetch_one(&state.db).await?;
    let auto = &p.channel["auto"];
    let mut material = String::new();
    if !text(&auto["page_name"]).is_empty() {
        material.push_str(&format!(
            "Facebook Page: {} ({}). Description: {}. Followers: {}. Last 28 days: {} media views, {} engagements.\n\n",
            text(&auto["page_name"]),
            text(&auto["category"]),
            text(&auto["about"]),
            auto["followers"],
            auto["media_views_28d"],
            auto["engagements_28d"]
        ));
    }
    if texts.is_empty() {
        material.push_str(&format!("Posts from the Page, best first:\n\n{}", posts_text(&posts)));
    } else {
        material.push_str("Old content pasted by the owner:\n\n");
        for (i, t) in texts.iter().enumerate() {
            material.push_str(&format!("{}. {}\n\n", i + 1, t));
        }
    }
    let system = vec![ai::cached(format!("{PROFILE_PROMPT}\n\n{ANALYZE_PROMPT}\n\n{}", pack_text(pack, true, &[]))), ai::plain(knowledge)];
    let user_text = format!(
        "Shop: {shop}\nChannel stage: {stage} (pillar mix for this stage: {mix})\nWhat the owner says about themself: {}\n\n{material}",
        if body.about.trim().is_empty() { "(nothing)" } else { body.about.trim() }
    );
    let ask = Ask { max_tokens: 12000, ..Ask::new("profile", Tier::Main, system, user_text, analysis_schema(pack)) };
    let value = ai::json(&state, Some(user.tenant_id), ask, |v| check_ai_profile(&v["profile"])).await?;
    let primary = text(&value["primary_style"]).to_string();
    let secondary = Some(text(&value["secondary_style"]).to_string()).filter(|s| s != "none" && !s.is_empty() && *s != primary);
    let findings = json!({
        "source": if texts.is_empty() { "facebook" } else { "texts" },
        "posts": posts.iter().map(|p| &p.post_id).collect::<Vec<_>>(),
        "style_reason": value["style_reason"],
        "findings": value["findings"],
        "at": Utc::now(),
    });
    let refs = p.profile.get("references").cloned();
    p.profile = finish_profile(pack, value["profile"].clone(), Some(findings));
    keep_references(&mut p.profile, refs);
    p.primary_style = primary;
    p.secondary_style = secondary;
    p.status = "draft".into();
    let saved = save(&state, user.tenant_id, &p, Some(user.id), if texts.is_empty() { "Phân tích Fanpage" } else { "Phân tích bài cũ" }).await?;
    Ok(Json(json!({ "profile": saved, "stage": stage_view(&saved) })))
}

#[derive(Deserialize)]
struct ProfilePatch {
    profile: Option<Value>,
    primary_style: Option<String>,
    #[serde(default, deserialize_with = "present")]
    secondary_style: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    notebook_id: Option<Option<Uuid>>,
    #[serde(default, deserialize_with = "present")]
    page_id: Option<Option<String>>,
    industry: Option<String>,
    examples: Option<Vec<Uuid>>,
    note: Option<String>,
}

async fn update_profile(State(state): State<AppState>, user: User, Json(body): Json<ProfilePatch>) -> Result<Json<Value>, AppError> {
    let mut p = ensure(&state, user.tenant_id).await?;
    if let Some(industry) = body.industry {
        if !library::exists(&industry) {
            return Err(bad("Ngành không có trong thư viện."));
        }
        p.industry = industry;
    }
    let pack = p.pack();
    if let Some(style) = body.primary_style {
        if pack.style(&style).is_none() {
            return Err(bad("Phong cách không có trong thư viện."));
        }
        p.primary_style = style;
    }
    if let Some(style) = body.secondary_style {
        let style = style.filter(|s| !s.is_empty());
        if style.as_deref().is_some_and(|s| pack.style(s).is_none() || s == p.primary_style) {
            return Err(bad("Phong cách phụ phải khác phong cách chính và có trong thư viện."));
        }
        p.secondary_style = style;
    }
    if let Some(profile) = body.profile {
        let mut profile = check_owner_profile(pack, profile).map_err(bad)?;
        // The analysis notes are written by the system, not edited in the form.
        if profile.get("analysis").is_none() && p.profile.get("analysis").is_some() {
            profile["analysis"] = p.profile["analysis"].clone();
        }
        p.profile = profile;
    }
    if let Some(notebook_id) = body.notebook_id {
        if let Some(id) = notebook_id {
            let found: Option<(Uuid,)> = sqlx::query_as("SELECT id FROM notebooks WHERE id = $1 AND tenant_id = $2")
                .bind(id)
                .bind(user.tenant_id)
                .fetch_optional(&state.db)
                .await?;
            found.ok_or(AppError::NotFound)?;
        }
        p.notebook_id = notebook_id;
    }
    if let Some(page_id) = body.page_id {
        if let Some(id) = &page_id {
            let found: Option<(String,)> = sqlx::query_as("SELECT external_id FROM channels WHERE external_id = $1 AND tenant_id = $2 AND kind = 'messenger'")
                .bind(id)
                .bind(user.tenant_id)
                .fetch_optional(&state.db)
                .await?;
            found.ok_or(AppError::NotFound)?;
        }
        p.page_id = page_id;
    }
    if let Some(examples) = body.examples {
        let mut kept = Vec::new();
        for id in examples.into_iter().take(5) {
            let ok: Option<(Uuid,)> = sqlx::query_as("SELECT id FROM content_items WHERE id = $1 AND tenant_id = $2")
                .bind(id)
                .bind(user.tenant_id)
                .fetch_optional(&state.db)
                .await?;
            if ok.is_some() && !kept.contains(&id) {
                kept.push(id);
            }
        }
        p.examples = kept;
    }
    if !p.started() {
        return Err(bad("Bạn chọn một phong cách trước nhé."));
    }
    let note = body.note.map(|n| ai::clip(&n, 200)).unwrap_or_else(|| "Sửa hồ sơ".into());
    let saved = save(&state, user.tenant_id, &p, Some(user.id), &note).await?;
    Ok(Json(json!({ "profile": saved, "stage": stage_view(&saved) })))
}

const SECTIONS: [(&str, &str); 7] = [
    ("character", "the presenter"),
    ("positioning", "positioning and audience"),
    ("voice", "voice"),
    ("structure", "video structure"),
    ("visual", "look: filming, editing, subtitles, colours"),
    ("pillars", "content pillars and their shares"),
    ("rules", "the owner's own rules"),
];

const SECTION_PROMPT: &str = "\
Now rewrite only one part of this existing profile, named below, and return just that part. Keep \
what is already specific and right; sharpen what is vague or generic; fix what the sources \
contradict; fill empty fields only from the sources, otherwise leave them empty. What the owner \
wrote in the current profile counts as a fact about them: keep it unless their request says \
otherwise. Follow the owner's request when there is one, within the rules above. note: one short \
Vietnamese sentence telling the owner what you changed and why (or that it already fits); call the \
owner \"bạn\" and yourself \"mình\".";

#[derive(Deserialize)]
struct SectionRequest {
    section: String,
    #[serde(default)]
    instruction: String,
    /// The profile as the owner currently has it on screen, unsaved edits included.
    #[serde(default)]
    profile: Option<Value>,
}

/// "AI gợi ý" on one part of the profile. Nothing is saved: the owner reviews it in the form.
async fn suggest_section(State(state): State<AppState>, user: User, Json(body): Json<SectionRequest>) -> Result<Json<Value>, AppError> {
    let (section, label) = SECTIONS.iter().copied().find(|(k, _)| *k == body.section).ok_or_else(|| bad("Phần hồ sơ không hợp lệ."))?;
    ai::allow(&state, user.tenant_id)?;
    let mut p = require(&state, user.tenant_id).await?;
    if let Some(current) = body.profile.filter(|v| v.is_object() && v.to_string().len() <= MAX_PROFILE_BYTES) {
        p.profile = current;
    }
    let pack = p.pack();
    let knowledge = content::knowledge(&state, p.notebook_id).await?;
    let page = page_text(&state, user.tenant_id, &p, 6).await?;
    let mut analysis = String::new();
    if let Some(a) = p.profile.get("analysis").filter(|a| a.is_object()) {
        analysis = format!("\nWhat an earlier analysis of their posts found: {}\n", ai::clip(&a["findings"].to_string(), 2500));
    }
    let schema = json!({
        "type": "object", "additionalProperties": false, "required": ["value", "note"],
        "properties": { "value": profile_schema(pack)["properties"][section].clone(), "note": { "type": "string" } }
    });
    let system = vec![
        ai::cached(format!("{PROFILE_PROMPT}\n\n{}", pack_text(pack, false, &[p.primary_style.as_str(), p.secondary_style.as_deref().unwrap_or("")]))),
        ai::plain(format!("{knowledge}\n\n{page}")),
    ];
    let instruction = ai::clip(body.instruction.trim(), 600);
    let user_text = format!(
        "{}{analysis}\nPart to rewrite: {section} ({label})\nIts current value: {}\nThe owner's request: {}\n\n{SECTION_PROMPT}",
        profile_text(&p),
        p.profile[section],
        if instruction.is_empty() { "(none: just make it fit this person better)" } else { instruction.as_str() }
    );
    let ask = Ask { max_tokens: 4000, timeout: 120, ..Ask::new("profile", Tier::Main, system, user_text, schema) };
    let value = ai::json(&state, Some(user.tenant_id), ask, |v| match section {
        "pillars" => check_ai_profile(&json!({ "pillars": v["value"], "voice": { "warmth": 3, "humor": 3 } })),
        "voice" => check_ai_profile(&json!({ "pillars": [{ "key": "a", "share": 50 }, { "key": "b", "share": 25 }, { "key": "c", "share": 25 }], "voice": v["value"] })),
        _ => Ok(()),
    })
    .await?;
    let mut out = value["value"].clone();
    if let Some(list) = out.as_array_mut() {
        for x in list.iter_mut() {
            x["name"] = json!(pack.pillar_name(text(&x["key"])));
        }
    }
    Ok(Json(json!({ "section": section, "value": out, "note": value["note"] })))
}

#[derive(Deserialize)]
struct ReferenceRequest {
    topic: String,
}

const REFERENCE_PROMPT: &str = "\
You help a Vietnamese small business owner choose reference formulas for their short videos. From \
the template list, pick the one or two that best fit the owner's topic, their channel profile and \
its stage. Prefer templates whose pillar is in the profile. For each pick, reason: one or two short Vietnamese sentences tied to the topic (which \
viewers it serves and why this formula suits it). Only use ids from the list. These are formulas \
written by Halocom, not real videos: never mention view counts, channels or \
results. note: one short Vietnamese sentence on how to start (e.g. which angle first), or empty. \
Call the owner \"bạn\" and yourself \"mình\".";

/// "Học tham khảo" with the small library: AI picks up to two Halocom templates for a topic.
/// Plans take only these; the shop's own templates are offered per script.
async fn suggest_templates(State(state): State<AppState>, user: User, Json(body): Json<ReferenceRequest>) -> Result<Json<Value>, AppError> {
    let topic = ai::clip(body.topic.trim(), 300);
    if topic.is_empty() {
        return Err(bad("Bạn nhập chủ đề muốn làm nhé."));
    }
    ai::allow(&state, user.tenant_id)?;
    let p = require(&state, user.tenant_id).await?;
    let pack = p.pack();
    let mut ids: Vec<String> = Vec::new();
    let mut list = String::new();
    for t in &pack.templates {
        ids.push(t.id.clone());
        list.push_str(&format!(
            "- id {}: {} (Halocom) | pillar {} | goal {} | {} | difficulty {}/3 | hook: {} | angle: {} | outline: {}\n",
            t.id, t.name, pack.pillar_name(&t.pillar), t.goal, t.format, t.difficulty, t.hook_pattern, t.angle, t.outline.join(" > ")
        ));
    }
    let schema = json!({
        "type": "object", "additionalProperties": false, "required": ["picks", "note"],
        "properties": {
            "picks": { "type": "array", "items": {
                "type": "object", "additionalProperties": false, "required": ["id", "reason"],
                "properties": { "id": { "type": "string", "enum": ids }, "reason": { "type": "string" } }
            } },
            "note": { "type": "string" }
        }
    });
    let user_text = format!("{}\n## Templates\n{list}\nThe owner's topic: {topic}", profile_text(&p));
    let ask = Ask { max_tokens: 2000, timeout: 90, ..Ask::new("refs", Tier::Fast, vec![ai::cached(REFERENCE_PROMPT)], user_text, schema) };
    let value = ai::json(&state, Some(user.tenant_id), ask, |v| {
        let picks: Vec<&str> = v["picks"].as_array().into_iter().flatten().filter_map(|x| x["id"].as_str()).collect();
        if picks.is_empty() || picks.len() > 2 {
            return Err(format!("pick 1 or 2 templates (picked {})", picks.len()));
        }
        if picks.len() == 2 && picks[0] == picks[1] {
            return Err("the two picks must differ".into());
        }
        Ok(())
    })
    .await?;
    Ok(Json(value))
}

async fn confirm(State(state): State<AppState>, user: User) -> Result<Json<Value>, AppError> {
    let mut p = require(&state, user.tenant_id).await?;
    let sum: i64 = p.profile["pillars"].as_array().into_iter().flatten().filter_map(|x| x["share"].as_i64()).sum();
    if sum != 100 {
        return Err(bad("Tổng tỷ lệ các trụ cột phải bằng 100% trước khi xác nhận."));
    }
    p.status = "confirmed".into();
    let saved = save(&state, user.tenant_id, &p, Some(user.id), "Xác nhận hồ sơ").await?;
    Ok(Json(json!({ "profile": saved, "stage": stage_view(&saved) })))
}

#[derive(Deserialize)]
struct ChannelUpdate {
    #[serde(default)]
    platforms: Vec<String>,
    followers: Option<f64>,
    avg_views: Option<f64>,
    posts_per_week: Option<f64>,
    inbox_per_month: Option<f64>,
    capacity_per_week: Option<i64>,
    #[serde(default)]
    goal_3m: String,
    #[serde(default)]
    lead_sources: String,
}

/// The owner's channel numbers and goal; the stage is recomputed and explained.
async fn update_channel(State(state): State<AppState>, user: User, Json(body): Json<ChannelUpdate>) -> Result<Json<Value>, AppError> {
    ai::allow(&state, user.tenant_id)?;
    let mut p = ensure(&state, user.tenant_id).await?;
    let platforms: Vec<String> = body.platforms.iter().map(|s| s.trim().to_lowercase()).filter(|s| content::PLATFORMS.contains(&s.as_str())).collect();
    let non_negative = |v: Option<f64>| v.filter(|n| n.is_finite() && *n >= 0.0);
    if body.capacity_per_week.is_some_and(|c| !(1..=14).contains(&c)) {
        return Err(bad("Số video quay được mỗi tuần từ 1 đến 14."));
    }
    p.channel["platforms"] = json!(platforms);
    p.channel["followers"] = json!(non_negative(body.followers));
    p.channel["avg_views"] = json!(non_negative(body.avg_views));
    p.channel["posts_per_week"] = json!(non_negative(body.posts_per_week));
    p.channel["inbox_per_month"] = json!(non_negative(body.inbox_per_month));
    p.channel["capacity_per_week"] = json!(body.capacity_per_week);
    p.channel["goal_3m"] = json!(ai::clip(&body.goal_3m, 500));
    p.channel["lead_sources"] = json!(ai::clip(&body.lead_sources, 300));
    p.channel["updated_at"] = json!(Utc::now());
    refresh_stage(&state, user.tenant_id, &mut p, true).await?;
    save_channel(&state, &p).await?;
    Ok(Json(json!({ "profile": p, "stage": stage_view(&p) })))
}

async fn versions(State(state): State<AppState>, user: User) -> Result<Json<Value>, AppError> {
    let rows: Vec<(i32, String, Option<String>, DateTime<Utc>)> = sqlx::query_as(
        "SELECT v.version, v.note, u.username, v.created_at FROM brand_profile_versions v
         JOIN brand_profiles p ON p.id = v.profile_id
         LEFT JOIN users u ON u.id = v.changed_by
         WHERE p.tenant_id = $1 ORDER BY v.version DESC LIMIT 50",
    )
    .bind(user.tenant_id)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(json!(rows
        .into_iter()
        .map(|(version, note, by, at)| json!({ "version": version, "note": note, "by": by, "created_at": at }))
        .collect::<Vec<_>>())))
}

async fn restore(State(state): State<AppState>, user: User, Path(version): Path<i32>) -> Result<Json<Value>, AppError> {
    let mut p = ensure(&state, user.tenant_id).await?;
    let snap: Option<(Value,)> = sqlx::query_as("SELECT snapshot FROM brand_profile_versions WHERE profile_id = $1 AND version = $2")
        .bind(p.id)
        .bind(version)
        .fetch_optional(&state.db)
        .await?;
    let (snap,) = snap.ok_or(AppError::NotFound)?;
    if let Some(industry) = snap["industry"].as_str().filter(|i| library::exists(i)) {
        p.industry = industry.into();
    }
    p.primary_style = text(&snap["primary_style"]).to_string();
    p.secondary_style = snap["secondary_style"].as_str().map(String::from);
    p.profile = snap["profile"].clone();
    p.learned = if snap["learned"].is_array() { snap["learned"].clone() } else { json!([]) };
    p.status = "draft".into();
    let saved = save(&state, user.tenant_id, &p, Some(user.id), &format!("Khôi phục phiên bản {version}")).await?;
    Ok(Json(json!({ "profile": saved, "stage": stage_view(&saved) })))
}

#[derive(Deserialize)]
struct LearnedUpdate {
    learned: Vec<LearnedEntry>,
}

#[derive(Deserialize)]
struct LearnedEntry {
    id: Option<String>,
    text: String,
}

/// The owner edits or deletes what the AI learned.
async fn save_learned(State(state): State<AppState>, user: User, Json(body): Json<LearnedUpdate>) -> Result<Json<Value>, AppError> {
    let mut p = require(&state, user.tenant_id).await?;
    let old = p.learned.as_array().cloned().unwrap_or_default();
    let list: Vec<Value> = body
        .learned
        .into_iter()
        .map(|e| (e.id, ai::clip(&e.text, 300)))
        .filter(|(_, t)| !t.is_empty())
        .take(20)
        .map(|(id, t)| {
            let id = id.filter(|i| !i.is_empty()).unwrap_or_else(|| Uuid::new_v4().to_string());
            let created = old.iter().find(|o| o["id"] == id.as_str()).map(|o| o["created_at"].clone()).unwrap_or(json!(Utc::now()));
            json!({ "id": id, "text": t, "created_at": created })
        })
        .collect();
    p.learned = json!(list);
    let saved = save(&state, user.tenant_id, &p, Some(user.id), "Sửa điều AI đã học").await?;
    Ok(Json(json!({ "profile": saved })))
}

/// Adds or removes one owner rule (from the assistant chat).
pub async fn change_rule(state: &AppState, user: &User, list: &str, rule: &str, add: bool) -> Result<(), AppError> {
    let mut p = require(state, user.tenant_id).await?;
    if !p.profile["rules"].is_object() {
        p.profile["rules"] = json!({ "must": [], "never": [] });
    }
    let mut rules: Vec<String> = ai::strings(&p.profile["rules"][list], 30, 300);
    let wanted = library::fold(rule);
    if add {
        if rules.iter().any(|r| library::fold(r) == wanted) {
            return Ok(());
        }
        if rules.len() >= 20 {
            return Err(bad("Danh sách quy tắc đã đủ 20 dòng; bỏ bớt trong hồ sơ kênh trước nhé."));
        }
        rules.push(ai::clip(rule, 300));
    } else {
        let before = rules.len();
        rules.retain(|r| library::fold(r) != wanted && !library::fold(r).contains(&wanted));
        if rules.len() == before {
            return Err(bad("Không thấy quy tắc này trong hồ sơ."));
        }
    }
    p.profile["rules"][list] = json!(rules);
    save(state, user.tenant_id, &p, Some(user.id), if add { "Trợ lý thêm quy tắc" } else { "Trợ lý bỏ quy tắc" }).await?;
    Ok(())
}

/// Keeps an approved script as one of the (at most five) examples for the AI.
pub async fn add_example(state: &AppState, tenant_id: Uuid, item_id: Uuid) -> Result<(), AppError> {
    let Some(p) = load(state, tenant_id).await? else { return Ok(()) };
    let mut examples: Vec<Uuid> = p.examples.into_iter().filter(|e| *e != item_id).collect();
    examples.push(item_id);
    while examples.len() > 5 {
        examples.remove(0);
    }
    sqlx::query("UPDATE brand_profiles SET examples = $2, updated_at = now() WHERE id = $1").bind(p.id).bind(&examples).execute(&state.db).await?;
    Ok(())
}

// ---------- learning from edits ----------

/// A short description of what changed between two scripts.
pub fn script_diff(before: &Value, after: &Value) -> String {
    let mut out = Vec::new();
    for key in ["hook", "cta", "caption"] {
        let (a, b) = (text(&before[key]), text(&after[key]));
        if a != b {
            out.push(format!("{key}: \"{a}\" -> \"{b}\""));
        }
    }
    let sa = before["scenes"].as_array().cloned().unwrap_or_default();
    let sb = after["scenes"].as_array().cloned().unwrap_or_default();
    if sa.len() != sb.len() {
        out.push(format!("scenes: {} -> {}", sa.len(), sb.len()));
    }
    for i in 0..sa.len().max(sb.len()) {
        let line = |s: &Vec<Value>| s.get(i).map(|x| text(&x["line"]).to_string()).unwrap_or_default();
        let (a, b) = (line(&sa), line(&sb));
        if a != b {
            out.push(format!("scene {} line: \"{a}\" -> \"{b}\"", i + 1));
        }
    }
    let (da, db) = (before["duration_seconds"].as_i64(), after["duration_seconds"].as_i64());
    if da != db {
        out.push(format!("duration: {da:?} -> {db:?}"));
    }
    let joined = out.join("\n");
    joined.chars().take(1500).collect()
}

const LEARN_PROMPT: &str = "\
You keep a short list of what a Vietnamese shop owner wants in their video scripts, learned from \
how they edit or instruct the AI. Read the current list and the new edits. Return the full updated \
list: keep items that still hold, merge duplicates, drop items the new edits contradict, and add \
new lessons only when an edit shows a clear, reusable preference (not a one-off fact about one \
video). Each item is one short, concrete Vietnamese sentence that a script writer can follow, e.g. \
\"Thầy luôn bỏ phần nói giá ở cảnh mở đầu\" or \"Thầy thích hook dạng câu hỏi ngắn\". At most 12 \
items. If nothing new can be learned, return the current list unchanged.";

/// Turns unlearned edits into lessons. Returns whether anything ran.
pub async fn learn(state: &AppState, tenant_id: Uuid, min_edits: i64) -> Result<bool, AppError> {
    let Some(mut p) = load(state, tenant_id).await?.filter(|p| p.started()) else { return Ok(false) };
    let rows: Vec<(i64, String, String, Value, Value, String)> = sqlx::query_as(
        "SELECT r.id, r.kind, r.instruction, r.before, r.after, i.title FROM script_revisions r
         JOIN content_items i ON i.id = r.item_id
         WHERE r.tenant_id = $1 AND r.learned_at IS NULL AND r.kind <> 'generate'
         ORDER BY r.id LIMIT 30",
    )
    .bind(tenant_id)
    .fetch_all(&state.db)
    .await?;
    if (rows.len() as i64) < min_edits.max(1) {
        // Generated scripts teach nothing; mark them so they stop counting.
        sqlx::query("UPDATE script_revisions SET learned_at = now() WHERE tenant_id = $1 AND learned_at IS NULL AND kind = 'generate'")
            .bind(tenant_id)
            .execute(&state.db)
            .await?;
        return Ok(false);
    }
    let mut edits = String::new();
    for (_, kind, instruction, before, after, title) in &rows {
        let what = match kind.as_str() {
            "owner_edit" => "The owner edited the script by hand",
            "ai_instruction" => "The owner asked the AI to change the script",
            "template_swap" => "The owner switched the template and regenerated",
            _ => "The owner asked for a new version",
        };
        edits.push_str(&format!("- Video \"{title}\": {what}."));
        if !instruction.trim().is_empty() {
            edits.push_str(&format!(" Instruction: \"{}\".", instruction.trim()));
        }
        let diff = script_diff(before, after);
        if !diff.is_empty() {
            edits.push_str(&format!("\n  Changes:\n  {}", diff.replace('\n', "\n  ")));
        }
        edits.push('\n');
    }
    let current: Vec<String> = p.learned.as_array().into_iter().flatten().filter_map(|l| l["text"].as_str().map(String::from)).collect();
    let user_text = format!(
        "Current list:\n{}\n\nNew edits:\n{edits}",
        if current.is_empty() { "(empty)".to_string() } else { current.iter().map(|c| format!("- {c}")).collect::<Vec<_>>().join("\n") }
    );
    let schema = json!({ "type": "object", "additionalProperties": false, "required": ["items"], "properties": { "items": string_list() } });
    let ask = Ask { max_tokens: 3000, timeout: 90, ..Ask::new("learn", Tier::Fast, vec![ai::cached(LEARN_PROMPT)], user_text, schema) };
    let value = ai::json(state, Some(tenant_id), ask, |v| {
        if v["items"].as_array().is_some_and(|a| a.len() > MAX_LEARNED) { Err(format!("at most {MAX_LEARNED} items")) } else { Ok(()) }
    })
    .await?;
    let old = p.learned.as_array().cloned().unwrap_or_default();
    let list: Vec<Value> = ai::strings(&value["items"], MAX_LEARNED, 300)
        .into_iter()
        .map(|t| match old.iter().find(|o| o["text"] == t.as_str()) {
            Some(o) => o.clone(),
            None => json!({ "id": Uuid::new_v4().to_string(), "text": t, "created_at": Utc::now() }),
        })
        .collect();
    let ids: Vec<i64> = rows.iter().map(|r| r.0).collect();
    sqlx::query("UPDATE script_revisions SET learned_at = now() WHERE tenant_id = $1 AND (id = ANY($2) OR kind = 'generate') AND learned_at IS NULL")
        .bind(tenant_id)
        .bind(&ids)
        .execute(&state.db)
        .await?;
    if json!(list) != p.learned {
        p.learned = json!(list);
        save(state, tenant_id, &p, None, &format!("AI học từ {} lần sửa", rows.len())).await?;
    }
    Ok(true)
}

async fn learn_now(State(state): State<AppState>, user: User) -> Result<Json<Value>, AppError> {
    ai::allow(&state, user.tenant_id)?;
    let ran = learn(&state, user.tenant_id, 1).await?;
    let p = load(&state, user.tenant_id).await?;
    Ok(Json(json!({ "ran": ran, "profile": p })))
}

// ---------- Facebook Page ----------

fn graph_base(state: &AppState) -> String {
    let base = state.cfg.fb_graph_url.trim_end_matches('/');
    let versioned = base.rsplit('/').next().is_some_and(|s| s.len() > 1 && s.starts_with('v') && s[1..2].chars().all(|c| c.is_ascii_digit()));
    if versioned { base.to_string() } else { format!("{base}/v23.0") }
}

struct GraphError {
    code: i64,
    message: String,
}

async fn graph(state: &AppState, path: &str, query: &[(&str, &str)], token: &str) -> Result<Value, GraphError> {
    let url = if path.starts_with("https://") { path.to_string() } else { format!("{}/{path}", graph_base(state)) };
    let mut request = state.http.get(&url).timeout(StdDuration::from_secs(20));
    if !path.starts_with("https://") {
        request = request.query(query).query(&[("access_token", token)]);
    }
    let resp = request.send().await.map_err(|e| GraphError { code: 0, message: format!("network: {e}") })?;
    let status = resp.status();
    let body: Value = resp.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        let code = body["error"]["code"].as_i64().unwrap_or(0);
        let message = text(&body["error"]["message"]).to_string();
        tracing::warn!(%status, code, %message, path = %path.split('?').next().unwrap_or(""), "Graph API error");
        return Err(GraphError { code, message });
    }
    Ok(body)
}

/// Lifetime value of each metric in an insights answer.
fn insight_values(body: &Value) -> HashMap<String, Value> {
    body["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let name = m["name"].as_str()?.to_string();
            let value = m["values"].as_array().and_then(|v| v.last()).map(|v| v["value"].clone()).unwrap_or(Value::Null);
            Some((name, value))
        })
        .collect()
}

fn as_i32(v: Option<&Value>) -> Option<i32> {
    v.and_then(|v| v.as_i64()).map(|n| n.clamp(0, i32::MAX as i64) as i32)
}

#[derive(Default)]
struct Row {
    post_id: String,
    video_id: Option<String>,
    created_time: Option<DateTime<Utc>>,
    message: String,
    permalink: String,
    status_type: String,
    is_reel: bool,
    length_seconds: Option<f32>,
    views: Option<i32>,
    viewers: Option<i32>,
    avg_watch_seconds: Option<f32>,
    replays: Option<i32>,
    clicks: Option<i32>,
    reactions: i32,
    comments: i32,
    shares: i32,
}

fn parse_time(v: &Value) -> Option<DateTime<Utc>> {
    let s = v.as_str()?;
    DateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%z").ok().map(|t| t.with_timezone(&Utc))
}

/// Reads the Page into `channel_posts`, updates the Page numbers in the
/// profile, links posts to calendar videos and records their results.
pub async fn sync(state: &AppState, tenant_id: Uuid) -> Result<Value, AppError> {
    let mut p = ensure(state, tenant_id).await?;
    let page: Option<(String, String)> = sqlx::query_as(
        "SELECT external_id, access_token FROM channels WHERE tenant_id = $1 AND kind = 'messenger'
         ORDER BY (external_id = $2) DESC, created_at LIMIT 1",
    )
    .bind(tenant_id)
    .bind(p.page_id.clone().unwrap_or_default())
    .fetch_optional(&state.db)
    .await?;
    let Some((page_id, token)) = page else {
        return Err(bad("Shop chưa nối Fanpage. Vào Kênh bán hàng để kết nối Facebook trước nhé."));
    };
    let fail = |e: GraphError| {
        if e.code == 190 {
            "Kết nối Facebook đã hết hạn. Bạn bấm “Kết nối bằng Facebook” lại để tiếp tục lấy số liệu.".to_string()
        } else if e.code == 10 || e.code == 200 || e.message.contains("permission") {
            "Facebook chưa cho đọc bài và số liệu của Trang. Bạn kết nối lại Facebook và cấp đủ quyền nhé.".to_string()
        } else {
            "Không lấy được dữ liệu từ Facebook lúc này. Bạn thử lại sau nhé.".to_string()
        }
    };
    let info = match graph(state, &page_id, &[("fields", "name,about,category,followers_count,fan_count,link,description")], &token).await {
        Ok(v) => v,
        Err(e) => {
            let message = fail(e);
            sqlx::query("UPDATE brand_profiles SET sync_error = $2, synced_at = now() WHERE id = $1").bind(p.id).bind(&message).execute(&state.db).await?;
            return Err(AppError::Upstream(message));
        }
    };
    let since = Utc::now() - Duration::days(180);
    let mut rows: Vec<Row> = Vec::new();
    // Posts, newest first, two pages at most.
    let fields = "id,created_time,message,permalink_url,status_type,attachments{media_type,type,target{id}},shares,\
reactions.summary(true).limit(0),comments.summary(true).limit(0)";
    let mut next: Option<String> = None;
    for page_no in 0..3 {
        let body = match &next {
            None => graph(state, &format!("{page_id}/published_posts"), &[("fields", fields), ("limit", "50")], &token).await,
            Some(url) => graph(state, url, &[], &token).await,
        };
        let body = match body {
            Ok(b) => b,
            Err(e) if page_no == 0 => {
                let message = fail(e);
                sqlx::query("UPDATE brand_profiles SET sync_error = $2, synced_at = now() WHERE id = $1").bind(p.id).bind(&message).execute(&state.db).await?;
                return Err(AppError::Upstream(message));
            }
            Err(_) => break,
        };
        let mut old = false;
        for post in body["data"].as_array().into_iter().flatten() {
            let Some(created) = parse_time(&post["created_time"]) else { continue };
            if created < since {
                old = true;
                continue;
            }
            let attachment = &post["attachments"]["data"][0];
            let is_video = attachment["media_type"] == "video" || text(&attachment["type"]).contains("video");
            rows.push(Row {
                post_id: text(&post["id"]).to_string(),
                video_id: if is_video { attachment["target"]["id"].as_str().map(String::from) } else { None },
                created_time: Some(created),
                message: ai::clip(text(&post["message"]), 5000),
                permalink: text(&post["permalink_url"]).to_string(),
                status_type: text(&post["status_type"]).to_string(),
                is_reel: text(&attachment["type"]).contains("reel"),
                reactions: post["reactions"]["summary"]["total_count"].as_i64().unwrap_or(0) as i32,
                comments: post["comments"]["summary"]["total_count"].as_i64().unwrap_or(0) as i32,
                shares: post["shares"]["count"].as_i64().unwrap_or(0) as i32,
                ..Default::default()
            });
        }
        next = body["paging"]["next"].as_str().map(String::from);
        if old || next.is_none() {
            break;
        }
    }
    // Reels and videos: lengths and views, merged into their posts when listed there.
    let video_fields = "id,description,created_time,length,permalink_url,views,likes.summary(true).limit(0),comments.summary(true).limit(0)";
    let mut videos: Vec<(Value, bool)> = Vec::new();
    for (path, reel) in [("video_reels", true), ("videos", false)] {
        if let Ok(body) = graph(state, &format!("{page_id}/{path}"), &[("fields", video_fields), ("limit", "50")], &token).await {
            for v in body["data"].as_array().into_iter().flatten() {
                if !videos.iter().any(|(x, _)| x["id"] == v["id"]) {
                    videos.push((v.clone(), reel));
                }
            }
        }
    }
    for (v, reel) in videos {
        let vid = text(&v["id"]).to_string();
        let Some(created) = parse_time(&v["created_time"]) else { continue };
        if created < since {
            continue;
        }
        let length = v["length"].as_f64().map(|l| l as f32);
        let views = as_i32(v.get("views"));
        match rows.iter_mut().find(|r| r.video_id.as_deref() == Some(vid.as_str()) || r.post_id.ends_with(&format!("_{vid}"))) {
            Some(r) => {
                r.video_id = Some(vid);
                r.is_reel |= reel;
                r.length_seconds = length;
                r.views = views;
            }
            None => rows.push(Row {
                post_id: vid.clone(),
                video_id: Some(vid),
                created_time: Some(created),
                message: ai::clip(text(&v["description"]), 5000),
                permalink: {
                    let link = text(&v["permalink_url"]);
                    if link.starts_with('/') { format!("https://www.facebook.com{link}") } else { link.to_string() }
                },
                status_type: if reel { "reel".into() } else { "video".into() },
                is_reel: reel,
                length_seconds: length,
                views,
                reactions: v["likes"]["summary"]["total_count"].as_i64().unwrap_or(0) as i32,
                comments: v["comments"]["summary"]["total_count"].as_i64().unwrap_or(0) as i32,
                ..Default::default()
            }),
        }
    }
    // Numbers per post and per video for the last 90 days (needs read_insights).
    let recent = Utc::now() - Duration::days(90);
    let mut insight_calls = 0;
    let mut insights_ok = false;
    for r in rows.iter_mut().filter(|r| r.created_time.is_some_and(|t| t >= recent)) {
        if insight_calls >= 60 {
            break;
        }
        if r.post_id.contains('_') {
            insight_calls += 1;
            if let Ok(body) = graph(state, &format!("{}/insights", r.post_id), &[("metric", "post_media_view,post_total_media_view_unique,post_clicks")], &token).await {
                insights_ok = true;
                let m = insight_values(&body);
                r.views = r.views.or(as_i32(m.get("post_media_view")));
                r.viewers = as_i32(m.get("post_total_media_view_unique"));
                r.clicks = as_i32(m.get("post_clicks"));
            }
        }
        if let Some(vid) = r.video_id.clone() {
            insight_calls += 1;
            let metrics = if r.is_reel { "fb_reels_total_plays,post_video_avg_time_watched,fb_reels_replay_count" } else { "post_video_views,post_video_avg_time_watched" };
            if let Ok(body) = graph(state, &format!("{vid}/video_insights"), &[("metric", metrics)], &token).await {
                insights_ok = true;
                let m = insight_values(&body);
                if let Some(plays) = as_i32(m.get("fb_reels_total_plays")).or(as_i32(m.get("post_video_views"))) {
                    r.views = Some(plays);
                }
                r.avg_watch_seconds = m.get("post_video_avg_time_watched").and_then(|v| v.as_f64()).map(|ms| (ms / 1000.0) as f32);
                r.replays = as_i32(m.get("fb_reels_replay_count"));
            }
        }
    }
    let mut stored = 0;
    for r in &rows {
        let Some(created) = r.created_time else { continue };
        sqlx::query(
            "INSERT INTO channel_posts (tenant_id, page_id, post_id, video_id, created_time, message, permalink, status_type, is_reel,
                    length_seconds, views, viewers, avg_watch_seconds, replays, clicks, reactions, comments, shares, fetched_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, now())
             ON CONFLICT (page_id, post_id) DO UPDATE SET tenant_id = EXCLUDED.tenant_id, video_id = EXCLUDED.video_id,
                    message = EXCLUDED.message, permalink = EXCLUDED.permalink, status_type = EXCLUDED.status_type,
                    is_reel = EXCLUDED.is_reel, length_seconds = COALESCE(EXCLUDED.length_seconds, channel_posts.length_seconds),
                    views = COALESCE(EXCLUDED.views, channel_posts.views), viewers = COALESCE(EXCLUDED.viewers, channel_posts.viewers),
                    avg_watch_seconds = COALESCE(EXCLUDED.avg_watch_seconds, channel_posts.avg_watch_seconds),
                    replays = COALESCE(EXCLUDED.replays, channel_posts.replays), clicks = COALESCE(EXCLUDED.clicks, channel_posts.clicks),
                    reactions = EXCLUDED.reactions, comments = EXCLUDED.comments, shares = EXCLUDED.shares, fetched_at = now()",
        )
        .bind(tenant_id)
        .bind(&page_id)
        .bind(&r.post_id)
        .bind(&r.video_id)
        .bind(created)
        .bind(&r.message)
        .bind(&r.permalink)
        .bind(&r.status_type)
        .bind(r.is_reel)
        .bind(r.length_seconds)
        .bind(r.views)
        .bind(r.viewers)
        .bind(r.avg_watch_seconds)
        .bind(r.replays)
        .bind(r.clicks)
        .bind(r.reactions)
        .bind(r.comments)
        .bind(r.shares)
        .execute(&state.db)
        .await?;
        stored += 1;
    }
    // Page totals for the last 28 days.
    let page_insights = graph(
        state,
        &format!("{page_id}/insights"),
        &[("metric", "page_media_view,page_total_media_view_unique,page_post_engagements"), ("period", "days_28")],
        &token,
    )
    .await
    .map(|b| insight_values(&b))
    .unwrap_or_default();
    // Averages over this Page's stored posts.
    let (posts_28d, video_count, video_views, video_watch, post_views): (i64, i64, Option<f64>, Option<f64>, Option<f64>) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE created_time >= now() - interval '28 days'),
                count(*) FILTER (WHERE video_id IS NOT NULL AND views IS NOT NULL AND created_time >= now() - interval '90 days'),
                avg(views) FILTER (WHERE video_id IS NOT NULL AND created_time >= now() - interval '90 days')::float8,
                avg(avg_watch_seconds) FILTER (WHERE video_id IS NOT NULL AND created_time >= now() - interval '90 days')::float8,
                avg(views) FILTER (WHERE created_time >= now() - interval '90 days')::float8
         FROM channel_posts WHERE tenant_id = $1 AND page_id = $2",
    )
    .bind(tenant_id)
    .bind(&page_id)
    .fetch_one(&state.db)
    .await?;
    let (inbox, leads): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM conversations WHERE tenant_id = $1 AND created_at >= now() - interval '30 days'
                   AND external_id IS NOT NULL AND external_id NOT LIKE 'fbcomment:%'),
                (SELECT count(*) FROM leads WHERE tenant_id = $1 AND created_at >= now() - interval '30 days')",
    )
    .bind(tenant_id)
    .fetch_one(&state.db)
    .await?;
    let followers = info["followers_count"].as_i64().or(info["fan_count"].as_i64());
    let avg_views = if video_count >= 2 { video_views } else { post_views.or(video_views) };
    let round1 = |v: Option<f64>| v.map(|x| (x * 10.0).round() / 10.0);
    p = ensure(state, tenant_id).await?;
    p.channel["auto"] = json!({
        "page_id": page_id,
        "page_name": info["name"],
        "about": ai::clip(&format!("{} {}", text(&info["about"]), text(&info["description"])), 600),
        "category": info["category"],
        "link": info["link"],
        "followers": followers,
        "posts_per_week": round1(Some(posts_28d as f64 / 4.0)),
        "avg_views": avg_views.map(|v| v.round()),
        "avg_watch_seconds": round1(video_watch),
        "inbox_per_month": inbox,
        "leads_per_month": leads,
        "media_views_28d": page_insights.get("page_media_view"),
        "viewers_28d": page_insights.get("page_total_media_view_unique"),
        "engagements_28d": page_insights.get("page_post_engagements"),
        "insights": insights_ok,
        "fetched_at": Utc::now(),
    });
    if p.channel["platforms"].as_array().is_none_or(|a| a.is_empty()) {
        p.channel["platforms"] = json!(["facebook"]);
    }
    if p.page_id.is_none() {
        sqlx::query("UPDATE brand_profiles SET page_id = $2 WHERE id = $1").bind(p.id).bind(&page_id).execute(&state.db).await?;
        p.page_id = Some(page_id.clone());
    }
    refresh_stage(state, tenant_id, &mut p, false).await?;
    save_channel(state, &p).await?;
    sqlx::query("UPDATE brand_profiles SET synced_at = now(), sync_error = NULL WHERE id = $1").bind(p.id).execute(&state.db).await?;
    let linked = link_posts(state, tenant_id).await?;
    Ok(json!({ "posts": stored, "linked": linked, "insights": insights_ok, "page": info["name"] }))
}

/// Links Page posts to calendar videos by their caption, then records the
/// latest Facebook numbers as each video's results.
async fn link_posts(state: &AppState, tenant_id: Uuid) -> Result<i64, AppError> {
    let items: Vec<(Uuid, String, Value, Option<DateTime<Utc>>)> = sqlx::query_as(
        "SELECT id, title, script, publish_at FROM content_items
         WHERE tenant_id = $1 AND 'facebook' = ANY(platforms) AND publish_at IS NOT NULL
           AND publish_at >= now() - interval '120 days' AND publish_at <= now() + interval '1 day'
           AND NOT EXISTS (SELECT 1 FROM channel_posts c WHERE c.item_id = content_items.id)",
    )
    .bind(tenant_id)
    .fetch_all(&state.db)
    .await?;
    let posts: Vec<(String, String, DateTime<Utc>)> = sqlx::query_as(
        "SELECT post_id, message, created_time FROM channel_posts WHERE tenant_id = $1 AND item_id IS NULL AND created_time >= now() - interval '120 days'",
    )
    .bind(tenant_id)
    .fetch_all(&state.db)
    .await?;
    let mut linked = 0;
    for (item_id, _title, script, publish_at) in items {
        let caption = library::fold(text(&script["caption"]));
        let probe: String = caption.split_whitespace().take(8).collect::<Vec<_>>().join(" ");
        if probe.chars().count() < 20 {
            continue;
        }
        let near = |t: &DateTime<Utc>| publish_at.is_some_and(|p| (*t - p).num_hours().abs() <= 72);
        let found = posts.iter().find(|(_, message, created)| {
            let m = library::fold(message).split_whitespace().collect::<Vec<_>>().join(" ");
            near(created) && m.contains(&probe)
        });
        if let Some((post_id, _, _)) = found {
            sqlx::query("UPDATE channel_posts SET item_id = $3 WHERE tenant_id = $1 AND post_id = $2 AND item_id IS NULL")
                .bind(tenant_id)
                .bind(post_id)
                .bind(item_id)
                .execute(&state.db)
                .await?;
            linked += 1;
        }
    }
    record_facebook_results(state, tenant_id, None).await?;
    Ok(linked)
}

/// Copies the numbers of linked Page posts into `content_results` (one current
/// Facebook row per video) and marks those videos as posted.
pub async fn record_facebook_results(state: &AppState, tenant_id: Uuid, item_id: Option<Uuid>) -> Result<(), AppError> {
    let rows: Vec<(Uuid, Option<i32>, Option<f32>, i32, i32, i32)> = sqlx::query_as(
        "SELECT item_id, views, avg_watch_seconds, reactions, comments, shares FROM channel_posts
         WHERE tenant_id = $1 AND item_id IS NOT NULL AND ($2::uuid IS NULL OR item_id = $2)",
    )
    .bind(tenant_id)
    .bind(item_id)
    .fetch_all(&state.db)
    .await?;
    for (item, views, watch, reactions, comments, shares) in rows {
        let mut tx = state.db.begin().await?;
        sqlx::query("DELETE FROM content_results WHERE item_id = $1 AND tenant_id = $2 AND source = 'facebook'")
            .bind(item)
            .bind(tenant_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO content_results (tenant_id, item_id, platform, source, views, avg_watch_seconds, likes, comments, shares)
             VALUES ($1, $2, 'facebook', 'facebook', $3, $4, $5, $6, $7)",
        )
        .bind(tenant_id)
        .bind(item)
        .bind(views)
        .bind(watch)
        .bind(reactions)
        .bind(comments)
        .bind(shares)
        .execute(&mut *tx)
        .await?;
        sqlx::query("UPDATE content_items SET status = 'posted', updated_at = now() WHERE id = $1 AND status IN ('planned', 'shot', 'edited')")
            .bind(item)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
    }
    Ok(())
}

async fn sync_now(State(state): State<AppState>, user: User) -> Result<Json<Value>, AppError> {
    if !state.allow(&format!("fb-sync:{}", user.tenant_id), 10, StdDuration::from_secs(3600)) {
        return Err(AppError::TooManyRequests);
    }
    let summary = sync(&state, user.tenant_id).await?;
    let p = load(&state, user.tenant_id).await?;
    Ok(Json(json!({ "summary": summary, "profile": p, "stage": p.as_ref().map(stage_view) })))
}

async fn list_posts(State(state): State<AppState>, user: User) -> Result<Json<Vec<Post>>, AppError> {
    Ok(Json(
        sqlx::query_as::<_, Post>(&format!(
            "SELECT {POST_COLUMNS} FROM channel_posts WHERE tenant_id = $1 ORDER BY created_time DESC LIMIT 200"
        ))
        .bind(user.tenant_id)
        .fetch_all(&state.db)
        .await?,
    ))
}

// ---------- performance and suggestions ----------

#[derive(sqlx::FromRow, Serialize)]
struct ResultRow {
    item_id: Uuid,
    title: String,
    pillar: String,
    format: String,
    status: String,
    publish_at: Option<DateTime<Utc>>,
    template_ids: Vec<String>,
    hook: Option<String>,
    duration: Option<i32>,
    platform: Option<String>,
    source: Option<String>,
    views: Option<i32>,
    avg_watch_seconds: Option<f32>,
    likes: Option<i32>,
    comments: Option<i32>,
    shares: Option<i32>,
    saves: Option<i32>,
    inbox: Option<i32>,
    leads: Option<i32>,
    measured_at: Option<DateTime<Utc>>,
}

async fn result_rows(state: &AppState, tenant_id: Uuid) -> Result<Vec<ResultRow>, AppError> {
    Ok(sqlx::query_as::<_, ResultRow>(
        "SELECT i.id AS item_id, i.title, i.pillar, i.format, i.status, i.publish_at, i.template_ids,
                i.script->>'hook' AS hook, CASE WHEN i.script->>'duration_seconds' ~ '^[0-9]{1,4}$' THEN (i.script->>'duration_seconds')::int END AS duration,
                r.platform, r.source, r.views, r.avg_watch_seconds, r.likes, r.comments, r.shares, r.saves, r.inbox, r.leads, r.measured_at
         FROM content_items i
         LEFT JOIN LATERAL (
             SELECT DISTINCT ON (platform) * FROM content_results WHERE item_id = i.id ORDER BY platform, measured_at DESC
         ) r ON true
         WHERE i.tenant_id = $1 AND (i.status = 'posted' OR r.item_id IS NOT NULL)
         ORDER BY i.publish_at DESC NULLS LAST LIMIT 400",
    )
    .bind(tenant_id)
    .fetch_all(&state.db)
    .await?)
}

async fn performance(State(state): State<AppState>, user: User) -> Result<Json<Value>, AppError> {
    let rows = result_rows(&state, user.tenant_id).await?;
    let profile = load(&state, user.tenant_id).await?;
    let pack = profile.as_ref().map(|p| p.pack()).unwrap_or_else(|| library::pack(library::DEFAULT));
    // Totals per pillar over every platform.
    let mut by_pillar: HashMap<String, (i64, i64, i64, i64, i64, std::collections::HashSet<Uuid>)> = HashMap::new();
    for r in &rows {
        let e = by_pillar.entry(r.pillar.clone()).or_insert((0, 0, 0, 0, 0, Default::default()));
        e.5.insert(r.item_id);
        e.0 += r.views.unwrap_or(0) as i64;
        e.1 += (r.likes.unwrap_or(0) + r.comments.unwrap_or(0) + r.shares.unwrap_or(0) + r.saves.unwrap_or(0)) as i64;
        e.2 += r.inbox.unwrap_or(0) as i64;
        e.3 += r.leads.unwrap_or(0) as i64;
        e.4 += r.comments.unwrap_or(0) as i64;
    }
    let mut pillars: Vec<Value> = by_pillar
        .into_iter()
        .map(|(key, (views, engagement, inbox, leads, _, items))| {
            let n = items.len().max(1) as i64;
            json!({ "key": key, "name": if key.is_empty() { "Chưa gắn trụ cột".to_string() } else { pack.pillar_name(&key) },
                    "videos": items.len(), "views": views, "avg_views": views / n, "engagement": engagement, "inbox": inbox, "leads": leads })
        })
        .collect();
    pillars.sort_by(|a, b| b["avg_views"].as_i64().cmp(&a["avg_views"].as_i64()));
    let posts = sqlx::query_as::<_, Post>(&format!(
        "SELECT {POST_COLUMNS} FROM channel_posts WHERE tenant_id = $1 AND created_time >= now() - interval '120 days' ORDER BY created_time DESC LIMIT 100"
    ))
    .bind(user.tenant_id)
    .fetch_all(&state.db)
    .await?;
    let measured: std::collections::HashSet<Uuid> = rows.iter().filter(|r| r.views.is_some()).map(|r| r.item_id).collect();
    Ok(Json(json!({
        "items": rows,
        "pillars": pillars,
        "posts": posts,
        "measured_videos": measured.len(),
        "insight_min": INSIGHT_MIN,
        "insight": profile.as_ref().map(|p| p.channel["insight"].clone()),
        "auto": profile.as_ref().map(|p| p.channel["auto"].clone()),
        "synced_at": profile.as_ref().and_then(|p| p.synced_at),
        "sync_error": profile.as_ref().and_then(|p| p.sync_error.clone()),
    })))
}

const INSIGHT_PROMPT: &str = "\
You review the results of a Vietnamese shop's short videos and suggest how to adjust the coming \
videos. Compare by pillar, format, hook type, length and template, using the numbers given (views, \
average watch time, reactions, comments, shares, messages, leads). Be honest about small samples: \
with fewer than 3 videos in a group, call it a sign, not a conclusion. Never invent numbers; cite \
the ones given. Write in short, plain Vietnamese for the owner (no markdown).

- summary: 2-3 sentences on what works and what does not.
- findings: 3-5 observations, each with the evidence (titles and numbers).
- actions: 3-5 concrete changes for the next videos (kind: mix, hook, format, length, schedule, other).
- mix: the pillar shares you suggest for the next plan (keys from the profile's pillars or the \
industry list), adding up to 100, each 5-60; keep the current mix when the data does not justify \
a change.";

fn insight_schema(pack: &Pack) -> Value {
    let keys: Vec<&str> = pack.pillars.iter().map(|p| p.key.as_str()).collect();
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["summary", "findings", "actions", "mix"],
        "properties": {
            "summary": { "type": "string" },
            "findings": { "type": "array", "items": {
                "type": "object", "additionalProperties": false, "required": ["title", "evidence"],
                "properties": { "title": { "type": "string" }, "evidence": { "type": "string" } } } },
            "actions": { "type": "array", "items": {
                "type": "object", "additionalProperties": false, "required": ["kind", "title", "detail"],
                "properties": {
                    "kind": { "type": "string", "enum": ["mix", "hook", "format", "length", "schedule", "other"] },
                    "title": { "type": "string" }, "detail": { "type": "string" } } } },
            "mix": { "type": "array", "items": {
                "type": "object", "additionalProperties": false, "required": ["key", "share"],
                "properties": { "key": { "type": "string", "enum": keys }, "share": { "type": "integer" } } } }
        }
    })
}

fn check_mix(mix: &Value) -> Result<(), String> {
    let list = mix.as_array().cloned().unwrap_or_default();
    let sum: i64 = list.iter().filter_map(|m| m["share"].as_i64()).sum();
    if !(3..=7).contains(&list.len()) {
        return Err(format!("mix must have 3 to 7 pillars (has {})", list.len()));
    }
    if sum != 100 {
        return Err(format!("mix shares must add up to 100 (they add up to {sum})"));
    }
    if list.iter().any(|m| m["share"].as_i64().is_none_or(|s| !(5..=60).contains(&s))) {
        return Err("each mix share must be 5 to 60".into());
    }
    Ok(())
}

/// "Get suggestions" from published results.
async fn insights(State(state): State<AppState>, user: User) -> Result<Json<Value>, AppError> {
    ai::allow(&state, user.tenant_id)?;
    let mut p = require(&state, user.tenant_id).await?;
    let pack = p.pack();
    let rows = result_rows(&state, user.tenant_id).await?;
    let posts = sqlx::query_as::<_, Post>(&format!(
        "SELECT {POST_COLUMNS} FROM channel_posts WHERE tenant_id = $1 AND item_id IS NULL AND created_time >= now() - interval '120 days'
           AND (views IS NOT NULL OR reactions > 0) ORDER BY created_time DESC LIMIT 40"
    ))
    .bind(user.tenant_id)
    .fetch_all(&state.db)
    .await?;
    let measured: std::collections::HashSet<Uuid> = rows.iter().filter(|r| r.views.is_some()).map(|r| r.item_id).collect();
    if measured.len() + posts.len() < INSIGHT_MIN {
        return Err(bad(format!(
            "Cần ít nhất {INSIGHT_MIN} video có số liệu để đề xuất (đang có {}). Bạn nhập kết quả sau khi đăng, hoặc đồng bộ Fanpage nhé.",
            measured.len() + posts.len()
        )));
    }
    let mut data = String::from("## Videos from the content calendar (latest numbers per platform)\n");
    for r in &rows {
        data.push_str(&format!(
            "- \"{}\" | pillar {} | format {} | templates {} | {}s | hook \"{}\" | {} {}: views {:?}, avg watch {:?}s, likes {:?}, comments {:?}, shares {:?}, saves {:?}, messages {:?}, leads {:?}\n",
            r.title,
            pack.pillar_name(&r.pillar),
            r.format,
            r.template_ids.join(","),
            r.duration.unwrap_or(0),
            r.hook.as_deref().unwrap_or("").chars().take(120).collect::<String>(),
            r.platform.as_deref().unwrap_or("-"),
            r.publish_at.map(|t| t.with_timezone(&content::vn()).format("%d/%m").to_string()).unwrap_or_default(),
            r.views,
            r.avg_watch_seconds,
            r.likes,
            r.comments,
            r.shares,
            r.saves,
            r.inbox,
            r.leads
        ));
    }
    if !posts.is_empty() {
        data.push_str("\n## Other posts on the Facebook Page (not from the calendar)\n");
        data.push_str(&posts_text(&posts));
    }
    let system = vec![ai::cached(format!("{INSIGHT_PROMPT}\n\n{}", pack_text(pack, false, &[]))), ai::plain(profile_text(&p))];
    let ask = Ask { max_tokens: 6000, ..Ask::new("insight", Tier::Main, system, data, insight_schema(pack)) };
    let value = ai::json(&state, Some(user.tenant_id), ask, |v| check_mix(&v["mix"])).await?;
    let mut insight = value.clone();
    insight["created_at"] = json!(Utc::now());
    insight["videos"] = json!(measured.len() + posts.len());
    if let Some(mix) = insight["mix"].as_array_mut() {
        for m in mix.iter_mut() {
            let key = text(&m["key"]).to_string();
            m["name"] = json!(pack.pillar_name(&key));
        }
    }
    p.channel["insight"] = insight.clone();
    save_channel(&state, &p).await?;
    Ok(Json(insight))
}

/// "Apply": the suggested mix becomes the profile's pillar shares.
async fn apply_insight(State(state): State<AppState>, user: User) -> Result<Json<Value>, AppError> {
    let mut p = require(&state, user.tenant_id).await?;
    let pack = p.pack();
    let mix = p.channel["insight"]["mix"].clone();
    check_mix(&mix).map_err(|_| bad("Chưa có đề xuất hợp lệ để áp dụng."))?;
    let old = p.profile["pillars"].as_array().cloned().unwrap_or_default();
    let pillars: Vec<Value> = mix
        .as_array()
        .into_iter()
        .flatten()
        .map(|m| {
            let key = text(&m["key"]).to_string();
            let description = old
                .iter()
                .find(|o| o["key"] == key.as_str())
                .map(|o| o["description"].clone())
                .unwrap_or_else(|| json!(pack.pillar(&key).map(|x| x.description.clone()).unwrap_or_default()));
            json!({ "key": key, "name": pack.pillar_name(&key), "share": m["share"], "description": description })
        })
        .collect();
    p.profile["pillars"] = json!(pillars);
    p.channel["insight"]["applied_at"] = json!(Utc::now());
    let saved = save(&state, user.tenant_id, &p, Some(user.id), "Áp dụng đề xuất từ kết quả").await?;
    Ok(Json(json!({ "profile": saved, "stage": stage_view(&saved) })))
}

// ---------- campaigns ----------

#[derive(Serialize, sqlx::FromRow, Clone)]
pub struct Campaign {
    pub id: Uuid,
    pub code: String,
    pub name: String,
    pub offer: String,
    pub applies_to: String,
    pub prices: Value,
    pub gifts: String,
    pub conditions: String,
    pub starts_on: Option<NaiveDate>,
    pub ends_on: Option<NaiveDate>,
    pub goal: String,
    pub archived: bool,
    pub created_at: DateTime<Utc>,
}

const CAMPAIGN_COLUMNS: &str = "id, code, name, offer, applies_to, prices, gifts, conditions, starts_on, ends_on, goal, archived, created_at";

pub async fn campaign(state: &AppState, tenant_id: Uuid, id: Uuid) -> Result<Campaign, AppError> {
    sqlx::query_as::<_, Campaign>(&format!("SELECT {CAMPAIGN_COLUMNS} FROM content_campaigns WHERE id = $1 AND tenant_id = $2"))
        .bind(id)
        .bind(tenant_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or(AppError::NotFound)
}

/// The campaign as prompt text: the only prices and dates a script may use.
pub fn campaign_text(c: &Campaign) -> String {
    let prices: Vec<String> = c
        .prices
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| format!("{}: {} đồng", text(&p["label"]), number(p["amount"].as_f64().unwrap_or(0.0))))
        .collect();
    format!(
        "## Campaign {} (code {})\nOffer: {}\nFor: {}\nPrices: {}\nGifts: {}\nConditions: {}\nRuns: {} to {}\nGoal: {}\n\
Only these prices, gifts and dates may appear in scripts for this campaign; write them exactly as given.",
        c.name,
        c.code,
        c.offer,
        c.applies_to,
        if prices.is_empty() { "(none given: do not mention any price)".into() } else { prices.join("; ") },
        if c.gifts.is_empty() { "(none)" } else { &c.gifts },
        if c.conditions.is_empty() { "(none)" } else { &c.conditions },
        c.starts_on.map(|d| d.format("%d/%m/%Y").to_string()).unwrap_or_else(|| "now".into()),
        c.ends_on.map(|d| d.format("%d/%m/%Y").to_string()).unwrap_or_else(|| "no end date (do not invent a deadline)".into()),
        match c.goal.as_str() {
            "leads" => "collect contact details",
            "awareness" => "make the offer known",
            _ => "get messages to the Page",
        }
    )
}

#[derive(Deserialize)]
struct CampaignBody {
    code: Option<String>,
    name: Option<String>,
    offer: Option<String>,
    applies_to: Option<String>,
    prices: Option<Vec<PriceBody>>,
    gifts: Option<String>,
    conditions: Option<String>,
    #[serde(default, deserialize_with = "present")]
    starts_on: Option<Option<NaiveDate>>,
    #[serde(default, deserialize_with = "present")]
    ends_on: Option<Option<NaiveDate>>,
    goal: Option<String>,
    archived: Option<bool>,
}

#[derive(Deserialize)]
struct PriceBody {
    label: String,
    amount: f64,
}

fn campaign_code(name: &str) -> String {
    let base: String = library::fold(name)
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.chars().next().unwrap_or('X'))
        .collect::<String>()
        .to_uppercase();
    let base = if base.is_empty() { "CD".to_string() } else { base.chars().take(6).collect() };
    format!("{base}{}", Utc::now().with_timezone(&content::vn()).format("%m%y"))
}

fn apply_campaign(c: &mut Campaign, body: CampaignBody) -> Result<(), String> {
    if let Some(name) = body.name {
        c.name = ai::clip(&name, 120);
    }
    if c.name.is_empty() {
        return Err("Chiến dịch cần có tên.".into());
    }
    if let Some(code) = body.code {
        let code: String = code.trim().to_uppercase().chars().filter(|ch| ch.is_ascii_alphanumeric() || *ch == '-' || *ch == '_').take(30).collect();
        if !code.is_empty() {
            c.code = code;
        }
    }
    if c.code.is_empty() {
        c.code = campaign_code(&c.name);
    }
    if let Some(v) = body.offer {
        c.offer = ai::clip(&v, 1000);
    }
    if let Some(v) = body.applies_to {
        c.applies_to = ai::clip(&v, 300);
    }
    if let Some(prices) = body.prices {
        let mut list = Vec::new();
        for p in prices.into_iter().take(12) {
            let label = ai::clip(&p.label, 120);
            if label.is_empty() {
                continue;
            }
            if !(p.amount.is_finite() && p.amount >= 1000.0 && p.amount <= 10_000_000_000.0) {
                return Err(format!("Giá \"{label}\" không hợp lệ: nhập số tiền bằng đồng, ví dụ 18500000."));
            }
            list.push(json!({ "label": label, "amount": p.amount.round() as i64 }));
        }
        c.prices = json!(list);
    }
    if let Some(v) = body.gifts {
        c.gifts = ai::clip(&v, 600);
    }
    if let Some(v) = body.conditions {
        c.conditions = ai::clip(&v, 1000);
    }
    if let Some(v) = body.starts_on {
        c.starts_on = v;
    }
    if let Some(v) = body.ends_on {
        c.ends_on = v;
    }
    if let (Some(s), Some(e)) = (c.starts_on, c.ends_on) {
        if e < s {
            return Err("Ngày kết thúc phải sau ngày bắt đầu.".into());
        }
    }
    if let Some(goal) = body.goal {
        if !["inbox", "leads", "awareness"].contains(&goal.as_str()) {
            return Err("Mục tiêu chiến dịch không hợp lệ.".into());
        }
        c.goal = goal;
    }
    if let Some(a) = body.archived {
        c.archived = a;
    }
    Ok(())
}

async fn store_campaign(state: &AppState, tenant_id: Uuid, c: &Campaign, insert: bool) -> Result<Campaign, AppError> {
    let sql = if insert {
        format!(
            "INSERT INTO content_campaigns (id, tenant_id, code, name, offer, applies_to, prices, gifts, conditions, starts_on, ends_on, goal, archived)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13) RETURNING {CAMPAIGN_COLUMNS}"
        )
    } else {
        format!(
            "UPDATE content_campaigns SET code = $3, name = $4, offer = $5, applies_to = $6, prices = $7, gifts = $8, conditions = $9,
                    starts_on = $10, ends_on = $11, goal = $12, archived = $13, updated_at = now()
             WHERE id = $1 AND tenant_id = $2 RETURNING {CAMPAIGN_COLUMNS}"
        )
    };
    let result = sqlx::query_as::<_, Campaign>(&sql)
        .bind(c.id)
        .bind(tenant_id)
        .bind(&c.code)
        .bind(&c.name)
        .bind(&c.offer)
        .bind(&c.applies_to)
        .bind(&c.prices)
        .bind(&c.gifts)
        .bind(&c.conditions)
        .bind(c.starts_on)
        .bind(c.ends_on)
        .bind(&c.goal)
        .bind(c.archived)
        .fetch_one(&state.db)
        .await;
    match result {
        Ok(c) => Ok(c),
        Err(sqlx::Error::Database(e)) if e.is_unique_violation() => Err(bad(format!("Mã chiến dịch {} đã dùng, bạn đặt mã khác nhé.", c.code))),
        Err(e) => Err(e.into()),
    }
}

async fn list_campaigns(State(state): State<AppState>, user: User) -> Result<Json<Vec<Campaign>>, AppError> {
    Ok(Json(
        sqlx::query_as::<_, Campaign>(&format!(
            "SELECT {CAMPAIGN_COLUMNS} FROM content_campaigns WHERE tenant_id = $1 ORDER BY archived, created_at DESC LIMIT 200"
        ))
        .bind(user.tenant_id)
        .fetch_all(&state.db)
        .await?,
    ))
}

async fn create_campaign(State(state): State<AppState>, user: User, Json(body): Json<CampaignBody>) -> Result<(StatusCode, Json<Campaign>), AppError> {
    let mut c = Campaign {
        id: Uuid::new_v4(),
        code: String::new(),
        name: String::new(),
        offer: String::new(),
        applies_to: String::new(),
        prices: json!([]),
        gifts: String::new(),
        conditions: String::new(),
        starts_on: None,
        ends_on: None,
        goal: "inbox".into(),
        archived: false,
        created_at: Utc::now(),
    };
    apply_campaign(&mut c, body).map_err(bad)?;
    Ok((StatusCode::CREATED, Json(store_campaign(&state, user.tenant_id, &c, true).await?)))
}

async fn update_campaign(State(state): State<AppState>, user: User, Path(id): Path<Uuid>, Json(body): Json<CampaignBody>) -> Result<Json<Campaign>, AppError> {
    let mut c = campaign(&state, user.tenant_id, id).await?;
    apply_campaign(&mut c, body).map_err(bad)?;
    Ok(Json(store_campaign(&state, user.tenant_id, &c, false).await?))
}

async fn delete_campaign(State(state): State<AppState>, user: User, Path(id): Path<Uuid>) -> Result<StatusCode, AppError> {
    let done = sqlx::query("DELETE FROM content_campaigns WHERE id = $1 AND tenant_id = $2").bind(id).bind(user.tenant_id).execute(&state.db).await?;
    if done.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }
    Ok(StatusCode::NO_CONTENT)
}

// ---------- audience segments ----------

#[derive(Serialize, sqlx::FromRow, Clone)]
pub struct Segment {
    pub id: Uuid,
    pub preset: Option<String>,
    pub name: String,
    pub description: String,
    pub pains: Value,
    pub needs: Value,
    pub questions: Value,
    pub barriers: Value,
    pub angles: Value,
    pub updated_at: DateTime<Utc>,
}

const SEGMENT_COLUMNS: &str = "id, preset, name, description, pains, needs, questions, barriers, angles, updated_at";

pub async fn segment(state: &AppState, tenant_id: Uuid, id: Uuid) -> Result<Segment, AppError> {
    sqlx::query_as::<_, Segment>(&format!("SELECT {SEGMENT_COLUMNS} FROM audience_segments WHERE id = $1 AND tenant_id = $2"))
        .bind(id)
        .bind(tenant_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or(AppError::NotFound)
}

pub fn segment_text(s: &Segment) -> String {
    format!(
        "## Audience: {}\n{}\nPains: {}\nNeeds: {}\nTheir questions: {}\nWhat stops them: {}\nAngles that speak to them: {}",
        s.name,
        s.description,
        joined(&s.pains),
        joined(&s.needs),
        joined(&s.questions),
        joined(&s.barriers),
        joined(&s.angles)
    )
}

#[derive(Deserialize)]
struct SegmentBody {
    preset: Option<String>,
    name: Option<String>,
    description: Option<String>,
    pains: Option<Vec<String>>,
    needs: Option<Vec<String>>,
    questions: Option<Vec<String>>,
    barriers: Option<Vec<String>>,
    angles: Option<Vec<String>>,
}

fn clean_list(list: Vec<String>) -> Value {
    json!(list.iter().map(|s| ai::clip(s, 300)).filter(|s| !s.is_empty()).take(12).collect::<Vec<_>>())
}

async fn list_segments(State(state): State<AppState>, user: User) -> Result<Json<Vec<Segment>>, AppError> {
    Ok(Json(
        sqlx::query_as::<_, Segment>(&format!("SELECT {SEGMENT_COLUMNS} FROM audience_segments WHERE tenant_id = $1 ORDER BY created_at"))
            .bind(user.tenant_id)
            .fetch_all(&state.db)
            .await?,
    ))
}

/// A new segment, copied from a pack preset or written by the owner.
async fn create_segment(State(state): State<AppState>, user: User, Json(body): Json<SegmentBody>) -> Result<(StatusCode, Json<Segment>), AppError> {
    let industry = load(&state, user.tenant_id).await?.map(|p| p.industry).unwrap_or_else(|| library::DEFAULT.into());
    let pack = library::pack(&industry);
    let preset = body.preset.as_deref().and_then(|k| pack.segment(k));
    if let Some(preset_key) = &body.preset {
        let exists: Option<(Uuid,)> = sqlx::query_as("SELECT id FROM audience_segments WHERE tenant_id = $1 AND preset = $2")
            .bind(user.tenant_id)
            .bind(preset_key)
            .fetch_optional(&state.db)
            .await?;
        if let Some((id,)) = exists {
            return Ok((StatusCode::OK, Json(segment(&state, user.tenant_id, id).await?)));
        }
    }
    let pick = |own: Option<Vec<String>>, base: Option<&Vec<String>>| clean_list(own.or_else(|| base.cloned()).unwrap_or_default());
    let name = ai::clip(&body.name.clone().or(preset.map(|p| p.name.clone())).unwrap_or_default(), 120);
    if name.is_empty() {
        return Err(bad("Tệp khách cần có tên."));
    }
    let seg = sqlx::query_as::<_, Segment>(&format!(
        "INSERT INTO audience_segments (id, tenant_id, preset, name, description, pains, needs, questions, barriers, angles)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) RETURNING {SEGMENT_COLUMNS}"
    ))
    .bind(Uuid::new_v4())
    .bind(user.tenant_id)
    .bind(preset.map(|p| p.key.clone()))
    .bind(name)
    .bind(ai::clip(&body.description.clone().or(preset.map(|p| p.description.clone())).unwrap_or_default(), 600))
    .bind(pick(body.pains, preset.map(|p| &p.pains)))
    .bind(pick(body.needs, preset.map(|p| &p.needs)))
    .bind(pick(body.questions, preset.map(|p| &p.questions)))
    .bind(pick(body.barriers, preset.map(|p| &p.barriers)))
    .bind(pick(body.angles, preset.map(|p| &p.angles)))
    .fetch_one(&state.db)
    .await?;
    Ok((StatusCode::CREATED, Json(seg)))
}

async fn update_segment(State(state): State<AppState>, user: User, Path(id): Path<Uuid>, Json(body): Json<SegmentBody>) -> Result<Json<Segment>, AppError> {
    let mut s = segment(&state, user.tenant_id, id).await?;
    if let Some(v) = body.name {
        s.name = ai::clip(&v, 120);
        if s.name.is_empty() {
            return Err(bad("Tệp khách cần có tên."));
        }
    }
    if let Some(v) = body.description {
        s.description = ai::clip(&v, 600);
    }
    for (slot, value) in [
        (&mut s.pains, body.pains),
        (&mut s.needs, body.needs),
        (&mut s.questions, body.questions),
        (&mut s.barriers, body.barriers),
        (&mut s.angles, body.angles),
    ] {
        if let Some(v) = value {
            *slot = clean_list(v);
        }
    }
    Ok(Json(store_segment(&state, user.tenant_id, &s).await?))
}

async fn store_segment(state: &AppState, tenant_id: Uuid, s: &Segment) -> Result<Segment, AppError> {
    Ok(sqlx::query_as::<_, Segment>(&format!(
        "UPDATE audience_segments SET name = $3, description = $4, pains = $5, needs = $6, questions = $7, barriers = $8, angles = $9, updated_at = now()
         WHERE id = $1 AND tenant_id = $2 RETURNING {SEGMENT_COLUMNS}"
    ))
    .bind(s.id)
    .bind(tenant_id)
    .bind(&s.name)
    .bind(&s.description)
    .bind(&s.pains)
    .bind(&s.needs)
    .bind(&s.questions)
    .bind(&s.barriers)
    .bind(&s.angles)
    .fetch_one(&state.db)
    .await?)
}

async fn delete_segment(State(state): State<AppState>, user: User, Path(id): Path<Uuid>) -> Result<StatusCode, AppError> {
    let done = sqlx::query("DELETE FROM audience_segments WHERE id = $1 AND tenant_id = $2").bind(id).bind(user.tenant_id).execute(&state.db).await?;
    if done.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }
    Ok(StatusCode::NO_CONTENT)
}

const SEGMENT_PROMPT: &str = "\
You analyse one audience segment for a Vietnamese small business that makes short videos. Using \
the industry notes, the shop's knowledge and real messages customers sent the shop, describe this \
segment concretely: pains (worries and frustrations), needs, the questions they actually ask (keep \
their wording when it comes from the messages), barriers that stop them from buying or enrolling, \
and angles: video ideas or messages that answer those barriers honestly. 3 to 6 short Vietnamese \
items each. Never invent facts about the shop (prices, schedules, results); an angle may point to \
a fact only if it is in the knowledge. description: one or two sentences on who they are.";

/// The AI refines a segment from the pack, the knowledge and real customer questions.
async fn analyze_segment(State(state): State<AppState>, user: User, Path(id): Path<Uuid>) -> Result<Json<Segment>, AppError> {
    ai::allow(&state, user.tenant_id)?;
    let mut s = segment(&state, user.tenant_id, id).await?;
    let p = ensure(&state, user.tenant_id).await?;
    let pack = p.pack();
    let knowledge = content::knowledge(&state, p.notebook_id).await?;
    let messages: Vec<(String,)> = sqlx::query_as(
        "SELECT m.content FROM messages m JOIN conversations c ON c.id = m.conversation_id
         WHERE c.tenant_id = $1 AND m.role = 'user' AND m.created_at >= now() - interval '120 days' AND length(m.content) BETWEEN 8 AND 400
         ORDER BY m.id DESC LIMIT 80",
    )
    .bind(user.tenant_id)
    .fetch_all(&state.db)
    .await?;
    let asked: Vec<String> = messages.into_iter().map(|(m,)| format!("- {}", m.replace('\n', " "))).collect();
    let list = json!({ "type": "array", "items": { "type": "string" } });
    let schema = json!({
        "type": "object", "additionalProperties": false,
        "required": ["description", "pains", "needs", "questions", "barriers", "angles"],
        "properties": { "description": { "type": "string" }, "pains": list, "needs": list, "questions": list, "barriers": list, "angles": list }
    });
    let system = vec![ai::cached(format!("{SEGMENT_PROMPT}\n\n## Industry\n{}", pack.context.join("\n"))), ai::plain(knowledge)];
    let user_text = format!(
        "{}\n\n## Recent customer messages to the shop\n{}",
        segment_text(&s),
        if asked.is_empty() { "(none yet)".to_string() } else { asked.join("\n") }
    );
    let ask = Ask { max_tokens: 4000, ..Ask::new("profile", Tier::Main, system, user_text, schema) };
    let v = ai::json(&state, Some(user.tenant_id), ask, |v| {
        for key in ["pains", "needs", "questions", "barriers", "angles"] {
            if v[key].as_array().is_none_or(|a| a.len() < 2) {
                return Err(format!("{key} needs at least 2 items"));
            }
        }
        Ok(())
    })
    .await?;
    s.description = ai::clip(text(&v["description"]), 600);
    s.pains = json!(ai::strings(&v["pains"], 8, 300));
    s.needs = json!(ai::strings(&v["needs"], 8, 300));
    s.questions = json!(ai::strings(&v["questions"], 8, 300));
    s.barriers = json!(ai::strings(&v["barriers"], 8, 300));
    s.angles = json!(ai::strings(&v["angles"], 8, 300));
    Ok(Json(store_segment(&state, user.tenant_id, &s).await?))
}

// ---------- background ----------

/// Daily Page sync and learning from edits.
pub fn spawn(state: AppState) {
    tokio::spawn(async move {
        tokio::time::sleep(StdDuration::from_secs(60)).await;
        loop {
            if let Err(e) = tick(&state).await {
                tracing::warn!(error = ?e, "brand background pass failed");
            }
            tokio::time::sleep(StdDuration::from_secs(15 * 60)).await;
        }
    });
}

async fn tick(state: &AppState) -> Result<(), AppError> {
    let due: Vec<(Uuid,)> = sqlx::query_as(
        "SELECT p.tenant_id FROM brand_profiles p JOIN tenants t ON t.id = p.tenant_id AND t.status = 'active'
         WHERE EXISTS (SELECT 1 FROM channels c WHERE c.tenant_id = p.tenant_id AND c.kind = 'messenger')
           AND (p.synced_at IS NULL OR p.synced_at < now() - interval '20 hours')
         ORDER BY p.synced_at NULLS FIRST LIMIT 20",
    )
    .fetch_all(&state.db)
    .await?;
    for (tenant_id,) in due {
        if let Err(e) = sync(state, tenant_id).await {
            tracing::info!(%tenant_id, error = ?e, "daily Page sync failed");
        }
        tokio::time::sleep(StdDuration::from_secs(2)).await;
    }
    let learners: Vec<(Uuid,)> = sqlx::query_as(
        "SELECT tenant_id FROM script_revisions WHERE learned_at IS NULL AND kind <> 'generate'
         GROUP BY tenant_id HAVING count(*) >= $1 LIMIT 20",
    )
    .bind(LEARN_AFTER)
    .fetch_all(&state.db)
    .await?;
    for (tenant_id,) in learners {
        if let Err(e) = learn(state, tenant_id, LEARN_AFTER).await {
            tracing::info!(%tenant_id, error = ?e, "learning pass failed");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage_follows_thresholds() {
        let r = &library::pack("lai-xe").readiness;
        let small = Metrics { followers: Some(100.0), avg_views: Some(270.0), posts_per_week: Some(3.0), inbox_per_month: Some(10.0) };
        let (stage, reasons) = compute_stage(r, &small);
        assert_eq!(stage, "foundation");
        assert_eq!(reasons.len(), 2, "{reasons:?}");
        let mid = Metrics { followers: Some(5000.0), avg_views: Some(900.0), posts_per_week: Some(3.0), inbox_per_month: Some(4.0) };
        assert_eq!(compute_stage(r, &mid).0, "trust");
        let big = Metrics { followers: Some(20000.0), avg_views: Some(3000.0), posts_per_week: Some(5.0), inbox_per_month: Some(30.0) };
        assert_eq!(compute_stage(r, &big).0, "convert");
        assert_eq!(compute_stage(r, &Metrics::default()).0, "foundation");
    }

    #[test]
    fn owner_numbers_win_over_page_numbers() {
        let channel = json!({ "followers": 1500, "auto": { "followers": 100, "avg_views": 270 } });
        let m = metrics(&channel);
        assert_eq!(m.followers, Some(1500.0));
        assert_eq!(m.avg_views, Some(270.0));
    }

    #[test]
    fn per_week_never_exceeds_capacity() {
        let pack = library::pack("lai-xe");
        assert_eq!(recommended_per_week(pack, "convert", &json!({ "capacity_per_week": 2 })), 2);
        assert_eq!(recommended_per_week(pack, "foundation", &json!({})), pack.stage("foundation").unwrap().per_week);
    }

    #[test]
    fn answers_pick_styles() {
        let pack = library::pack("lai-xe");
        let answers: HashMap<String, usize> = pack.questions.iter().map(|q| (q.id.clone(), 2)).collect();
        let scores = score_answers(pack, &answers);
        let (primary, secondary) = pick_styles(&scores);
        assert!(pack.style(&primary).is_some());
        assert_ne!(Some(primary.clone()), secondary);
        assert!(scores.windows(2).all(|w| w[0].1 >= w[1].1));
    }

    #[test]
    fn owner_profile_pillars_must_add_up() {
        let pack = library::pack("lai-xe");
        let ok = json!({ "pillars": [{ "key": "meo-lai", "share": 60 }, { "name": "Chuyện xe cộ", "share": 40 }] });
        let v = check_owner_profile(pack, ok).unwrap();
        assert_eq!(v["pillars"][1]["key"], "chuyen-xe-co");
        assert_eq!(v["pillars"][0]["name"], pack.pillar_name("meo-lai"));
        assert!(check_owner_profile(pack, json!({ "pillars": [{ "key": "meo-lai", "share": 50 }] })).is_err());
    }

    #[test]
    fn ai_profile_problems_are_listed() {
        let good = json!({ "pillars": [{ "key": "a", "share": 40 }, { "key": "b", "share": 30 }, { "key": "c", "share": 30 }], "voice": { "warmth": 4, "humor": 2 } });
        assert!(check_ai_profile(&good).is_ok());
        let bad = json!({ "pillars": [{ "key": "a", "share": 70 }, { "key": "a", "share": 20 }], "voice": { "warmth": 9, "humor": 2 } });
        let problems = check_ai_profile(&bad).unwrap_err();
        assert!(problems.contains("3 to 6") && problems.contains("once") && problems.contains("add up") && problems.contains("warmth"));
    }

    #[test]
    fn diff_names_changed_parts() {
        let a = json!({ "hook": "A", "scenes": [{ "line": "x" }], "cta": "C" });
        let b = json!({ "hook": "B", "scenes": [{ "line": "x" }, { "line": "y" }], "cta": "C" });
        let d = script_diff(&a, &b);
        assert!(d.contains("hook") && d.contains("scenes: 1 -> 2") && !d.contains("cta"));
    }

    #[test]
    fn numbers_read_the_vietnamese_way() {
        assert_eq!(number(18500000.0), "18.500.000");
        assert_eq!(number(2.5), "2,5");
        assert!(campaign_code("Ưu đãi Tết hạng B").starts_with("UDTHB"));
    }
}
