//! Content plans ("lộ trình"): 7, 14 or 30 days of video ideas built from the
//! channel profile, in one of three modes: a campaign or offer (A), an
//! audience segment (B), or building the channel by its pillars (C).
//!
//! The model writes the ideas in posting order; code checks them (pillar mix,
//! no two videos in a row of the same format, templates, series) and sends
//! problems back for a fix, then schedules shooting and posting. Approving a
//! plan turns its ideas into calendar items with reminders.

use std::collections::HashMap;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Datelike, Duration, NaiveDate, NaiveTime, TimeZone, Timelike, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::ai::{self, Ask, Tier};
use crate::auth::User;
use crate::brand::{self, Profile};
use crate::content::{self, Draft};
use crate::error::AppError;
use crate::library::{self, Pack};
use crate::AppState;

pub const MODES: [&str; 3] = ["campaign", "audience", "brand"];
const GOALS: [&str; 3] = ["brand", "engage", "enroll"];
/// Videos shot in one session at most.
const SHOOT_BATCH: usize = 3;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/plans", get(list_plans).post(create_plan))
        .route("/v1/plans/{id}", get(get_plan).patch(update_plan).delete(delete_plan))
        .route("/v1/plans/{id}/approve", post(approve))
        .route("/v1/plans/{id}/ideas", post(add_idea))
        .route("/v1/plans/{id}/ideas/{idea}/replace", post(replace_idea))
}

fn bad(message: impl Into<String>) -> AppError {
    AppError::BadRequest(message.into())
}

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or("").trim()
}

#[derive(Serialize, sqlx::FromRow, Clone)]
pub struct Plan {
    pub id: Uuid,
    pub profile_id: Uuid,
    pub mode: String,
    pub campaign_id: Option<Uuid>,
    pub segment_id: Option<Uuid>,
    pub days: i32,
    pub per_week: i32,
    pub starts_on: NaiveDate,
    pub focus: String,
    pub template_ids: Vec<String>,
    pub mix: Value,
    pub ideas: Value,
    pub rationale: String,
    pub warnings: Value,
    pub status: String,
    pub approved_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

const PLAN_COLUMNS: &str = "id, profile_id, mode, campaign_id, segment_id, days, per_week, starts_on, focus, template_ids, mix, ideas, \
     rationale, warnings, status, approved_at, created_at, updated_at";

async fn owned_plan(state: &AppState, tenant_id: Uuid, id: Uuid) -> Result<Plan, AppError> {
    sqlx::query_as::<_, Plan>(&format!("SELECT {PLAN_COLUMNS} FROM content_plans WHERE id = $1 AND tenant_id = $2"))
        .bind(id)
        .bind(tenant_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or(AppError::NotFound)
}

async fn store(state: &AppState, plan: &Plan) -> Result<Plan, AppError> {
    Ok(sqlx::query_as::<_, Plan>(&format!(
        "UPDATE content_plans SET days = $2, per_week = $3, starts_on = $4, focus = $5, template_ids = $6, mix = $7, ideas = $8,
                rationale = $9, warnings = $10, status = $11, approved_at = $12, updated_at = now()
         WHERE id = $1 RETURNING {PLAN_COLUMNS}"
    ))
    .bind(plan.id)
    .bind(plan.days)
    .bind(plan.per_week)
    .bind(plan.starts_on)
    .bind(&plan.focus)
    .bind(&plan.template_ids)
    .bind(&plan.mix)
    .bind(&plan.ideas)
    .bind(&plan.rationale)
    .bind(&plan.warnings)
    .bind(&plan.status)
    .bind(plan.approved_at)
    .fetch_one(&state.db)
    .await?)
}

// ---------- pure rules ----------

/// Number of videos in a plan.
pub fn idea_count(days: i64, per_week: i64) -> usize {
    ((per_week as f64 * days as f64 / 7.0).round() as usize).max(1)
}

/// The pillar mix of a plan: the profile's pillars, or the stage mix if the profile has none.
pub fn plan_mix(pack: &Pack, profile: &Profile) -> Vec<(String, i64)> {
    let own: Vec<(String, i64)> = profile.profile["pillars"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| Some((p["key"].as_str()?.to_string(), p["share"].as_i64()?)))
        .filter(|(_, s)| *s > 0)
        .collect();
    if own.iter().map(|(_, s)| s).sum::<i64>() == 100 {
        return own;
    }
    let stage = profile.stage.as_deref().unwrap_or("foundation");
    pack.stage(stage).map(|s| s.mix.iter().map(|m| (m.key.clone(), m.share)).collect()).unwrap_or_default()
}

fn same(a: &str, b: &str) -> bool {
    library::fold(a).trim() == library::fold(b).trim()
}

/// Problems with a list of ideas, for the model (or warnings for the owner).
/// `mix` is checked only when given (mode C).
pub fn check_ideas(pack: &Pack, ideas: &[Value], expected: Option<usize>, mix: Option<&[(String, i64)]>, chosen_templates: &[String]) -> Vec<String> {
    let mut problems = Vec::new();
    let n = ideas.len();
    if let Some(expected) = expected {
        if n != expected {
            problems.push(format!("there must be exactly {expected} ideas (there are {n})"));
        }
    }
    let allowed: Vec<&str> = match mix {
        Some(m) => m.iter().map(|(k, _)| k.as_str()).collect(),
        None => pack.pillars.iter().map(|p| p.key.as_str()).collect(),
    };
    for (i, idea) in ideas.iter().enumerate() {
        let no = i + 1;
        let pillar = text(&idea["pillar"]);
        if !allowed.contains(&pillar) {
            problems.push(format!("idea {no}: pillar \"{pillar}\" is not one of {}", allowed.join(", ")));
        }
        if text(&idea["title"]).is_empty() {
            problems.push(format!("idea {no}: title is empty"));
        }
        let templates = idea["template_ids"].as_array().cloned().unwrap_or_default();
        if templates.len() > 2 {
            problems.push(format!("idea {no}: at most 2 templates"));
        }
        for t in &templates {
            if pack.template(t.as_str().unwrap_or("")).is_none() {
                problems.push(format!("idea {no}: unknown template {t}"));
            }
        }
        if !GOALS.contains(&text(&idea["goal"])) {
            problems.push(format!("idea {no}: goal must be one of {}", GOALS.join(", ")));
        }
        if idea["difficulty"].as_i64().is_none_or(|d| !(1..=3).contains(&d)) {
            problems.push(format!("idea {no}: difficulty must be 1, 2 or 3"));
        }
        if i > 0 {
            let prev = &ideas[i - 1];
            if same(text(&prev["format"]), text(&idea["format"])) {
                problems.push(format!("ideas {} and {no} are next to each other with the same format \"{}\"; alternate formats", no - 1, text(&idea["format"])));
            }
        }
        if i > 1 && text(&ideas[i - 2]["pillar"]) == pillar && text(&ideas[i - 1]["pillar"]) == pillar {
            problems.push(format!("ideas {}, {} and {no} are three in a row from pillar {pillar}; alternate pillars", no - 2, no - 1));
        }
        for (j, other) in ideas.iter().enumerate().take(i) {
            if same(text(&other["title"]), text(&idea["title"])) {
                problems.push(format!("ideas {} and {no} have the same title", j + 1));
            }
        }
    }
    if let Some(mix) = mix {
        let tolerance = (0.10 * n as f64).max(1.0);
        for (key, share) in mix {
            let expected = *share as f64 * n as f64 / 100.0;
            let count = ideas.iter().filter(|i| text(&i["pillar"]) == key).count() as f64;
            if (count - expected).abs() > tolerance + 1e-9 {
                problems.push(format!(
                    "pillar {key} should have about {expected:.1} ideas ({share}% of {n}), it has {count}; keep each pillar within ±{tolerance:.1}"
                ));
            }
        }
    }
    if !chosen_templates.is_empty() && n > 0 {
        let using = ideas
            .iter()
            .filter(|i| i["template_ids"].as_array().is_some_and(|t| t.iter().any(|x| chosen_templates.iter().any(|c| x == c.as_str()))))
            .count();
        if using * 2 < n {
            problems.push(format!(
                "the owner chose templates {}: at least half of the ideas must use one of them (now {using} of {n})",
                chosen_templates.join(", ")
            ));
        }
    }
    problems
}

/// Numbers ideas within each series in posting order.
fn number_series(ideas: &mut [Value]) {
    let mut seen: HashMap<String, i64> = HashMap::new();
    let counts: HashMap<String, usize> = ideas.iter().fold(HashMap::new(), |mut m, i| {
        let key = text(&i["series_key"]).to_string();
        if !key.is_empty() {
            *m.entry(key).or_default() += 1;
        }
        m
    });
    for idea in ideas.iter_mut() {
        let key = text(&idea["series_key"]).to_string();
        // A series of one is not a series.
        if key.is_empty() || counts.get(&key).copied().unwrap_or(0) < 2 {
            idea["series_key"] = json!("");
            idea["series_order"] = Value::Null;
            continue;
        }
        let n = seen.entry(key).or_default();
        *n += 1;
        idea["series_order"] = json!(*n);
    }
}

/// Posting and shooting times for `n` videos spread over `days` days from
/// `starts_on`: posts at `time` (a second one the same day at 11:30), shot in
/// sessions of up to three videos the day before the first of them, 09:00.
pub fn schedule(n: usize, days: i64, starts_on: NaiveDate, time: NaiveTime, now: DateTime<Utc>) -> Vec<(DateTime<Utc>, Option<DateTime<Utc>>)> {
    let vn = content::vn();
    let at = |date: NaiveDate, t: NaiveTime| vn.from_local_datetime(&date.and_time(t)).single().map(|d| d.with_timezone(&Utc)).unwrap_or(now);
    let slots = [time, NaiveTime::from_hms_opt(11, 30, 0).unwrap_or(time), NaiveTime::from_hms_opt(21, 0, 0).unwrap_or(time)];
    let mut publish = Vec::with_capacity(n);
    let mut per_day: HashMap<i64, usize> = HashMap::new();
    for i in 0..n {
        let offset = (i as i64 * days) / n.max(1) as i64;
        let k = per_day.entry(offset).or_default();
        let date = starts_on + Duration::days(offset);
        publish.push(at(date, slots[(*k).min(slots.len() - 1)]));
        *k += 1;
    }
    // Same-day posts keep chronological order.
    publish.sort();
    let mut out: Vec<(DateTime<Utc>, Option<DateTime<Utc>>)> = Vec::with_capacity(n);
    let mut i = 0;
    while i < n {
        let first = publish[i];
        let first_date = first.with_timezone(&vn).date_naive();
        let block = (first_date - starts_on).num_days() / 7;
        let mut j = i;
        while j < n && j - i < SHOOT_BATCH && (publish[j].with_timezone(&vn).date_naive() - starts_on).num_days() / 7 == block {
            j += 1;
        }
        let nine = NaiveTime::from_hms_opt(9, 0, 0).unwrap_or(time);
        let two = NaiveTime::from_hms_opt(14, 0, 0).unwrap_or(time);
        let soon = now + Duration::hours(1);
        let candidates = [at(first_date - Duration::days(1), nine), at(first_date - Duration::days(1), two), at(first_date, nine)];
        let shoot = candidates.into_iter().find(|c| *c >= soon && *c <= first - Duration::hours(2)).or_else(|| {
            // Too late for a session before the first post: as soon as possible, on the half hour.
            let t = soon + Duration::minutes((30 - soon.minute() as i64 % 30) % 30);
            let t = t.with_second(0).unwrap_or(t).with_nanosecond(0).unwrap_or(t);
            (t <= first - Duration::hours(1)).then_some(t)
        });
        for p in &publish[i..j] {
            out.push((*p, shoot));
        }
        i = j;
    }
    out
}

fn local(at: DateTime<Utc>) -> String {
    at.with_timezone(&content::vn()).format("%Y-%m-%d %H:%M").to_string()
}

/// Sets each idea's times from its position.
fn apply_schedule(plan: &mut Plan, time: NaiveTime) {
    let mut ideas = plan.ideas.as_array().cloned().unwrap_or_default();
    let times = schedule(ideas.len(), plan.days as i64, plan.starts_on, time, Utc::now());
    for (idea, (publish, shoot)) in ideas.iter_mut().zip(times) {
        idea["publish_at"] = json!(local(publish));
        idea["shoot_at"] = json!(shoot.map(local));
        idea["day"] = json!((publish.with_timezone(&content::vn()).date_naive() - plan.starts_on).num_days() + 1);
    }
    number_series(&mut ideas);
    plan.ideas = json!(ideas);
}

fn posting_time(raw: Option<&str>) -> NaiveTime {
    raw.and_then(|t| NaiveTime::parse_from_str(t.trim(), "%H:%M").ok())
        .filter(|t| (7..=22).contains(&t.hour()))
        .unwrap_or_else(|| NaiveTime::from_hms_opt(19, 30, 0).expect("valid time"))
}

// ---------- prompts ----------

const PLAN_PROMPT: &str = "\
You plan short vertical videos (20-60 seconds, TikTok / Facebook Reels / YouTube Shorts) for a \
Vietnamese small business, as a content strategist who knows the industry. You write a list of \
video ideas in posting order for the period asked. Each idea will later get a full script in the \
channel's voice, so the idea must be specific enough to film: one clear point, one situation, \
one person or object to show. Generic ideas (\"Giới thiệu trung tâm\", \"Mẹo lái xe hay\") are \
not acceptable.

Rules:
- Write all text in natural Vietnamese. No markdown.
- title: a short working title (max ~10 words) that says what the video shows.
- angle: one or two sentences: the concrete point of the video and how it is told.
- why: one sentence: why this idea for this channel now (stage, audience barrier, campaign angle, \
or what worked before). hook: a first line for the video (max ~15 words), following the channel's \
hook style; concrete question, mistake, number from the sources or visible result; never a greeting.
- pillar: a key from the allowed pillars. goal: brand (be known, trusted), engage (comments, \
saves, shares) or enroll (messages, sign-ups, sales). format: a short format name like those of \
the templates (Hướng dẫn, Hỏi đáp, Câu chuyện, Hậu trường, Đúng/Sai, Checklist, So sánh, \
Thông báo...).
- template_ids: 0 to 2 templates from the library that the video follows. difficulty: 1 easy \
(talking to camera, one place), 2 medium (a few setups or a second person), 3 hard (outside, \
several people, demonstrations).
- series_key: the same short key (e.g. \"meo-de-so\") for 2-5 ideas that form a series (part 1, \
2...); an empty string otherwise. Use a series when it helps people come back, not everywhere.
- Never two ideas in a row with the same format; avoid three in a row from one pillar.
- Facts (prices, schedules, course details, results, legal rules) only from the shop knowledge or \
the campaign. Ideas about laws, fines or exam rules are fine but must not state numbers that the \
sources do not give. No promise of results.
- Fit the channel stage: early channels need trust and reach before selling; mix in easy videos \
(difficulty 1) so the owner can keep up.
- rationale: two or three sentences for the owner on how the plan is built.";

fn idea_schema(pack: &Pack, pillars: &[String]) -> Value {
    let templates: Vec<&str> = pack.templates.iter().map(|t| t.id.as_str()).collect();
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["title", "angle", "why", "hook", "goal", "pillar", "format", "template_ids", "difficulty", "series_key"],
        "properties": {
            "title": { "type": "string" },
            "angle": { "type": "string" },
            "why": { "type": "string" },
            "hook": { "type": "string" },
            "goal": { "type": "string", "enum": GOALS },
            "pillar": { "type": "string", "enum": pillars },
            "format": { "type": "string" },
            "template_ids": { "type": "array", "items": { "type": "string", "enum": templates } },
            "difficulty": { "type": "integer", "description": "1, 2 or 3" },
            "series_key": { "type": "string" }
        }
    })
}

fn plan_schema(pack: &Pack, pillars: &[String]) -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["rationale", "ideas"],
        "properties": {
            "rationale": { "type": "string" },
            "ideas": { "type": "array", "items": idea_schema(pack, pillars) }
        }
    })
}

/// Templates as prompt text: all of them in short, the chosen ones in full.
fn templates_text(pack: &Pack, chosen: &[String]) -> String {
    let mut out = String::from("## Content templates (library written by Halocom)\n");
    for t in &pack.templates {
        if chosen.contains(&t.id) {
            out.push_str(&format!(
                "- {} \"{}\" [CHOSEN BY THE OWNER] pillar {}, goal {}, format {}, difficulty {}, {}-{}s. Hook: {}. Angle: {}. \
Story: {}. Pacing: {}. CTA: {}. Engagement: {}. Example hook: \"{}\". Outline: {}\n",
                t.id, t.name, t.pillar, t.goal, t.format, t.difficulty, t.duration[0], t.duration[1], t.hook_pattern, t.angle,
                t.storytelling, t.pacing, t.cta, t.engagement, t.example_hook, t.outline.join(" > ")
            ));
        } else {
            out.push_str(&format!(
                "- {} \"{}\": pillar {}, format {}, difficulty {}. {} Example hook: \"{}\"\n",
                t.id, t.name, t.pillar, t.format, t.difficulty, t.angle, t.example_hook
            ));
        }
    }
    out
}

/// What already exists, so the plan does not repeat it, and what worked.
async fn history_text(state: &AppState, tenant_id: Uuid) -> Result<String, AppError> {
    let items: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT title, pillar, format FROM content_items WHERE tenant_id = $1
           AND (COALESCE(publish_at, created_at) >= now() - interval '60 days')
         ORDER BY COALESCE(publish_at, created_at) DESC LIMIT 60",
    )
    .bind(tenant_id)
    .fetch_all(&state.db)
    .await?;
    let posts: Vec<(String, Option<i32>, i32, i32, bool)> = sqlx::query_as(
        "SELECT message, views, reactions, comments, is_reel FROM channel_posts WHERE tenant_id = $1 AND length(trim(message)) > 0
         ORDER BY (reactions + comments * 2 + shares * 3 + COALESCE(views, 0) / 50.0) DESC LIMIT 6",
    )
    .bind(tenant_id)
    .fetch_all(&state.db)
    .await?;
    let mut out = String::new();
    if !items.is_empty() {
        out.push_str("## Videos already in the calendar (don't repeat them)\n");
        for (title, pillar, format) in items {
            out.push_str(&format!("- {title} ({pillar}, {format})\n"));
        }
    }
    if !posts.is_empty() {
        out.push_str("\n## Best Page posts so far (what this audience responds to)\n");
        for (message, views, reactions, comments, reel) in posts {
            out.push_str(&format!(
                "- [{}{}, {reactions} reactions, {comments} comments] {}\n",
                if reel { "reel" } else { "post" },
                views.map(|v| format!(", {v} views")).unwrap_or_default(),
                message.replace('\n', " ").chars().take(200).collect::<String>()
            ));
        }
    }
    Ok(out)
}

struct Context {
    system: Vec<Value>,
    brief: String,
    pillars: Vec<String>,
    mix: Option<Vec<(String, i64)>>,
}

/// System prompt and the plan brief: profile, mode material, knowledge.
async fn context(state: &AppState, tenant_id: Uuid, profile: &Profile, plan: &Plan) -> Result<Context, AppError> {
    let pack = profile.pack();
    let mix = plan_mix(pack, profile);
    let knowledge = content::knowledge(state, profile.notebook_id).await?;
    let history = history_text(state, tenant_id).await?;
    let styles = [profile.primary_style.as_str(), profile.secondary_style.as_deref().unwrap_or("")];
    let system = vec![
        ai::cached(format!(
            "{PLAN_PROMPT}\n\n{}\n\n{}\n\n{}",
            brand::pack_text(pack, false, &styles),
            templates_text(pack, &plan.template_ids),
            brand::profile_text(profile)
        )),
        ai::cached(knowledge),
        ai::plain(history),
    ];
    let mix_text = mix.iter().map(|(k, s)| format!("{} {} {s}%", k, pack.pillar_name(k))).collect::<Vec<_>>().join(", ");
    let mut brief = String::new();
    let pillars: Vec<String>;
    let checked_mix;
    match plan.mode.as_str() {
        "campaign" => {
            let c = brand::campaign(state, tenant_id, plan.campaign_id.ok_or_else(|| bad("Chọn chiến dịch trước nhé."))?).await?;
            brief.push_str(&format!(
                "Mode A, campaign: build a group of videos that work the SAME offer from many different angles (who it suits, \
what is included, objections, a student story, the deadline, questions people ask...). Mix in a few trust videos so the \
channel does not become only ads: roughly 60% about the offer (pillar tuyen-sinh or the closest one), the rest from other \
pillars. Every price, gift and date must come from the campaign.\n\n{}\n",
                brand::campaign_text(&c)
            ));
            pillars = pack.pillars.iter().map(|p| p.key.clone()).collect();
            checked_mix = None;
        }
        "audience" => {
            let s = brand::segment(state, tenant_id, plan.segment_id.ok_or_else(|| bad("Chọn tệp khách trước nhé."))?).await?;
            brief.push_str(&format!(
                "Mode B, audience: every video speaks to this audience: their pains, their questions and what stops them, \
one barrier per video, in their words. Spread the videos over the channel pillars where it fits ({mix_text}).\n\n{}\n",
                brand::segment_text(&s)
            ));
            pillars = pack.pillars.iter().map(|p| p.key.clone()).collect();
            checked_mix = None;
        }
        _ => {
            brief.push_str(&format!(
                "Mode C, build the channel: follow the pillar mix of the profile: {mix_text}. Each pillar's share of the ideas \
must be close to its percentage.\n"
            ));
            pillars = mix.iter().map(|(k, _)| k.clone()).collect();
            checked_mix = Some(mix.clone());
        }
    }
    let n = idea_count(plan.days as i64, plan.per_week as i64);
    brief.push_str(&format!(
        "\nPeriod: {} days from {} ({}), {} videos per week, so exactly {n} ideas in posting order.\n",
        plan.days,
        plan.starts_on.format("%d/%m/%Y"),
        content::weekday_vi(plan.starts_on.weekday()),
        plan.per_week
    ));
    if !plan.template_ids.is_empty() {
        brief.push_str(&format!("The owner chose the templates {}: use them for at least half of the ideas.\n", plan.template_ids.join(", ")));
    }
    if !plan.focus.trim().is_empty() {
        brief.push_str(&format!("The owner's wishes for this plan: {}\n", plan.focus.trim()));
    }
    Ok(Context { system, brief, pillars, mix: checked_mix })
}

/// Cleans the ideas the model wrote and gives each an id.
fn tidy(pack: &Pack, raw: &Value) -> Vec<Value> {
    raw.as_array()
        .into_iter()
        .flatten()
        .map(|i| {
            let templates: Vec<String> = ai::strings(&i["template_ids"], 2, 60).into_iter().filter(|t| pack.template(t).is_some()).collect();
            json!({
                "id": Uuid::new_v4().to_string()[..8].to_string(),
                "title": ai::clip(text(&i["title"]), 200),
                "angle": ai::clip(text(&i["angle"]), 600),
                "why": ai::clip(text(&i["why"]), 400),
                "hook": ai::clip(text(&i["hook"]), 300),
                "goal": text(&i["goal"]),
                "pillar": text(&i["pillar"]),
                "format": ai::clip(text(&i["format"]), 60),
                "template_ids": templates,
                "difficulty": i["difficulty"].as_i64().unwrap_or(1).clamp(1, 3),
                "series_key": ai::clip(&library::fold(text(&i["series_key"])).replace(' ', "-"), 40),
            })
        })
        .collect()
}

// ---------- endpoints ----------

#[derive(Deserialize)]
pub struct NewPlan {
    pub mode: String,
    pub days: i32,
    pub per_week: Option<i32>,
    pub starts_on: Option<NaiveDate>,
    #[serde(default)]
    pub focus: String,
    pub campaign_id: Option<Uuid>,
    pub segment_id: Option<Uuid>,
    #[serde(default)]
    pub template_ids: Vec<String>,
    pub time: Option<String>,
}

async fn list_plans(State(state): State<AppState>, user: User) -> Result<Json<Vec<Plan>>, AppError> {
    Ok(Json(
        sqlx::query_as::<_, Plan>(&format!(
            "SELECT {PLAN_COLUMNS} FROM content_plans WHERE tenant_id = $1 AND status <> 'archived' ORDER BY created_at DESC LIMIT 30"
        ))
        .bind(user.tenant_id)
        .fetch_all(&state.db)
        .await?,
    ))
}

async fn get_plan(State(state): State<AppState>, user: User, Path(id): Path<Uuid>) -> Result<Json<Plan>, AppError> {
    Ok(Json(owned_plan(&state, user.tenant_id, id).await?))
}

/// Builds a plan: shared by the endpoint and the assistant's `create_plan` tool.
pub async fn generate(state: &AppState, user: &User, body: NewPlan) -> Result<Plan, AppError> {
    ai::allow(state, user.tenant_id)?;
    let profile = brand::require(state, user.tenant_id).await?;
    let pack = profile.pack();
    if !MODES.contains(&body.mode.as_str()) {
        return Err(bad("Chế độ không hợp lệ."));
    }
    if ![7, 14, 30].contains(&body.days) {
        return Err(bad("Lộ trình 7, 14 hoặc 30 ngày."));
    }
    let stage = profile.stage.clone().unwrap_or_else(|| "foundation".into());
    let per_week = body.per_week.unwrap_or_else(|| brand::recommended_per_week(pack, &stage, &profile.channel) as i32);
    if !(1..=14).contains(&per_week) {
        return Err(bad("Số video mỗi tuần từ 1 đến 14."));
    }
    let tomorrow = (Utc::now().with_timezone(&content::vn()) + Duration::days(1)).date_naive();
    let starts_on = body.starts_on.unwrap_or(tomorrow);
    if starts_on < tomorrow - Duration::days(1) || starts_on > tomorrow + Duration::days(90) {
        return Err(bad("Ngày bắt đầu từ hôm nay đến 3 tháng tới."));
    }
    let template_ids: Vec<String> = body.template_ids.iter().filter(|t| pack.template(t).is_some()).take(2).cloned().collect();
    let campaign_id = if body.mode == "campaign" {
        Some(brand::campaign(state, user.tenant_id, body.campaign_id.ok_or_else(|| bad("Chọn chiến dịch trước nhé."))?).await?.id)
    } else {
        None
    };
    let segment_id = if body.mode == "audience" {
        Some(brand::segment(state, user.tenant_id, body.segment_id.ok_or_else(|| bad("Chọn tệp khách trước nhé."))?).await?.id)
    } else {
        None
    };
    let mut warnings: Vec<String> = Vec::new();
    if let Some(cap) = profile.channel["capacity_per_week"].as_i64() {
        if per_week as i64 > cap {
            warnings.push(format!("Bạn chọn {per_week} video/tuần, nhiều hơn số bạn nói quay được ({cap}). Nhớ giữ sức để đăng đều."));
        }
    }
    let mut plan = Plan {
        id: Uuid::new_v4(),
        profile_id: profile.id,
        mode: body.mode.clone(),
        campaign_id,
        segment_id,
        days: body.days,
        per_week,
        starts_on,
        focus: ai::clip(&body.focus, 1500),
        template_ids,
        mix: json!([]),
        ideas: json!([]),
        rationale: String::new(),
        warnings: json!([]),
        status: "draft".into(),
        approved_at: None,
        created_at: Utc::now(),
        updated_at: Utc::now(),
    };
    let ctx = context(state, user.tenant_id, &profile, &plan).await?;
    let n = idea_count(plan.days as i64, plan.per_week as i64);
    let chosen = plan.template_ids.clone();
    let mix = ctx.mix.clone();
    let ask = Ask { max_tokens: 20000, timeout: 300, ..Ask::new("plan", Tier::Main, ctx.system, ctx.brief, plan_schema(pack, &ctx.pillars)) };
    let value = ai::json(state, Some(user.tenant_id), ask, |v| {
        let ideas = v["ideas"].as_array().cloned().unwrap_or_default();
        let problems = check_ideas(pack, &ideas, Some(n), mix.as_deref(), &chosen);
        if problems.is_empty() { Ok(()) } else { Err(problems.join("\n")) }
    })
    .await?;
    plan.rationale = ai::clip(text(&value["rationale"]), 1500);
    plan.ideas = json!(tidy(pack, &value["ideas"]));
    let mix_list = plan_mix(pack, &profile);
    plan.mix = json!(mix_list.iter().map(|(k, s)| json!({ "key": k, "name": pack.pillar_name(k), "share": s })).collect::<Vec<_>>());
    apply_schedule(&mut plan, posting_time(body.time.as_deref()));
    plan.warnings = json!(warnings);
    let saved = sqlx::query_as::<_, Plan>(&format!(
        "INSERT INTO content_plans (id, tenant_id, profile_id, mode, campaign_id, segment_id, days, per_week, starts_on, focus,
                template_ids, mix, ideas, rationale, warnings, created_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16) RETURNING {PLAN_COLUMNS}"
    ))
    .bind(plan.id)
    .bind(user.tenant_id)
    .bind(plan.profile_id)
    .bind(&plan.mode)
    .bind(plan.campaign_id)
    .bind(plan.segment_id)
    .bind(plan.days)
    .bind(plan.per_week)
    .bind(plan.starts_on)
    .bind(&plan.focus)
    .bind(&plan.template_ids)
    .bind(&plan.mix)
    .bind(&plan.ideas)
    .bind(&plan.rationale)
    .bind(&plan.warnings)
    .bind(user.id)
    .fetch_one(&state.db)
    .await?;
    Ok(saved)
}

async fn create_plan(State(state): State<AppState>, user: User, Json(body): Json<NewPlan>) -> Result<(StatusCode, Json<Plan>), AppError> {
    Ok((StatusCode::CREATED, Json(generate(&state, &user, body).await?)))
}

#[derive(Deserialize)]
struct PlanPatch {
    ideas: Option<Vec<Value>>,
    starts_on: Option<NaiveDate>,
    time: Option<String>,
    focus: Option<String>,
}

/// Owner edits: reorder, edit, delete ideas, or move the start. Times follow the new order.
async fn update_plan(State(state): State<AppState>, user: User, Path(id): Path<Uuid>, Json(body): Json<PlanPatch>) -> Result<Json<Plan>, AppError> {
    let mut plan = owned_plan(&state, user.tenant_id, id).await?;
    if plan.status != "draft" {
        return Err(bad("Lộ trình đã duyệt; sửa từng video trong Lịch nhé."));
    }
    let profile = brand::require(&state, user.tenant_id).await?;
    let pack = profile.pack();
    if let Some(ideas) = body.ideas {
        if ideas.len() > 60 {
            return Err(bad("Tối đa 60 video trong một lộ trình."));
        }
        let old = plan.ideas.as_array().cloned().unwrap_or_default();
        let mut list = Vec::new();
        for idea in ideas {
            let id = text(&idea["id"]).to_string();
            let mut base = old.iter().find(|o| text(&o["id"]) == id && !id.is_empty()).cloned().unwrap_or_else(|| json!({ "id": Uuid::new_v4().to_string()[..8].to_string() }));
            for key in ["title", "angle", "why", "hook", "format", "series_key"] {
                if let Some(v) = idea[key].as_str() {
                    base[key] = json!(ai::clip(v, if key == "angle" { 600 } else { 300 }));
                }
            }
            if let Some(goal) = idea["goal"].as_str().filter(|g| GOALS.contains(g)) {
                base["goal"] = json!(goal);
            }
            if let Some(pillar) = idea["pillar"].as_str() {
                base["pillar"] = json!(pillar);
            }
            if let Some(d) = idea["difficulty"].as_i64() {
                base["difficulty"] = json!(d.clamp(1, 3));
            }
            if idea["template_ids"].is_array() {
                base["template_ids"] = json!(ai::strings(&idea["template_ids"], 2, 60).into_iter().filter(|t| pack.template(t).is_some()).collect::<Vec<_>>());
            }
            if text(&base["title"]).is_empty() {
                return Err(bad("Mỗi ý tưởng cần có tên."));
            }
            list.push(base);
        }
        plan.ideas = json!(list);
    }
    if let Some(starts_on) = body.starts_on {
        let today = Utc::now().with_timezone(&content::vn()).date_naive();
        if starts_on < today || starts_on > today + Duration::days(90) {
            return Err(bad("Ngày bắt đầu từ hôm nay đến 3 tháng tới."));
        }
        plan.starts_on = starts_on;
    }
    if let Some(focus) = body.focus {
        plan.focus = ai::clip(&focus, 1500);
    }
    refresh_warnings(pack, &profile, &mut plan);
    apply_schedule(&mut plan, posting_time(body.time.as_deref()));
    Ok(Json(store(&state, &plan).await?))
}

/// Rule problems after the owner's edits are shown as warnings, never blocking.
fn refresh_warnings(pack: &Pack, profile: &Profile, plan: &mut Plan) {
    let ideas = plan.ideas.as_array().cloned().unwrap_or_default();
    let mix = (plan.mode == "brand").then(|| plan_mix(pack, profile));
    let problems = check_ideas(pack, &ideas, None, mix.as_deref(), &[]);
    let vi: Vec<String> = problems
        .into_iter()
        .map(|p| {
            p.replace("ideas ", "Video ")
                .replace("idea ", "Video ")
                .replace(" are next to each other with the same format", " liền nhau cùng dạng")
                .replace("; alternate formats", ", nên xen kẽ")
                .replace(" are three in a row from pillar", " liền nhau cùng trụ cột")
                .replace("; alternate pillars", ", nên xen kẽ")
                .replace("should have about", "nên có khoảng")
                .replace(" ideas (", " video (")
                .replace("it has", "đang có")
                .replace("keep each pillar within", "lệch tối đa")
                .replace(" have the same title", " trùng tên")
        })
        .collect();
    plan.warnings = json!(vi);
}

#[derive(Deserialize, Default)]
struct IdeaRequest {
    #[serde(default)]
    instruction: String,
}

/// One idea from the model, fitting between its neighbours.
async fn one_idea(state: &AppState, user: &User, plan: &Plan, position: usize, replacing: Option<&Value>, instruction: &str) -> Result<Value, AppError> {
    ai::allow(state, user.tenant_id)?;
    let profile = brand::require(state, user.tenant_id).await?;
    let pack = profile.pack();
    let ctx = context(state, user.tenant_id, &profile, plan).await?;
    let ideas = plan.ideas.as_array().cloned().unwrap_or_default();
    let listing: Vec<String> = ideas
        .iter()
        .enumerate()
        .map(|(i, x)| format!("{}. {} | {} | {} | {}", i + 1, text(&x["title"]), text(&x["pillar"]), text(&x["format"]), text(&x["goal"])))
        .collect();
    let task = match replacing {
        Some(old) => format!(
            "Replace idea {} (\"{}\") with a different, better idea at the same position. Keep the plan balanced.",
            position + 1,
            text(&old["title"])
        ),
        None => format!("Write one more idea to insert at position {}.", position + 1),
    };
    let user_text = format!(
        "{}\nCurrent plan:\n{}\n\n{task}\n{}",
        ctx.brief,
        listing.join("\n"),
        if instruction.trim().is_empty() { String::new() } else { format!("The owner asks: {}", instruction.trim()) }
    );
    let schema = json!({
        "type": "object", "additionalProperties": false, "required": ["idea"],
        "properties": { "idea": idea_schema(pack, &ctx.pillars) }
    });
    let prev = position.checked_sub(1).and_then(|i| ideas.get(i)).cloned();
    let next = ideas.get(if replacing.is_some() { position + 1 } else { position }).cloned();
    let titles: Vec<String> = ideas.iter().enumerate().filter(|(i, _)| replacing.is_none() || *i != position).map(|(_, x)| text(&x["title"]).to_string()).collect();
    let ask = Ask { max_tokens: 4000, timeout: 120, ..Ask::new("plan", Tier::Main, ctx.system, user_text, schema) };
    let value = ai::json(state, Some(user.tenant_id), ask, |v| {
        let idea = &v["idea"];
        let mut list = Vec::new();
        list.extend(prev.clone());
        list.push(idea.clone());
        list.extend(next.clone());
        let mut problems = check_ideas(pack, &list, None, None, &[]);
        if titles.iter().any(|t| same(t, text(&idea["title"]))) {
            problems.push("the title repeats another idea in the plan".into());
        }
        if problems.is_empty() { Ok(()) } else { Err(problems.join("\n")) }
    })
    .await?;
    Ok(tidy(pack, &json!([value["idea"]])).remove(0))
}

async fn replace_idea(
    State(state): State<AppState>,
    user: User,
    Path((id, idea_id)): Path<(Uuid, String)>,
    body: Option<Json<IdeaRequest>>,
) -> Result<Json<Plan>, AppError> {
    let mut plan = owned_plan(&state, user.tenant_id, id).await?;
    if plan.status != "draft" {
        return Err(bad("Lộ trình đã duyệt; sửa từng video trong Lịch nhé."));
    }
    let mut ideas = plan.ideas.as_array().cloned().unwrap_or_default();
    let position = ideas.iter().position(|i| text(&i["id"]) == idea_id).ok_or(AppError::NotFound)?;
    let old = ideas[position].clone();
    let instruction = body.map(|b| b.0.instruction).unwrap_or_default();
    let mut fresh = one_idea(&state, &user, &plan, position, Some(&old), &instruction).await?;
    fresh["id"] = old["id"].clone();
    ideas[position] = fresh;
    plan.ideas = json!(ideas);
    let profile = brand::require(&state, user.tenant_id).await?;
    refresh_warnings(profile.pack(), &profile, &mut plan);
    apply_schedule(&mut plan, posting_time(None));
    Ok(Json(store(&state, &plan).await?))
}

async fn add_idea(State(state): State<AppState>, user: User, Path(id): Path<Uuid>, body: Option<Json<IdeaRequest>>) -> Result<Json<Plan>, AppError> {
    let mut plan = owned_plan(&state, user.tenant_id, id).await?;
    if plan.status != "draft" {
        return Err(bad("Lộ trình đã duyệt; thêm video trong Lịch nhé."));
    }
    let mut ideas = plan.ideas.as_array().cloned().unwrap_or_default();
    if ideas.len() >= 60 {
        return Err(bad("Tối đa 60 video trong một lộ trình."));
    }
    let instruction = body.map(|b| b.0.instruction).unwrap_or_default();
    let position = ideas.len();
    let fresh = one_idea(&state, &user, &plan, position, None, &instruction).await?;
    ideas.push(fresh);
    plan.ideas = json!(ideas);
    let profile = brand::require(&state, user.tenant_id).await?;
    refresh_warnings(profile.pack(), &profile, &mut plan);
    apply_schedule(&mut plan, posting_time(None));
    Ok(Json(store(&state, &plan).await?))
}

#[derive(Deserialize, Default)]
struct ApproveRequest {
    platforms: Option<Vec<String>>,
}

/// Turns the ideas into calendar items with shooting and posting times.
async fn approve(State(state): State<AppState>, user: User, Path(id): Path<Uuid>, body: Option<Json<ApproveRequest>>) -> Result<Json<Value>, AppError> {
    let mut plan = owned_plan(&state, user.tenant_id, id).await?;
    if plan.status != "draft" {
        return Err(bad("Lộ trình này đã duyệt rồi."));
    }
    let profile = brand::require(&state, user.tenant_id).await?;
    let ideas = plan.ideas.as_array().cloned().unwrap_or_default();
    if ideas.is_empty() {
        return Err(bad("Lộ trình chưa có video nào."));
    }
    // A plan approved days after it was drafted starts again from tomorrow.
    let first = ideas.first().and_then(|i| i["publish_at"].as_str()).and_then(|t| content::parse_local(t).ok());
    let mut moved = false;
    if first.is_none() || ideas.iter().any(|i| i["publish_at"].as_str().is_none_or(|t| content::parse_local(t).is_err())) {
        plan.starts_on = (Utc::now().with_timezone(&content::vn()) + Duration::days(1)).date_naive();
        apply_schedule(&mut plan, posting_time(None));
        moved = true;
    }
    let ideas = plan.ideas.as_array().cloned().unwrap_or_default();
    let platforms: Vec<String> = body
        .and_then(|b| b.0.platforms)
        .unwrap_or_else(|| ai::strings(&profile.channel["platforms"], 5, 20))
        .into_iter()
        .filter(|p| content::PLATFORMS.contains(&p.as_str()))
        .collect();
    let platforms = if platforms.is_empty() { vec!["facebook".to_string()] } else { platforms };
    let mut created = Vec::new();
    let mut drafts = Vec::new();
    for idea in &ideas {
        let publish_at = idea["publish_at"].as_str().and_then(|t| content::parse_local(t).ok());
        let shoot_at = idea["shoot_at"].as_str().and_then(|t| content::parse_local(t).ok()).filter(|s| publish_at.is_none_or(|p| *s < p));
        let brief = [text(&idea["angle"]), text(&idea["why"])].iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join("\n");
        let hook = text(&idea["hook"]);
        drafts.push(Draft {
            notebook_id: profile.notebook_id,
            title: ai::clip(text(&idea["title"]), 200),
            format: ai::clip(text(&idea["format"]), 80),
            platforms: platforms.clone(),
            status: if publish_at.is_some() || shoot_at.is_some() { "planned".into() } else { "idea".into() },
            shoot_at,
            publish_at,
            brief,
            script: if hook.is_empty() { json!({}) } else { json!({ "hook": hook }) },
            notes: String::new(),
            profile_id: Some(profile.id),
            plan_id: Some(plan.id),
            campaign_id: plan.campaign_id,
            segment_id: plan.segment_id,
            goal: Some(text(&idea["goal"]).to_string()).filter(|g| GOALS.contains(&g.as_str())),
            pillar: text(&idea["pillar"]).to_string(),
            difficulty: idea["difficulty"].as_i64().map(|d| d.clamp(1, 3) as i16),
            template_ids: ai::strings(&idea["template_ids"], 2, 60),
            series_key: Some(text(&idea["series_key"]).to_string()).filter(|s| !s.is_empty()),
            series_order: idea["series_order"].as_i64().map(|n| n as i32),
        });
    }
    for draft in drafts {
        let item = content::insert_item(&state, user.tenant_id, Some(user.id), draft).await?;
        created.push(json!({ "id": item.id, "title": item.title, "publish_at": item.publish_at, "shoot_at": item.shoot_at }));
    }
    plan.status = "approved".into();
    plan.approved_at = Some(Utc::now());
    let saved = store(&state, &plan).await?;
    Ok(Json(json!({ "plan": saved, "items": created, "moved": moved })))
}

async fn delete_plan(State(state): State<AppState>, user: User, Path(id): Path<Uuid>) -> Result<StatusCode, AppError> {
    let plan = owned_plan(&state, user.tenant_id, id).await?;
    if plan.status == "approved" {
        // Its videos stay in the calendar; the plan only leaves the list.
        sqlx::query("UPDATE content_plans SET status = 'archived', updated_at = now() WHERE id = $1").bind(id).execute(&state.db).await?;
    } else {
        sqlx::query("DELETE FROM content_plans WHERE id = $1 AND tenant_id = $2").bind(id).bind(user.tenant_id).execute(&state.db).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn idea(pillar: &str, format: &str, title: &str) -> Value {
        json!({ "pillar": pillar, "format": format, "title": title, "goal": "engage", "difficulty": 1, "template_ids": [] })
    }

    #[test]
    fn counts_follow_days_and_rate() {
        assert_eq!(idea_count(7, 3), 3);
        assert_eq!(idea_count(14, 3), 6);
        assert_eq!(idea_count(30, 3), 13);
        assert_eq!(idea_count(30, 5), 21);
    }

    #[test]
    fn same_format_in_a_row_is_refused() {
        let pack = library::pack("lai-xe");
        let ideas = vec![idea("meo-lai", "Hướng dẫn", "A"), idea("giai-dap", "hướng dẫn", "B"), idea("meo-lai", "Hỏi đáp", "C")];
        let problems = check_ideas(pack, &ideas, Some(3), None, &[]);
        assert!(problems.iter().any(|p| p.contains("same format")), "{problems:?}");
    }

    #[test]
    fn pillar_mix_is_checked_with_tolerance() {
        let pack = library::pack("lai-xe");
        let mix = vec![("meo-lai".to_string(), 40), ("giai-dap".to_string(), 30), ("hau-truong".to_string(), 30)];
        let formats = ["A", "B", "C", "D", "E", "F", "G", "H", "I", "J"];
        let balanced: Vec<Value> = ["meo-lai", "giai-dap", "hau-truong", "meo-lai", "giai-dap", "hau-truong", "meo-lai", "giai-dap", "hau-truong", "meo-lai"]
            .iter()
            .enumerate()
            .map(|(i, p)| idea(p, formats[i], &format!("t{i}")))
            .collect();
        assert!(check_ideas(pack, &balanced, Some(10), Some(&mix), &[]).is_empty());
        let skewed: Vec<Value> = (0..10).map(|i| idea(if i % 3 == 0 { "giai-dap" } else { "meo-lai" }, formats[i], &format!("t{i}"))).collect();
        let problems = check_ideas(pack, &skewed, Some(10), Some(&mix), &[]);
        assert!(problems.iter().any(|p| p.contains("hau-truong")), "{problems:?}");
        assert!(problems.iter().any(|p| p.contains("three in a row")) || problems.iter().any(|p| p.contains("meo-lai")), "{problems:?}");
    }

    #[test]
    fn chosen_templates_must_be_used() {
        let pack = library::pack("lai-xe");
        let mut a = idea("meo-lai", "X", "a");
        a["template_ids"] = json!(["meo-3-buoc"]);
        let ideas = vec![a, idea("giai-dap", "Y", "b"), idea("hau-truong", "Z", "c")];
        let problems = check_ideas(pack, &ideas, None, None, &["meo-3-buoc".into()]);
        assert!(problems.iter().any(|p| p.contains("at least half")), "{problems:?}");
    }

    #[test]
    fn schedule_spreads_posts_and_batches_shoots() {
        let now = Utc::now();
        let start = (now.with_timezone(&content::vn()) + Duration::days(2)).date_naive();
        let time = NaiveTime::from_hms_opt(19, 30, 0).unwrap();
        let times = schedule(13, 30, start, time, now);
        assert_eq!(times.len(), 13);
        // Posts are in order, on distinct days, inside the period.
        for w in times.windows(2) {
            assert!(w[0].0 < w[1].0);
        }
        let last = times.last().unwrap().0.with_timezone(&content::vn()).date_naive();
        assert!((last - start).num_days() < 30);
        // Every video is shot before it is posted, and sessions hold at most three videos.
        let mut sessions: HashMap<DateTime<Utc>, usize> = HashMap::new();
        for (publish, shoot) in &times {
            let shoot = shoot.expect("a shooting time");
            assert!(shoot < *publish && shoot > now);
            *sessions.entry(shoot).or_default() += 1;
        }
        assert!(sessions.values().all(|n| *n <= SHOOT_BATCH));
        // Two posts a day: 11:30 and the evening slot.
        let busy = schedule(14, 7, start, time, now);
        let first_day: Vec<_> = busy.iter().filter(|(p, _)| p.with_timezone(&content::vn()).date_naive() == start).collect();
        assert_eq!(first_day.len(), 2);
    }

    #[test]
    fn series_are_numbered_in_order() {
        let mut ideas = vec![json!({ "series_key": "so" }), json!({ "series_key": "" }), json!({ "series_key": "so" }), json!({ "series_key": "le" })];
        number_series(&mut ideas);
        assert_eq!(ideas[0]["series_order"], 1);
        assert_eq!(ideas[2]["series_order"], 2);
        assert_eq!(ideas[3]["series_key"], "");
    }
}
