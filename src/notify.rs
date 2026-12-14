//! Reminders for the content calendar: when to shoot and when to post.
//!
//! Every reminder lands in the in-app notification list. On top of that each
//! person can link Messenger (through a platform-owned Page), Telegram and
//! email. Messenger only lets a Page message someone within 24 hours of their
//! last message, so every Messenger reminder carries quick-reply buttons (a tap
//! reopens the window), and before the window closes with reminders still
//! ahead, the person is asked to tap one.

use std::collections::HashSet;
use std::sync::Mutex;
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use chrono::{DateTime, Datelike, NaiveDate, TimeZone, Timelike, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::auth::{hash_key, User};
use crate::content::{vn, weekday_vi, when_vi};
use crate::error::AppError;
use crate::AppState;

const CHECK_EVERY: Duration = Duration::from_secs(20);
const LINK_TTL_MINUTES: i64 = 30;
const CODE_ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
/// Messenger rejects longer texts; keep a margin.
const MESSENGER_MAX_CHARS: usize = 1900;
const TELEGRAM_MAX_CHARS: usize = 3900;
/// A reminder whose event started longer ago than this is no longer worth sending.
const STALE_AFTER_MINUTES: i64 = 60;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/me/notify", get(settings).patch(update_settings))
        .route("/v1/me/notify/link", post(start_link))
        .route("/v1/me/notify/email", post(start_email))
        .route("/v1/me/notify/email/verify", post(verify_email))
        .route("/v1/me/notify/targets/{id}", delete(remove_target).patch(update_target))
        .route("/v1/me/notify/targets/{id}/test", post(test_target))
        .route("/v1/me/notify/test", post(send_test))
        .route("/v1/notifications", get(list_notifications))
        .route("/v1/notifications/read", post(mark_read))
}

pub(crate) fn messenger_enabled(state: &AppState) -> bool {
    let s = state.settings.read().unwrap();
    !s.notify_page_id.is_empty() && !s.notify_page_token.is_empty()
}
pub(crate) fn telegram_enabled(state: &AppState) -> bool {
    !state.settings.read().unwrap().telegram_bot_token.is_empty()
}
pub(crate) fn email_enabled(state: &AppState) -> bool {
    let s = state.settings.read().unwrap();
    !s.resend_api_key.is_empty() && !s.email_from.is_empty()
}
fn page_id(state: &AppState) -> String {
    state.settings.read().unwrap().notify_page_id.clone()
}
fn page_token(state: &AppState) -> String {
    state.settings.read().unwrap().notify_page_token.clone()
}

pub fn is_notify_page(state: &AppState, page_id: &str) -> bool {
    messenger_enabled(state) && page_id == self::page_id(state)
}

fn random_code(len: usize) -> String {
    let bytes = [Uuid::new_v4().into_bytes(), Uuid::new_v4().into_bytes()].concat();
    bytes.iter().take(len).map(|b| CODE_ALPHABET[*b as usize % CODE_ALPHABET.len()] as char).collect()
}

fn normalize_code(raw: &str) -> String {
    raw.trim().trim_start_matches("HC-").trim_start_matches("hc-").to_uppercase()
}

/// Where the web app lives, for links in reminders. Empty when unknown.
fn app_url(state: &AppState, item_id: Option<Uuid>) -> String {
    let base = state.cfg.public_url.trim_end_matches('/');
    if base.is_empty() {
        return String::new();
    }
    match item_id {
        Some(id) => format!("{base}/#content/{id}"),
        None => format!("{base}/#content"),
    }
}

// ---------- scheduling ----------

/// Recomputes the pending reminders of one calendar item, for everyone in its
/// shop, after the item was created or changed. A person is not reminded twice
/// about the same shoot or post time.
pub async fn reschedule(state: &AppState, item_id: Uuid) -> Result<(), AppError> {
    let mut tx = state.db.begin().await?;
    sqlx::query("DELETE FROM reminders WHERE item_id = $1 AND status = 'pending' AND NOT snoozed")
        .bind(item_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO reminders (id, tenant_id, item_id, user_id, kind, event_at, due_at)
         SELECT gen_random_uuid(), i.tenant_id, i.id, u.id, k.kind, k.event_at,
                GREATEST(k.event_at - make_interval(mins => u.remind_lead_minutes), now())
         FROM content_items i
         JOIN users u ON u.tenant_id = i.tenant_id
         CROSS JOIN LATERAL (VALUES
             ('shoot', CASE WHEN i.status IN ('idea', 'planned') THEN i.shoot_at END),
             ('publish', CASE WHEN i.status NOT IN ('posted', 'skipped') THEN i.publish_at END)
         ) AS k(kind, event_at)
         WHERE i.id = $1
           AND k.event_at > now()
           AND NOT EXISTS (SELECT 1 FROM reminders r
                           WHERE r.item_id = i.id AND r.user_id = u.id AND r.kind = k.kind
                             AND r.event_at = k.event_at AND r.status IN ('pending', 'sending', 'sent'))",
    )
    .bind(item_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// After someone changes how early they want reminders: redo the shop's upcoming items.
async fn reschedule_tenant(state: &AppState, tenant_id: Uuid) -> Result<(), AppError> {
    let items: Vec<(Uuid,)> = sqlx::query_as(
        "SELECT id FROM content_items WHERE tenant_id = $1 AND (shoot_at > now() OR publish_at > now())",
    )
    .bind(tenant_id)
    .fetch_all(&state.db)
    .await?;
    for (id,) in items {
        reschedule(state, id).await?;
    }
    Ok(())
}

pub fn spawn(state: AppState) {
    let worker = state.clone();
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(CHECK_EVERY);
        loop {
            ticker.tick().await;
            if let Err(e) = recover_stuck(&worker).await {
                tracing::error!(error = ?e, "reminder recovery failed");
            }
            if let Err(e) = send_due(&worker).await {
                tracing::error!(error = ?e, "reminder pass failed");
            }
            if let Err(e) = send_digests(&worker).await {
                tracing::error!(error = ?e, "digest pass failed");
            }
            if let Err(e) = ask_renewals(&worker).await {
                tracing::error!(error = ?e, "messenger renewal pass failed");
            }
        }
    });
    // Always running: it idles until the admin sets a bot token.
    tokio::spawn(telegram_loop(state.clone()));
    if messenger_enabled(&state) {
        tokio::spawn(async move { setup_messenger_profile(&state).await });
    }
}

/// Reminders left half-sent by a crash or restart go back in the queue.
async fn recover_stuck(state: &AppState) -> Result<(), AppError> {
    sqlx::query("UPDATE reminders SET status = 'pending', updated_at = now() WHERE status = 'sending' AND updated_at < now() - interval '10 minutes'")
        .execute(&state.db)
        .await?;
    Ok(())
}

type DueRow = (Uuid, Uuid, Uuid, Uuid, String, DateTime<Utc>);

struct DueItem {
    reminder_id: Uuid,
    item: crate::content::Item,
    event_at: DateTime<Utc>,
}

async fn send_due(state: &AppState) -> Result<(), AppError> {
    let due: Vec<DueRow> = sqlx::query_as(
        "WITH due AS (
             SELECT r.id FROM reminders r JOIN tenants t ON t.id = r.tenant_id AND t.status = 'active'
             WHERE r.status = 'pending' AND r.due_at <= now()
             ORDER BY r.due_at LIMIT 100
             FOR UPDATE OF r SKIP LOCKED)
         UPDATE reminders r SET status = 'sending', attempts = r.attempts + 1, updated_at = now()
         FROM due WHERE r.id = due.id
         RETURNING r.id, r.tenant_id, r.user_id, r.item_id, r.kind, r.event_at",
    )
    .fetch_all(&state.db)
    .await?;
    if due.is_empty() {
        return Ok(());
    }

    // One message per person and kind: three videos shot in one session are one reminder.
    let mut groups: Vec<((Uuid, Uuid, String), Vec<DueItem>)> = Vec::new();
    for (reminder_id, tenant_id, user_id, item_id, kind, event_at) in due {
        let item = match crate::content::owned_item(state, tenant_id, item_id).await {
            Ok(item) => item,
            Err(AppError::NotFound) => {
                finish(state, &[reminder_id], "cancelled", None, &json!([])).await?;
                continue;
            }
            Err(e) => return Err(e),
        };
        let current = if kind == "shoot" {
            item.shoot_at.filter(|_| matches!(item.status.as_str(), "idea" | "planned"))
        } else {
            item.publish_at.filter(|_| !matches!(item.status.as_str(), "posted" | "skipped"))
        };
        // Moved, done or cancelled since this reminder was planned.
        if current != Some(event_at) {
            finish(state, &[reminder_id], "cancelled", None, &json!([])).await?;
            continue;
        }
        if event_at < Utc::now() - chrono::Duration::minutes(STALE_AFTER_MINUTES) {
            finish(state, &[reminder_id], "skipped", None, &json!([])).await?;
            continue;
        }
        let key = (tenant_id, user_id, kind.clone());
        let entry = DueItem { reminder_id, item, event_at };
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, list)) => list.push(entry),
            None => groups.push((key, vec![entry])),
        }
    }

    // A Telegram group linked by several people of a shop gets each reminder once.
    let mut seen = HashSet::new();
    for ((tenant_id, user_id, kind), mut items) in groups {
        items.sort_by_key(|d| d.event_at);
        let batch_id = Uuid::new_v4();
        let mut notice = reminder_notice(state, &kind, &items, batch_id);
        let mut ids: Vec<String> = items.iter().map(|d| format!("{}@{}", d.item.id, d.event_at.timestamp())).collect();
        ids.sort();
        notice.dedupe = format!("{kind}:{}", ids.join(","));
        let deliveries = deliver(state, tenant_id, user_id, &notice, &mut seen).await;
        let ids: Vec<Uuid> = items.iter().map(|d| d.reminder_id).collect();
        let ok = deliveries.iter().any(|d| d["ok"] == true);
        finish(state, &ids, if ok { "sent" } else { "failed" }, Some(batch_id), &json!(deliveries)).await?;
    }
    Ok(())
}

async fn finish(state: &AppState, ids: &[Uuid], status: &str, batch_id: Option<Uuid>, deliveries: &Value) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE reminders SET status = $2, batch_id = $3, deliveries = $4, updated_at = now(),
                sent_at = CASE WHEN $2 IN ('sent', 'failed') THEN now() END
         WHERE id = ANY($1)",
    )
    .bind(ids)
    .bind(status)
    .bind(batch_id)
    .bind(deliveries)
    .execute(&state.db)
    .await?;
    Ok(())
}

// ---------- messages ----------

#[derive(Clone)]
enum Action {
    Done(Uuid),
    Snooze(Uuid),
    Tomorrow(Uuid),
    KeepAlive,
}

impl Action {
    fn payload(&self) -> String {
        match self {
            Action::Done(id) => format!("HC|d|{id}"),
            Action::Snooze(id) => format!("HC|s|{id}"),
            Action::Tomorrow(id) => format!("HC|t|{id}"),
            Action::KeepAlive => "HC|k".into(),
        }
    }
    fn label(&self, kind: &str) -> &'static str {
        match self {
            Action::Done(_) if kind == "publish" => "✅ Đã đăng",
            Action::Done(_) => "✅ Đã quay xong",
            Action::Snooze(_) => "⏰ 1 giờ nữa",
            Action::Tomorrow(_) => "📅 Dời sang mai",
            Action::KeepAlive => "👍 Tiếp tục nhắc",
        }
    }
}

pub struct Notice {
    title: String,
    body: String,
    item_id: Option<Uuid>,
    /// shoot, publish, digest, video or test: each place a person receives
    /// notices at chooses which kinds it gets (test always goes through).
    kind: String,
    actions: Vec<Action>,
    link: String,
    /// Same key, same place, same pass: sent once (see `deliver`). Empty: never deduplicated.
    dedupe: String,
}

/// Sends a notice about a calendar item to one person (in the app and on the
/// places they chose for this kind). Used for "video ready" messages.
pub(crate) async fn notify_user(state: &AppState, tenant_id: Uuid, user_id: Uuid, kind: &str, title: String, body: String, item_id: Option<Uuid>, dedupe: String) -> Vec<Value> {
    // Video notices open the video page itself.
    let link = if kind == "video" { app_url(state, item_id).replace("/#content/", "/#video/") } else { app_url(state, item_id) };
    let notice = Notice { title, body, item_id, kind: kind.into(), actions: Vec::new(), link, dedupe };
    deliver(state, tenant_id, user_id, &notice, &mut HashSet::new()).await
}

fn until(event_at: DateTime<Utc>) -> String {
    let minutes = (event_at - Utc::now()).num_minutes();
    match minutes {
        m if m <= 2 => "ngay bây giờ".into(),
        m if m < 60 => format!("còn {m} phút"),
        m if m < 48 * 60 && m % 60 == 0 => format!("còn {} giờ", m / 60),
        m if m < 48 * 60 => format!("còn {} giờ {} phút", m / 60, m % 60),
        m => format!("còn {} ngày", m / 1440),
    }
}

fn platforms_vi(platforms: &[String]) -> String {
    let names: Vec<&str> = platforms
        .iter()
        .map(|p| match p.as_str() {
            "facebook" => "Facebook",
            "tiktok" => "TikTok",
            "youtube" => "YouTube",
            "instagram" => "Instagram",
            "zalo" => "Zalo",
            other => other,
        })
        .collect();
    names.join(", ")
}

fn scene_lines(script: &Value, limit: usize) -> Vec<String> {
    let scenes = script["scenes"].as_array().cloned().unwrap_or_default();
    let mut lines: Vec<String> = scenes
        .iter()
        .take(limit)
        .enumerate()
        .map(|(i, s)| {
            let line = s["line"].as_str().unwrap_or("").trim();
            let visual = s["visual"].as_str().unwrap_or("").trim();
            let what = if line.is_empty() { visual.to_string() } else { format!("“{line}”") };
            let secs = s["seconds"].as_i64().map(|n| format!(" ({n}s)")).unwrap_or_default();
            format!("{}. {}{}", i + 1, what.chars().take(140).collect::<String>(), secs)
        })
        .collect();
    if scenes.len() > limit {
        lines.push(format!("… và {} cảnh nữa", scenes.len() - limit));
    }
    lines
}

fn reminder_notice(state: &AppState, kind: &str, items: &[DueItem], batch_id: Uuid) -> Notice {
    let first = &items[0];
    let at = first.event_at;
    let single = items.len() == 1;
    let mut body = String::new();
    let title;
    if kind == "shoot" {
        title = if single {
            format!("🎬 Sắp đến giờ quay: {}", first.item.title)
        } else {
            format!("🎬 Buổi quay {} video", items.len())
        };
        body.push_str(&format!("{} ({})\n", when_vi(at), until(at)));
        if single {
            let notes = first.item.script["shooting_notes"].as_str().unwrap_or("").trim();
            if !notes.is_empty() {
                body.push_str(&format!("Chuẩn bị: {notes}\n"));
            }
            let scenes = scene_lines(&first.item.script, 8);
            if !scenes.is_empty() {
                body.push_str("Các cảnh cần quay:\n");
                body.push_str(&scenes.join("\n"));
                body.push('\n');
            }
        } else {
            for d in items {
                let count = d.item.script["scenes"].as_array().map(|s| s.len()).unwrap_or(0);
                let extra = if d.event_at != at { format!(", {}", d.event_at.with_timezone(&vn()).format("%H:%M")) } else { String::new() };
                body.push_str(&format!("• {} ({} cảnh{extra})\n", d.item.title, count));
            }
            let notes: Vec<&str> = items.iter().filter_map(|d| d.item.script["shooting_notes"].as_str()).filter(|n| !n.trim().is_empty()).collect();
            if !notes.is_empty() {
                body.push_str(&format!("Chuẩn bị: {}\n", notes.join(" · ")));
            }
        }
    } else {
        title = if single {
            format!("📣 Đến giờ đăng: {}", first.item.title)
        } else {
            format!("📣 Có {} video cần đăng", items.len())
        };
        body.push_str(&format!("{} ({})\n", when_vi(at), until(at)));
        for d in items {
            if !single {
                body.push_str(&format!("\n• {}\n", d.item.title));
            }
            if !d.item.platforms.is_empty() {
                body.push_str(&format!("Đăng lên: {}\n", platforms_vi(&d.item.platforms)));
            }
            let caption = d.item.script["caption"].as_str().unwrap_or("").trim();
            if !caption.is_empty() {
                body.push_str(&format!("Caption:\n{caption}\n"));
            }
            let tags: Vec<String> = d.item.script["hashtags"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|t| t.as_str())
                .map(|t| if t.starts_with('#') { t.to_string() } else { format!("#{t}") })
                .collect();
            if !tags.is_empty() {
                body.push_str(&format!("{}\n", tags.join(" ")));
            }
        }
    }
    let mut actions = Vec::new();
    if single {
        actions.push(Action::Done(first.reminder_id));
    }
    actions.push(Action::Snooze(batch_id));
    if single {
        actions.push(Action::Tomorrow(first.reminder_id));
    }
    let item_id = if single { Some(first.item.id) } else { None };
    Notice { title, body: body.trim_end().to_string(), item_id, kind: kind.into(), actions, link: app_url(state, item_id), dedupe: String::new() }
}

#[derive(sqlx::FromRow)]
struct Target {
    id: Uuid,
    channel: String,
    address: String,
    label: String,
    page_id: Option<String>,
    last_inbound_at: Option<DateTime<Utc>>,
}

/// Sends a notice to one person: always in the app, and to every place they
/// receive this kind of notice at. Returns one delivery record per place.
/// `seen` holds the places already sent the same notice in this pass.
async fn deliver(state: &AppState, tenant_id: Uuid, user_id: Uuid, notice: &Notice, seen: &mut HashSet<String>) -> Vec<Value> {
    let mut out = Vec::new();
    let in_app = sqlx::query("INSERT INTO notifications (tenant_id, user_id, item_id, title, body) VALUES ($1, $2, $3, $4, $5)")
        .bind(tenant_id)
        .bind(user_id)
        .bind(notice.item_id)
        .bind(&notice.title)
        .bind(&notice.body)
        .execute(&state.db)
        .await;
    out.push(json!({ "channel": "app", "ok": in_app.is_ok(), "error": in_app.err().map(|e| e.to_string()) }));

    let targets: Vec<Target> = match sqlx::query_as(
        "SELECT id, channel, address, label, page_id, last_inbound_at FROM notify_targets
         WHERE user_id = $1 AND NOT paused AND ($2 = 'test' OR $2 = ANY(kinds))
         ORDER BY created_at",
    )
    .bind(user_id)
    .bind(&notice.kind)
    .fetch_all(&state.db)
    .await
    {
        Ok(rows) => rows,
        Err(e) => {
            tracing::error!(error = %e, "could not load notify targets");
            return out;
        }
    };
    for target in targets {
        out.push(send_to(state, &target, notice, seen).await);
    }
    out
}

async fn send_to(state: &AppState, target: &Target, notice: &Notice, seen: &mut HashSet<String>) -> Value {
    let place = format!("{}|{}|{}", target.channel, target.page_id.as_deref().unwrap_or(""), target.address);
    if !notice.dedupe.is_empty() && !seen.insert(format!("{place}|{}", notice.dedupe)) {
        return json!({ "channel": target.channel, "target": target.id, "label": target.label, "ok": true, "shared": true, "error": null });
    }
    let result = match target.channel.as_str() {
        "messenger" if !window_open(target.last_inbound_at) => Err("ngoài 24 giờ của Messenger (người nhận chưa nhắn lại)".to_string()),
        "messenger" => match messenger_token(state, target.page_id.as_deref()).await {
            Ok(token) => messenger_notice(state, &token, &target.address, notice).await,
            Err(e) => Err(e),
        },
        "telegram" if !telegram_enabled(state) => Err("bot Telegram chưa được cấu hình".to_string()),
        "telegram" => telegram_notice(state, &target.address, notice).await,
        "email" if !email_enabled(state) => Err("chưa cấu hình gửi email".to_string()),
        "email" => send_email(state, &target.address, &notice.title, &email_text(notice)).await,
        _ => Err("kênh không hỗ trợ".to_string()),
    };
    let saved = match &result {
        Ok(()) => sqlx::query("UPDATE notify_targets SET last_sent_at = now(), last_error = NULL, last_error_at = NULL WHERE id = $1")
            .bind(target.id)
            .execute(&state.db)
            .await,
        Err(e) => {
            tracing::warn!(channel = %target.channel, error = %e, "notice not delivered");
            sqlx::query("UPDATE notify_targets SET last_error = $2, last_error_at = now() WHERE id = $1")
                .bind(target.id)
                .bind(cut(e, 300))
                .execute(&state.db)
                .await
        }
    };
    if let Err(e) = saved {
        tracing::error!(error = %e, "could not record delivery");
    }
    json!({ "channel": target.channel, "target": target.id, "label": target.label, "ok": result.is_ok(), "error": result.err() })
}

fn window_open(last_inbound: Option<DateTime<Utc>>) -> bool {
    last_inbound.is_some_and(|at| Utc::now() - at < chrono::Duration::hours(24) - chrono::Duration::minutes(5))
}

fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max - 1).collect();
    out.push('…');
    out
}

fn plain_text(notice: &Notice, max: usize) -> String {
    let tail = if notice.link.is_empty() { String::new() } else { format!("\n\nXem chi tiết: {}", notice.link) };
    let head = format!("{}\n{}", notice.title, notice.body);
    format!("{}{tail}", cut(&head, max.saturating_sub(tail.chars().count())))
}

fn email_text(notice: &Notice) -> String {
    format!("{}\n\n— Halocom AI", plain_text(notice, 20_000))
}

// ---------- Messenger ----------

/// The token of the Page a Messenger notice goes out from: the platform's
/// reminder Page (`None`) or one of the shop's own connected Pages.
async fn messenger_token(state: &AppState, page: Option<&str>) -> Result<String, String> {
    match page {
        None if messenger_enabled(state) => Ok(page_token(state)),
        None => Err("Trang nhắc lịch của Halocom chưa được cấu hình".into()),
        Some(page) => {
            let row: Option<(String,)> = sqlx::query_as("SELECT access_token FROM channels WHERE kind = 'messenger' AND external_id = $1")
                .bind(page)
                .fetch_optional(&state.db)
                .await
                .map_err(|_| "lỗi đọc dữ liệu".to_string())?;
            row.map(|(t,)| t).ok_or_else(|| "Trang của shop đã bị gỡ kết nối".to_string())
        }
    }
}

async fn graph_post(state: &AppState, token: &str, path: &str, body: Value) -> Result<Value, String> {
    let url = format!("{}/{path}", state.cfg.fb_graph_url.trim_end_matches('/'));
    for attempt in 1..=2 {
        let resp = state
            .http
            .post(&url)
            .query(&[("access_token", token)])
            .json(&body)
            .timeout(Duration::from_secs(15))
            .send()
            .await;
        match resp {
            Ok(resp) if resp.status().is_success() => return Ok(resp.json().await.unwrap_or(Value::Null)),
            Ok(resp) => {
                let status = resp.status();
                let detail: Value = resp.json().await.unwrap_or(Value::Null);
                let message = detail["error"]["message"].as_str().unwrap_or("").to_string();
                if status.is_server_error() && attempt == 1 {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    continue;
                }
                return Err(format!("Messenger trả về {status}: {message}"));
            }
            Err(e) if attempt == 1 => {
                tracing::warn!(error = %e, "messenger request failed, retrying");
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            Err(e) => return Err(format!("không gọi được Messenger: {e}")),
        }
    }
    Err("không gọi được Messenger".into())
}

async fn messenger_text(state: &AppState, token: &str, psid: &str, text: &str, actions: &[Action], kind: &str, response: bool) -> Result<(), String> {
    let mut message = json!({ "text": cut(text, MESSENGER_MAX_CHARS) });
    if !actions.is_empty() {
        message["quick_replies"] = json!(actions
            .iter()
            .map(|a| json!({ "content_type": "text", "title": a.label(kind), "payload": a.payload() }))
            .collect::<Vec<_>>());
    }
    let body = json!({
        "recipient": { "id": psid },
        "messaging_type": if response { "RESPONSE" } else { "UPDATE" },
        "message": message,
    });
    graph_post(state, token, "me/messages", body).await.map(|_| ())
}

async fn messenger_notice(state: &AppState, token: &str, psid: &str, notice: &Notice) -> Result<(), String> {
    messenger_text(state, token, psid, &plain_text(notice, MESSENGER_MAX_CHARS), &notice.actions, &notice.kind, false).await
}

/// The "Get started" button (needed for m.me links with a ref to work for new chats) and greeting.
async fn setup_messenger_profile(state: &AppState) {
    let body = json!({
        "get_started": { "payload": "HC|start" },
        "greeting": [{ "locale": "default", "text": "Kênh nhắc lịch quay và đăng video của Halocom AI." }],
    });
    if let Err(e) = graph_post(state, &page_token(state), "me/messenger_profile", body).await {
        tracing::warn!(error = %e, "could not set up the notification Page's Messenger profile");
    }
}

/// Checks the notification Page's token, subscribes the platform app to the
/// Page's messages and sets up the "Get started" button. For the admin page.
pub(crate) async fn connect_notify_page(state: &AppState) -> Result<String, String> {
    let (id, token) = (page_id(state), page_token(state));
    let base = state.cfg.fb_graph_url.trim_end_matches('/');
    let resp = state
        .http
        .get(format!("{base}/me"))
        .query(&[("fields", "id,name"), ("access_token", token.as_str())])
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|_| "Không gọi được Facebook.".to_string())?;
    let ok = resp.status().is_success();
    let me: Value = resp.json().await.unwrap_or(Value::Null);
    if !ok {
        return Err(format!("Page token không dùng được: {}", me["error"]["message"].as_str().unwrap_or("lỗi không rõ")));
    }
    if id_string(&me["id"]) != id {
        return Err(format!("Token này là của Trang “{}” (ID {}), không khớp Page ID đã nhập.", me["name"].as_str().unwrap_or("?"), id_string(&me["id"])));
    }
    let resp = state
        .http
        .post(format!("{base}/{id}/subscribed_apps"))
        .query(&[("subscribed_fields", "messages,messaging_postbacks,messaging_referrals"), ("access_token", token.as_str())])
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|_| "Không gọi được Facebook.".to_string())?;
    if !resp.status().is_success() {
        let detail: Value = resp.json().await.unwrap_or(Value::Null);
        return Err(format!(
            "Không đăng ký nhận tin của Trang được: {}. Token phải được tạo từ app Facebook của nền tảng.",
            detail["error"]["message"].as_str().unwrap_or("lỗi không rõ")
        ));
    }
    setup_messenger_profile(state).await;
    Ok(format!("Trang “{}” đã sẵn sàng gửi nhắc lịch.", me["name"].as_str().unwrap_or("?")))
}

fn id_string(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

/// One webhook event for the notification Page. Never reaches a shop's AI.
pub fn messenger_event(state: AppState, event: Value) {
    tokio::spawn(async move {
        if let Err(e) = handle_page_event(&state, None, &event).await {
            tracing::error!(error = ?e, "notification page event failed");
        }
    });
}

/// On a shop's own Page, only these events are for reminders: a link code
/// (from an m.me link or typed) or a tap on a reminder button. Everything
/// else is a normal message for the shop's AI.
pub fn is_shop_notify_event(event: &Value) -> bool {
    let message = &event["message"];
    if message["is_echo"] == true {
        return false;
    }
    let payload = message["quick_reply"]["payload"].as_str().or_else(|| event["postback"]["payload"].as_str()).unwrap_or("");
    let reference = event["postback"]["referral"]["ref"].as_str().or_else(|| event["referral"]["ref"].as_str()).unwrap_or("");
    let text = message["text"].as_str().unwrap_or("").trim();
    (payload.starts_with("HC|") && payload != "HC|start")
        || (reference.starts_with("HC-") && looks_like_code(reference))
        || (text.to_uppercase().starts_with("HC-") && looks_like_code(text))
}

/// A reminder event on a shop's own Page (see `is_shop_notify_event`).
pub fn shop_page_event(state: AppState, page_id: String, event: Value) {
    tokio::spawn(async move {
        if let Err(e) = handle_page_event(&state, Some(&page_id), &event).await {
            tracing::error!(error = ?e, %page_id, "shop page reminder event failed");
        }
    });
}

/// Any message from a person who gets reminders through this shop Page keeps
/// the 24-hour Messenger window open.
pub fn touch_shop_window(state: AppState, page_id: String, psid: String) {
    tokio::spawn(async move {
        let _ = sqlx::query("UPDATE notify_targets SET last_inbound_at = now() WHERE channel = 'messenger' AND address = $1 AND page_id = $2")
            .bind(&psid)
            .bind(&page_id)
            .execute(&state.db)
            .await;
    });
}

/// `page`: `None` for the platform's reminder Page, or the shop Page the event came from.
async fn handle_page_event(state: &AppState, page: Option<&str>, event: &Value) -> Result<(), AppError> {
    let psid = id_string(&event["sender"]["id"]);
    let message = &event["message"];
    let own_page = page.map(String::from).unwrap_or_else(|| page_id(state));
    if psid.is_empty() || message["is_echo"] == true || psid == own_page {
        return Ok(());
    }
    let key = match message["mid"].as_str() {
        Some(mid) => format!("notify:{mid}"),
        None => format!("notify:{psid}:{}", id_string(&event["timestamp"])),
    };
    let fresh = sqlx::query("INSERT INTO channel_events (id) VALUES ($1) ON CONFLICT DO NOTHING")
        .bind(&key)
        .execute(&state.db)
        .await?
        .rows_affected()
        == 1;
    if !fresh || (message.is_null() && event["postback"].is_null() && event["referral"].is_null()) {
        return Ok(());
    }
    let token = match messenger_token(state, page).await {
        Ok(token) => token,
        Err(e) => {
            tracing::warn!(error = %e, "no token to answer a reminder event");
            return Ok(());
        }
    };
    // Anything the person sends reopens the 24-hour window.
    let users: Vec<(Uuid,)> = sqlx::query_as(
        "UPDATE notify_targets SET last_inbound_at = now()
         WHERE channel = 'messenger' AND address = $1 AND page_id IS NOT DISTINCT FROM $2 RETURNING user_id",
    )
    .bind(&psid)
    .bind(page)
    .fetch_all(&state.db)
    .await?;
    let users: Vec<Uuid> = users.into_iter().map(|(id,)| id).collect();

    let text = message["text"].as_str().unwrap_or("").trim().to_string();
    let reference = event["postback"]["referral"]["ref"]
        .as_str()
        .or_else(|| event["referral"]["ref"].as_str())
        .map(String::from)
        .filter(|r| looks_like_code(r))
        .or_else(|| looks_like_code(&text).then(|| text.clone()));
    let payload = message["quick_reply"]["payload"].as_str().or_else(|| event["postback"]["payload"].as_str()).unwrap_or("");

    let reply = if let Some(code) = reference {
        let label = messenger_name(state, &token, &psid).await.unwrap_or_default();
        redeem(state, &code, "messenger", &psid, &label, page, "private").await
    } else if payload.starts_with("HC|") && payload != "HC|start" {
        handle_action(state, &users, payload).await
    } else if users.is_empty() {
        "Đây là kênh nhắc lịch của Halocom AI. Để nhận nhắc lịch quay và đăng video, mở Halocom AI, vào mục Thông báo và bấm “Thêm nơi nhận”.".into()
    } else if is_agenda_request(&text) || payload == "HC|start" {
        agenda_text(state, &users, 7).await?
    } else {
        "Mình là kênh nhắc lịch của Halocom AI. Gõ “lịch” để xem lịch 7 ngày tới. Muốn thêm hoặc đổi lịch, bạn nhắn cho trợ lý trong mục Lịch nội dung nhé.".into()
    };
    let keep = if users.is_empty() && !reply.starts_with("Đã kết nối") { vec![] } else { vec![Action::KeepAlive] };
    if let Err(e) = messenger_text(state, &token, &psid, &reply, &keep, "", true).await {
        tracing::warn!(error = %e, "could not answer a reminder event");
    }
    Ok(())
}

async fn messenger_name(state: &AppState, token: &str, psid: &str) -> Option<String> {
    let url = format!("{}/{psid}", state.cfg.fb_graph_url.trim_end_matches('/'));
    let resp = state
        .http
        .get(url)
        .query(&[("fields", "name"), ("access_token", token)])
        .timeout(Duration::from_secs(4))
        .send()
        .await
        .ok()?;
    let profile: Value = resp.error_for_status().ok()?.json().await.ok()?;
    profile["name"].as_str().map(String::from)
}

fn looks_like_code(text: &str) -> bool {
    let code = normalize_code(text);
    code.len() == 10 && code.bytes().all(|b| CODE_ALPHABET.contains(&b))
}

fn is_agenda_request(text: &str) -> bool {
    let t = text.trim().trim_start_matches('/').to_lowercase();
    matches!(t.as_str(), "lịch" | "lich" | "lịch hôm nay" | "lich hom nay" | "xem lịch" | "xem lich" | "agenda")
}

// ---------- Telegram ----------

const MIGRATED: &str = "migrated:";

/// Telegram's usual refusals, in words a shop owner understands.
fn telegram_reason(description: &str) -> String {
    let d = description.to_lowercase();
    if d.contains("kicked") || d.contains("not a member") {
        "bot đã bị xoá khỏi nhóm, hãy thêm lại bot hoặc gỡ nơi nhận này".into()
    } else if d.contains("blocked by the user") {
        "người nhận đã chặn bot, hãy bỏ chặn rồi bấm Start".into()
    } else if d.contains("chat not found") {
        "không tìm thấy cuộc trò chuyện, hãy kết nối lại".into()
    } else {
        description.to_string()
    }
}

/// The bot's @username, with the token it belongs to (the admin may change the token).
static TELEGRAM_BOT: Mutex<Option<(String, String)>> = Mutex::new(None);

fn telegram_token(state: &AppState) -> String {
    state.settings.read().unwrap().telegram_bot_token.clone()
}

fn telegram_url(state: &AppState, method: &str) -> String {
    format!("{}/bot{}/{method}", state.cfg.telegram_api_url.trim_end_matches('/'), telegram_token(state))
}

async fn telegram_call(state: &AppState, method: &str, body: Value, timeout: Duration) -> Result<Value, String> {
    let resp = state
        .http
        .post(telegram_url(state, method))
        .json(&body)
        .timeout(timeout)
        .send()
        .await
        // The URL holds the bot token: never put the reqwest error (which includes it) in logs.
        .map_err(|e| format!("không gọi được Telegram ({})", if e.is_timeout() { "hết thời gian chờ" } else { "lỗi mạng" }))?;
    let data: Value = resp.json().await.map_err(|_| "Telegram trả về dữ liệu lạ".to_string())?;
    if data["ok"] == true {
        Ok(data["result"].clone())
    } else if let Some(to) = data["parameters"]["migrate_to_chat_id"].as_i64() {
        // A group became a supergroup and has a new id.
        Err(format!("{MIGRATED}{to}"))
    } else {
        Err(format!("Telegram: {}", telegram_reason(data["description"].as_str().unwrap_or("lỗi không rõ"))))
    }
}

async fn telegram_username(state: &AppState) -> Option<String> {
    let token = telegram_token(state);
    if let Some((cached_token, name)) = TELEGRAM_BOT.lock().unwrap().as_ref() {
        if *cached_token == token {
            return Some(name.clone());
        }
    }
    let me = telegram_call(state, "getMe", json!({}), Duration::from_secs(10)).await.ok()?;
    let name = me["username"].as_str()?.to_string();
    *TELEGRAM_BOT.lock().unwrap() = Some((token, name.clone()));
    Some(name)
}

/// For the admin page: is the bot token valid, and which bot is it?
pub(crate) async fn check_telegram(state: &AppState) -> Result<String, String> {
    let me = telegram_call(state, "getMe", json!({}), Duration::from_secs(10)).await?;
    let name = me["username"].as_str().unwrap_or_default().to_string();
    *TELEGRAM_BOT.lock().unwrap() = Some((telegram_token(state), name.clone()));
    Ok(format!("Bot @{name} đang hoạt động."))
}

async fn telegram_send(state: &AppState, chat_id: &str, text: &str, actions: &[Action], kind: &str, link: &str) -> Result<(), String> {
    let mut rows: Vec<Value> = Vec::new();
    if !actions.is_empty() {
        rows.push(json!(actions.iter().map(|a| json!({ "text": a.label(kind), "callback_data": a.payload() })).collect::<Vec<_>>()));
    }
    // Telegram only accepts public https links on buttons.
    if link.starts_with("https://") {
        rows.push(json!([{ "text": "Mở trong Halocom AI", "url": link }]));
    }
    let mut body = json!({ "chat_id": chat_id, "text": cut(text, TELEGRAM_MAX_CHARS), "disable_web_page_preview": true });
    if !rows.is_empty() {
        body["reply_markup"] = json!({ "inline_keyboard": rows });
    }
    for attempt in 1..=3 {
        match telegram_call(state, "sendMessage", body.clone(), Duration::from_secs(15)).await {
            Ok(_) => return Ok(()),
            Err(e) if attempt < 3 && e.starts_with(MIGRATED) => {
                let to = e.trim_start_matches(MIGRATED).to_string();
                let from = body["chat_id"].as_str().unwrap_or_default().to_string();
                let _ = sqlx::query("UPDATE notify_targets SET address = $2 WHERE channel = 'telegram' AND address = $1")
                    .bind(&from)
                    .bind(&to)
                    .execute(&state.db)
                    .await;
                body["chat_id"] = json!(to);
            }
            Err(e) if attempt == 1 && e.starts_with("không gọi được") => tokio::time::sleep(Duration::from_secs(2)).await,
            Err(e) => return Err(e),
        }
    }
    Err("không gọi được Telegram".into())
}

async fn telegram_notice(state: &AppState, chat_id: &str, notice: &Notice) -> Result<(), String> {
    let text = format!("{}\n{}", notice.title, notice.body);
    telegram_send(state, chat_id, &text, &notice.actions, &notice.kind, &notice.link).await
}

/// Long polling: works behind NAT and without a public URL. One instance only.
/// Idles while no token is set and starts over when the admin changes it.
async fn telegram_loop(state: AppState) {
    let mut offset: i64 = 0;
    let mut polling = String::new();
    loop {
        let token = telegram_token(&state);
        if token.is_empty() {
            polling.clear();
            tokio::time::sleep(Duration::from_secs(10)).await;
            continue;
        }
        if token != polling {
            if telegram_username(&state).await.is_none() {
                tracing::warn!("telegram getMe failed; check the bot token");
                tokio::time::sleep(Duration::from_secs(30)).await;
                continue;
            }
            polling = token;
            offset = 0;
        }
        let body = json!({ "offset": offset, "timeout": 50, "allowed_updates": ["message", "callback_query", "my_chat_member"] });
        let updates = match telegram_call(&state, "getUpdates", body, Duration::from_secs(65)).await {
            Ok(Value::Array(updates)) => updates,
            Ok(_) => Vec::new(),
            Err(e) => {
                tracing::warn!(error = %e, "telegram polling failed");
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            }
        };
        for update in updates {
            offset = offset.max(update["update_id"].as_i64().unwrap_or(0) + 1);
            if let Err(e) = handle_telegram_update(&state, &update).await {
                tracing::error!(error = ?e, "telegram update failed");
            }
        }
    }
}

async fn handle_telegram_update(state: &AppState, update: &Value) -> Result<(), AppError> {
    if let Some(callback) = update.get("callback_query") {
        let chat_id = id_string(&callback["message"]["chat"]["id"]);
        let users = telegram_users(state, &chat_id).await?;
        let data = callback["data"].as_str().unwrap_or("");
        let reply = if users.is_empty() {
            "Tài khoản Telegram này chưa được nối với Halocom AI.".to_string()
        } else {
            handle_action(state, &users, data).await
        };
        let _ = telegram_call(
            state,
            "answerCallbackQuery",
            json!({ "callback_query_id": callback["id"], "text": cut(&reply, 190) }),
            Duration::from_secs(10),
        )
        .await;
        if !chat_id.is_empty() {
            let _ = telegram_send(state, &chat_id, &reply, &[], "", "").await;
        }
        return Ok(());
    }
    // The bot was removed from a group (or blocked): say so on the settings page.
    if let Some(member) = update.get("my_chat_member") {
        let chat_id = id_string(&member["chat"]["id"]);
        let status = member["new_chat_member"]["status"].as_str().unwrap_or("");
        if matches!(status, "left" | "kicked") && !chat_id.is_empty() {
            let reason = if member["chat"]["type"] == "private" { "người nhận đã chặn bot, hãy bỏ chặn rồi bấm Start" } else { "bot đã bị xoá khỏi nhóm, hãy thêm lại bot hoặc gỡ nơi nhận này" };
            sqlx::query("UPDATE notify_targets SET last_error = $2, last_error_at = now() WHERE channel = 'telegram' AND address = $1")
                .bind(&chat_id)
                .bind(reason)
                .execute(&state.db)
                .await?;
        }
        return Ok(());
    }
    let message = &update["message"];
    let chat_id = id_string(&message["chat"]["id"]);
    let chat_type = message["chat"]["type"].as_str().unwrap_or("");
    if chat_id.is_empty() || !matches!(chat_type, "private" | "group" | "supergroup") {
        return Ok(());
    }
    let group = chat_type != "private";
    let text = message["text"].as_str().unwrap_or("").trim();
    let (command, argument) = split_command(text);
    // In groups, only commands meant for this bot (privacy mode delivers little else anyway).
    if group && command.is_empty() {
        return Ok(());
    }
    let users = telegram_users(state, &chat_id).await?;
    let reply = if command == "start" && !argument.is_empty() {
        let label = if group {
            message["chat"]["title"].as_str().unwrap_or("Nhóm Telegram").to_string()
        } else {
            let from = &message["from"];
            from["username"]
                .as_str()
                .map(|u| format!("@{u}"))
                .unwrap_or_else(|| from["first_name"].as_str().unwrap_or("").to_string())
        };
        redeem(state, argument, "telegram", &chat_id, &label, None, if group { "group" } else { "private" }).await
    } else if group && users.is_empty() {
        "Nhóm này chưa nhận nhắc lịch. Trong Halocom AI, vào Thông báo → Thêm nơi nhận → Nhóm Telegram.".into()
    } else if group && !matches!(command.as_str(), "lich" | "lịch" | "start") {
        return Ok(());
    } else if users.is_empty() {
        "Xin chào! Đây là bot nhắc lịch của Halocom AI. Để kết nối, mở Halocom AI, vào mục Thông báo và bấm “Kết nối Telegram”.".into()
    } else if is_agenda_request(text) || command == "start" || command == "lich" {
        agenda_text(state, &users, 7).await?
    } else {
        "Gõ /lich để xem lịch 7 ngày tới. Muốn thêm hoặc đổi lịch, bạn nhắn cho trợ lý trong mục Lịch nội dung của Halocom AI nhé.".into()
    };
    if let Err(e) = telegram_send(state, &chat_id, &reply, &[], "", "").await {
        tracing::warn!(error = %e, "could not answer on Telegram");
    }
    Ok(())
}

/// "/start@halocom_bot HC-ABC" → ("start", "HC-ABC"). Not a command → ("", "").
fn split_command(text: &str) -> (String, &str) {
    let Some(rest) = text.strip_prefix('/') else { return (String::new(), "") };
    let (head, argument) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    let name = head.split('@').next().unwrap_or("").to_lowercase();
    (name, argument.trim())
}

async fn telegram_users(state: &AppState, chat_id: &str) -> Result<Vec<Uuid>, AppError> {
    let rows: Vec<(Uuid,)> = sqlx::query_as("SELECT user_id FROM notify_targets WHERE channel = 'telegram' AND address = $1")
        .bind(chat_id)
        .fetch_all(&state.db)
        .await?;
    Ok(rows.into_iter().map(|(id,)| id).collect())
}

// ---------- email ----------

async fn send_email(state: &AppState, to: &str, subject: &str, text: &str) -> Result<(), String> {
    let (key, from) = {
        let s = state.settings.read().unwrap();
        (s.resend_api_key.clone(), s.email_from.clone())
    };
    let body = json!({ "from": from, "to": [to], "subject": subject, "text": text });
    for attempt in 1..=2 {
        let resp = state
            .http
            .post(format!("{}/emails", state.cfg.resend_api_url.trim_end_matches('/')))
            .bearer_auth(&key)
            .json(&body)
            .timeout(Duration::from_secs(15))
            .send()
            .await;
        match resp {
            Ok(resp) if resp.status().is_success() => return Ok(()),
            Ok(resp) if resp.status().is_server_error() && attempt == 1 => tokio::time::sleep(Duration::from_secs(2)).await,
            Ok(resp) => {
                let status = resp.status();
                let detail: Value = resp.json().await.unwrap_or(Value::Null);
                return Err(format!("email bị từ chối ({status}): {}", detail["message"].as_str().unwrap_or("")));
            }
            Err(_) if attempt == 1 => tokio::time::sleep(Duration::from_secs(2)).await,
            Err(e) => return Err(format!("không gửi được email: {e}")),
        }
    }
    Err("không gửi được email".into())
}

/// For the admin page: is the Resend key valid, and is the sender's domain verified?
pub(crate) async fn check_email(state: &AppState) -> Result<String, String> {
    let (key, from) = {
        let s = state.settings.read().unwrap();
        (s.resend_api_key.clone(), s.email_from.clone())
    };
    let domain = from.rsplit('@').next().unwrap_or("").trim_end_matches('>').trim().to_lowercase();
    let resp = state
        .http
        .get(format!("{}/domains", state.cfg.resend_api_url.trim_end_matches('/')))
        .bearer_auth(&key)
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|_| "Không gọi được Resend.".to_string())?;
    let status = resp.status();
    let data: Value = resp.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        // A "sending access" key cannot list domains but is fine for sending.
        if data["name"] == "restricted_api_key" {
            return Ok(format!("Key hợp lệ (chỉ có quyền gửi). Hãy chắc tên miền {domain} đã được xác minh trên Resend."));
        }
        return Err(format!("Key Resend không dùng được: {}", data["message"].as_str().unwrap_or("lỗi không rõ")));
    }
    let found = data["data"].as_array().into_iter().flatten().find(|d| d["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(&domain)));
    match found {
        Some(d) if d["status"] == "verified" => Ok(format!("Key hợp lệ, tên miền {domain} đã xác minh.")),
        Some(d) => Err(format!("Tên miền {domain} chưa xác minh xong trên Resend (trạng thái: {}).", d["status"].as_str().unwrap_or("?"))),
        None => Err(format!("Tên miền {domain} của email gửi đi chưa được thêm vào Resend.")),
    }
}

// ---------- linking and actions ----------

async fn redeem(state: &AppState, raw_code: &str, channel: &str, address: &str, label: &str, page: Option<&str>, chat_type: &str) -> String {
    let result: Result<Option<(Uuid, Uuid, String)>, sqlx::Error> = sqlx::query_as(
        "WITH link AS (DELETE FROM notify_links WHERE code_hash = $1 AND channel = $2 AND expires_at > now() RETURNING user_id)
         SELECT u.id, u.tenant_id, u.username FROM link JOIN users u ON u.id = link.user_id",
    )
    .bind(hash_key(&normalize_code(raw_code)))
    .bind(channel)
    .fetch_optional(&state.db)
    .await;
    let (user_id, tenant_id, username) = match result {
        Ok(Some(row)) => row,
        Ok(None) => {
            // The same code can arrive twice (m.me link and the typed code): already done is fine.
            let linked: Option<(Uuid,)> = sqlx::query_as(
                "SELECT id FROM notify_targets WHERE channel = $1 AND address = $2 AND page_id IS NOT DISTINCT FROM $3
                   AND created_at > now() - interval '30 minutes'",
            )
            .bind(channel)
            .bind(address)
            .bind(page)
            .fetch_optional(&state.db)
            .await
            .ok()
            .flatten();
            return if linked.is_some() {
                "Đã kết nối rồi nhé. Lịch quay và đăng video sẽ được nhắc ở đây.".into()
            } else {
                "Mã kết nối không đúng hoặc đã hết hạn. Bạn vào Halocom AI, mục Thông báo, bấm Thêm nơi nhận để lấy mã mới nhé.".into()
            };
        }
        Err(e) => {
            tracing::error!(error = %e, "could not redeem link code");
            return "Có lỗi khi kết nối, bạn thử lại sau ít phút nhé.".into();
        }
    };
    let saved = sqlx::query(
        "INSERT INTO notify_targets (id, tenant_id, user_id, channel, address, label, last_inbound_at, page_id, chat_type)
         VALUES ($1, $2, $3, $4, $5, $6, now(), $7, $8)
         ON CONFLICT (user_id, channel, address, (COALESCE(page_id, '')))
         DO UPDATE SET label = EXCLUDED.label, last_inbound_at = now(), paused = false, last_error = NULL",
    )
    .bind(Uuid::new_v4())
    .bind(tenant_id)
    .bind(user_id)
    .bind(channel)
    .bind(address)
    .bind(label.chars().take(120).collect::<String>())
    .bind(page)
    .bind(chat_type)
    .execute(&state.db)
    .await;
    if let Err(e) = saved {
        tracing::error!(error = %e, "could not save notify target");
        return "Có lỗi khi kết nối, bạn thử lại sau ít phút nhé.".into();
    }
    let name = match (channel, chat_type) {
        ("messenger", _) => "Messenger",
        (_, "group") => "nhóm Telegram",
        _ => "Telegram",
    };
    let _ = sqlx::query("INSERT INTO notifications (tenant_id, user_id, title, body) VALUES ($1, $2, $3, $4)")
        .bind(tenant_id)
        .bind(user_id)
        .bind(format!("Đã kết nối {name}"))
        .bind(format!("Lịch quay và đăng video sẽ được nhắc qua {name}{}.", if label.is_empty() { String::new() } else { format!(" ({label})") }))
        .execute(&state.db)
        .await;
    let mut reply = if chat_type == "group" {
        format!("Đã kết nối nhóm này với tài khoản {username} trên Halocom AI. Từ giờ lịch quay và đăng video sẽ được nhắc trong nhóm. Gõ /lich để xem lịch 7 ngày tới.")
    } else {
        format!("Đã kết nối với tài khoản {username} trên Halocom AI. Từ giờ mình sẽ nhắc bạn lịch quay và đăng video ở đây.")
    };
    if channel == "messenger" {
        reply.push_str(" Lưu ý: Messenger chỉ cho mình nhắn trong 24 giờ kể từ tin cuối bạn gửi, nên thỉnh thoảng bạn bấm nút trả lời nhanh giúp mình nhé.");
    }
    reply
}

/// A button pressed on a reminder (Messenger quick reply or Telegram button).
async fn handle_action(state: &AppState, users: &[Uuid], payload: &str) -> String {
    match run_action(state, users, payload).await {
        Ok(reply) => reply,
        Err(e) => {
            tracing::error!(error = ?e, %payload, "reminder action failed");
            "Có lỗi khi xử lý, bạn thử lại hoặc mở Halocom AI để cập nhật nhé.".into()
        }
    }
}

async fn run_action(state: &AppState, users: &[Uuid], payload: &str) -> Result<String, AppError> {
    let mut parts = payload.split('|');
    let (_, action, id) = (parts.next(), parts.next().unwrap_or(""), parts.next().and_then(|s| Uuid::parse_str(s).ok()));
    if action == "k" {
        return Ok("Cảm ơn bạn! Mình sẽ tiếp tục nhắc lịch qua đây.".into());
    }
    let Some(id) = id else {
        return Ok("Nút này không còn dùng được.".into());
    };
    match action {
        "s" => {
            let snoozed = sqlx::query(
                "INSERT INTO reminders (id, tenant_id, item_id, user_id, kind, event_at, due_at, snoozed)
                 SELECT gen_random_uuid(), tenant_id, item_id, user_id, kind, event_at, now() + interval '1 hour', true
                 FROM reminders WHERE batch_id = $1 AND user_id = ANY($2)",
            )
            .bind(id)
            .bind(users)
            .execute(&state.db)
            .await?;
            Ok(if snoozed.rows_affected() > 0 { "Ok, 1 giờ nữa mình nhắc lại nhé.".into() } else { "Lời nhắc này không còn nữa.".into() })
        }
        "d" | "t" => {
            let found: Option<(Uuid, Uuid, String)> =
                sqlx::query_as("SELECT tenant_id, item_id, kind FROM reminders WHERE id = $1 AND user_id = ANY($2)")
                    .bind(id)
                    .bind(users)
                    .fetch_optional(&state.db)
                    .await?;
            let Some((tenant_id, item_id, kind)) = found else {
                return Ok("Lời nhắc này không còn nữa.".into());
            };
            let item = match crate::content::owned_item(state, tenant_id, item_id).await {
                Ok(item) => item,
                Err(AppError::NotFound) => return Ok("Video này đã bị xoá khỏi lịch.".into()),
                Err(e) => return Err(e),
            };
            if action == "d" {
                let status = if kind == "shoot" { "shot" } else { "posted" };
                sqlx::query("UPDATE content_items SET status = $2, updated_at = now() WHERE id = $1")
                    .bind(item_id)
                    .bind(status)
                    .execute(&state.db)
                    .await?;
                reschedule(state, item_id).await?;
                let done = if kind == "shoot" { "đã quay xong" } else { "đã đăng" };
                return Ok(format!("Đã đánh dấu “{}” là {done}. 👍", item.title));
            }
            // Move this step a day later; posting moves along if it would come before the shoot.
            let day = chrono::Duration::days(1);
            let (mut shoot_at, mut publish_at) = (item.shoot_at, item.publish_at);
            if kind == "shoot" {
                shoot_at = shoot_at.map(|t| t + day);
                if let (Some(s), Some(p)) = (shoot_at, publish_at) {
                    if p < s {
                        publish_at = Some(p + day);
                    }
                }
            } else {
                publish_at = publish_at.map(|t| t + day);
            }
            sqlx::query("UPDATE content_items SET shoot_at = $2, publish_at = $3, updated_at = now() WHERE id = $1")
                .bind(item_id)
                .bind(shoot_at)
                .bind(publish_at)
                .execute(&state.db)
                .await?;
            reschedule(state, item_id).await?;
            let moved = if kind == "shoot" { shoot_at } else { publish_at };
            let what = if kind == "shoot" { "quay" } else { "đăng" };
            Ok(format!("Đã dời lịch {what} “{}” sang {}.", item.title, moved.map(when_vi).unwrap_or_default()))
        }
        _ => Ok("Nút này không còn dùng được.".into()),
    }
}

/// The next `days` days for these people (all in one shop), as a chat message.
async fn agenda_text(state: &AppState, users: &[Uuid], days: i64) -> Result<String, AppError> {
    let rows: Vec<(String, String, DateTime<Utc>)> = sqlx::query_as(
        "SELECT * FROM (
             SELECT 'Quay' AS what, i.title, i.shoot_at AS at FROM content_items i
             WHERE i.tenant_id IN (SELECT tenant_id FROM users WHERE id = ANY($1))
               AND i.status IN ('idea', 'planned') AND i.shoot_at BETWEEN now() AND now() + make_interval(days => $2::int)
             UNION ALL
             SELECT 'Đăng', i.title, i.publish_at FROM content_items i
             WHERE i.tenant_id IN (SELECT tenant_id FROM users WHERE id = ANY($1))
               AND i.status NOT IN ('posted', 'skipped') AND i.publish_at BETWEEN now() AND now() + make_interval(days => $2::int)
         ) x ORDER BY at LIMIT 40",
    )
    .bind(users)
    .bind(days as i32)
    .fetch_all(&state.db)
    .await?;
    if rows.is_empty() {
        return Ok(format!("{days} ngày tới chưa có lịch quay hay đăng video nào. Bạn nhờ trợ lý trong mục Lịch nội dung lên lịch nhé."));
    }
    let mut out = format!("Lịch {days} ngày tới:\n");
    let mut last_day = String::new();
    for (what, title, at) in rows {
        let local = at.with_timezone(&vn());
        let day = format!("{} {}", weekday_vi(local.weekday()), local.format("%d/%m"));
        if day != last_day {
            out.push_str(&format!("\n{day}\n"));
            last_day = day;
        }
        out.push_str(&format!("• {} {}: {}\n", local.format("%H:%M"), what, title));
    }
    Ok(out.trim_end().to_string())
}

// ---------- daily digest and Messenger renewal ----------

fn today_vn() -> (NaiveDate, u32) {
    let now = Utc::now().with_timezone(&vn());
    (now.date_naive(), now.hour())
}

async fn send_digests(state: &AppState) -> Result<(), AppError> {
    let (today, hour) = today_vn();
    // Only within three hours of the chosen hour: a digest at night is worse than none.
    let due: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT u.id, u.tenant_id FROM users u JOIN tenants t ON t.id = u.tenant_id AND t.status = 'active'
         WHERE u.daily_digest AND (u.digest_sent_on IS NULL OR u.digest_sent_on < $1)
           AND $2 >= u.digest_hour AND $2 < u.digest_hour + 3
         LIMIT 200",
    )
    .bind(today)
    .bind(hour as i32)
    .fetch_all(&state.db)
    .await?;
    let mut seen = HashSet::new();
    for (user_id, tenant_id) in due {
        sqlx::query("UPDATE users SET digest_sent_on = $2 WHERE id = $1").bind(user_id).bind(today).execute(&state.db).await?;
        let start = vn().from_local_datetime(&today.and_hms_opt(0, 0, 0).expect("midnight")).single().expect("fixed offset").with_timezone(&Utc);
        let rows: Vec<(String, String, DateTime<Utc>, Vec<String>)> = sqlx::query_as(
            "SELECT * FROM (
                 SELECT 'quay' AS what, title, shoot_at AS at, platforms FROM content_items
                 WHERE tenant_id = $1 AND status IN ('idea', 'planned') AND shoot_at >= $2 AND shoot_at < $2 + interval '2 days'
                 UNION ALL
                 SELECT 'đăng', title, publish_at, platforms FROM content_items
                 WHERE tenant_id = $1 AND status NOT IN ('posted', 'skipped') AND publish_at >= $2 AND publish_at < $2 + interval '2 days'
             ) x ORDER BY at",
        )
        .bind(tenant_id)
        .bind(start)
        .fetch_all(&state.db)
        .await?;
        let tomorrow_start = start + chrono::Duration::days(1);
        let (today_rows, tomorrow_rows): (Vec<_>, Vec<_>) = rows.into_iter().partition(|r| r.2 < tomorrow_start);
        if today_rows.is_empty() {
            continue;
        }
        let line = |(what, title, at, platforms): &(String, String, DateTime<Utc>, Vec<String>)| {
            let on = if what == "đăng" && !platforms.is_empty() { format!(" ({})", platforms_vi(platforms)) } else { String::new() };
            format!("• {} {}: {}{on}", at.with_timezone(&vn()).format("%H:%M"), what, title)
        };
        let local_today = start.with_timezone(&vn());
        let mut body = today_rows.iter().map(line).collect::<Vec<_>>().join("\n");
        if !tomorrow_rows.is_empty() {
            body.push_str("\n\nNgày mai:\n");
            body.push_str(&tomorrow_rows.iter().map(line).collect::<Vec<_>>().join("\n"));
        }
        let notice = Notice {
            title: format!("☀️ Lịch hôm nay, {} {}", weekday_vi(local_today.weekday()), local_today.format("%d/%m")),
            body,
            item_id: None,
            kind: "digest".into(),
            actions: vec![Action::KeepAlive],
            link: app_url(state, None),
            // People of one shop share a day's agenda: one copy per shared group.
            dedupe: format!("digest:{today}:{tenant_id}"),
        };
        deliver(state, tenant_id, user_id, &notice, &mut seen).await;
    }
    Ok(())
}

/// Messenger windows about to close while reminders are still ahead: ask for a tap.
async fn ask_renewals(state: &AppState) -> Result<(), AppError> {
    let (today, hour) = today_vn();
    if !(8..22).contains(&hour) {
        return Ok(());
    }
    // From 21:00, windows that would close before 08:00 tomorrow are asked now.
    let next_morning = vn()
        .from_local_datetime(&(today + chrono::Duration::days(1)).and_hms_opt(8, 0, 0).expect("8am"))
        .single()
        .expect("fixed offset")
        .with_timezone(&Utc);
    let late = hour >= 21;
    // One prompt per Messenger user, even when they linked several accounts.
    let due: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT DISTINCT t.address, t.page_id FROM notify_targets t
         WHERE t.channel = 'messenger' AND NOT t.paused
           AND t.last_inbound_at > now() - interval '23 hours 30 minutes'
           AND (t.last_inbound_at < now() - interval '20 hours'
                OR ($1 AND t.last_inbound_at + interval '24 hours' < $2))
           AND (t.renew_asked_at IS NULL OR t.renew_asked_at < t.last_inbound_at)
           AND NOT EXISTS (SELECT 1 FROM notify_targets o WHERE o.user_id = t.user_id AND o.channel <> 'messenger')
           AND EXISTS (SELECT 1 FROM reminders r WHERE r.user_id = t.user_id AND r.status = 'pending'
                       AND r.due_at > t.last_inbound_at + interval '24 hours'
                       AND r.due_at < now() + interval '7 days')
         LIMIT 100",
    )
    .bind(late)
    .bind(next_morning)
    .fetch_all(&state.db)
    .await?;
    for (psid, page) in due {
        sqlx::query("UPDATE notify_targets SET renew_asked_at = now() WHERE channel = 'messenger' AND address = $1 AND page_id IS NOT DISTINCT FROM $2")
            .bind(&psid)
            .bind(&page)
            .execute(&state.db)
            .await?;
        let Ok(token) = messenger_token(state, page.as_deref()).await else { continue };
        let text = "Bạn còn lịch quay/đăng video sắp tới. Messenger chỉ cho mình nhắn trong 24 giờ kể từ tin cuối bạn gửi, bạn bấm “👍 Tiếp tục nhắc” để mình nhắc đúng giờ nhé.";
        if let Err(e) = messenger_text(state, &token, &psid, text, &[Action::KeepAlive], "", false).await {
            tracing::warn!(error = %e, "could not send messenger renewal prompt");
        }
    }
    Ok(())
}

// ---------- settings API ----------

fn mask_email(address: &str) -> String {
    match address.split_once('@') {
        Some((name, domain)) => {
            let first: String = name.chars().take(1).collect();
            format!("{first}***@{domain}")
        }
        None => "***".into(),
    }
}

pub(crate) const NOTICE_KINDS: &[&str] = &["shoot", "publish", "digest", "video"];

#[derive(sqlx::FromRow)]
struct TargetRow {
    id: Uuid,
    channel: String,
    address: String,
    label: String,
    page_id: Option<String>,
    page_name: Option<String>,
    chat_type: String,
    kinds: Vec<String>,
    paused: bool,
    last_inbound_at: Option<DateTime<Utc>>,
    last_error: Option<String>,
    last_error_at: Option<DateTime<Utc>>,
    last_sent_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
}

/// The shop's connected Facebook Pages, which can also send reminders to staff.
async fn shop_pages(state: &AppState, tenant_id: Uuid) -> Result<Vec<(String, String)>, AppError> {
    let rows: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT DISTINCT ON (external_id) external_id, name FROM channels WHERE tenant_id = $1 AND kind = 'messenger' ORDER BY external_id, created_at",
    )
    .bind(tenant_id)
    .fetch_all(&state.db)
    .await?;
    Ok(rows.into_iter().map(|(id, name)| (id.clone(), name.unwrap_or_else(|| format!("Trang {id}")))).collect())
}

async fn settings(State(state): State<AppState>, user: User) -> Result<Json<Value>, AppError> {
    let (lead, digest, digest_hour): (i32, bool, i32) =
        sqlx::query_as("SELECT remind_lead_minutes, daily_digest, digest_hour FROM users WHERE id = $1")
            .bind(user.id)
            .fetch_one(&state.db)
            .await?;
    let targets: Vec<TargetRow> = sqlx::query_as(
        "SELECT t.id, t.channel, t.address, t.label, t.page_id,
                (SELECT c.name FROM channels c WHERE c.kind = 'messenger' AND c.external_id = t.page_id LIMIT 1) AS page_name,
                t.chat_type, t.kinds, t.paused, t.last_inbound_at, t.last_error, t.last_error_at, t.last_sent_at, t.created_at
         FROM notify_targets t WHERE t.user_id = $1 ORDER BY t.created_at",
    )
    .bind(user.id)
    .fetch_all(&state.db)
    .await?;
    let pages = shop_pages(&state, user.tenant_id).await?;
    let bot = if telegram_enabled(&state) { telegram_username(&state).await } else { None };
    Ok(Json(json!({
        "settings": { "remind_lead_minutes": lead, "daily_digest": digest, "digest_hour": digest_hour },
        "targets": targets.into_iter().map(|t| {
            let shown = match t.channel.as_str() { "email" => mask_email(&t.address), _ => t.label.clone() };
            let via = match (t.channel.as_str(), &t.page_id) {
                ("messenger", None) => "Trang Halocom Nhắc lịch".to_string(),
                ("messenger", Some(id)) => t.page_name.clone().unwrap_or_else(|| format!("Trang {id}")),
                ("telegram", _) => bot.as_ref().map(|b| format!("@{b}")).unwrap_or_else(|| "bot Telegram".into()),
                _ => String::new(),
            };
            json!({
                "id": t.id, "channel": t.channel, "label": shown, "via": via, "page_id": t.page_id,
                "group": t.chat_type == "group", "kinds": t.kinds, "paused": t.paused,
                "created_at": t.created_at, "last_sent_at": t.last_sent_at,
                "last_error": t.last_error, "last_error_at": t.last_error_at,
                "window_open": t.channel != "messenger" || window_open(t.last_inbound_at),
                "window_closes_at": t.last_inbound_at.map(|at| at + chrono::Duration::hours(24)),
            })
        }).collect::<Vec<_>>(),
        "channels": { "messenger": messenger_enabled(&state), "telegram": telegram_enabled(&state), "email": email_enabled(&state) },
        "options": {
            "messenger_platform": messenger_enabled(&state),
            "shop_pages": pages.iter().map(|(id, name)| json!({ "page_id": id, "name": name })).collect::<Vec<_>>(),
            "telegram": telegram_enabled(&state),
            "telegram_bot": bot,
            "email": email_enabled(&state),
        },
        "kinds": NOTICE_KINDS,
    })))
}

#[derive(Deserialize)]
struct TargetPatch {
    kinds: Option<Vec<String>>,
    paused: Option<bool>,
}

async fn update_target(State(state): State<AppState>, user: User, Path(id): Path<Uuid>, Json(body): Json<TargetPatch>) -> Result<StatusCode, AppError> {
    if let Some(kinds) = &body.kinds {
        if kinds.iter().any(|k| !NOTICE_KINDS.contains(&k.as_str())) {
            return Err(AppError::BadRequest("Loại thông báo không hợp lệ.".into()));
        }
    }
    let kinds = body.kinds.map(|mut k| {
        k.sort();
        k.dedup();
        k
    });
    let done = sqlx::query("UPDATE notify_targets SET kinds = COALESCE($3, kinds), paused = COALESCE($4, paused) WHERE id = $1 AND user_id = $2")
        .bind(id)
        .bind(user.id)
        .bind(kinds)
        .bind(body.paused)
        .execute(&state.db)
        .await?;
    if done.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }
    Ok(StatusCode::NO_CONTENT)
}

fn test_notice(state: &AppState) -> Notice {
    Notice {
        title: "🔔 Thử nhắc lịch".into(),
        body: format!("Nếu bạn đọc được tin này thì nhắc lịch đã hoạt động. Gửi lúc {}.", when_vi(Utc::now())),
        item_id: None,
        kind: "test".into(),
        actions: vec![Action::KeepAlive],
        link: app_url(state, None),
        dedupe: String::new(),
    }
}

/// Sends a test message to one place only.
async fn test_target(State(state): State<AppState>, user: User, Path(id): Path<Uuid>) -> Result<Json<Value>, AppError> {
    if !state.allow(&format!("notify-test:{}", user.id), 10, Duration::from_secs(600)) {
        return Err(AppError::TooManyRequests);
    }
    let target: Option<Target> = sqlx::query_as(
        "SELECT id, channel, address, label, page_id, last_inbound_at FROM notify_targets WHERE id = $1 AND user_id = $2",
    )
    .bind(id)
    .bind(user.id)
    .fetch_optional(&state.db)
    .await?;
    let target = target.ok_or(AppError::NotFound)?;
    let delivery = send_to(&state, &target, &test_notice(&state), &mut HashSet::new()).await;
    Ok(Json(delivery))
}

#[derive(Deserialize)]
struct SettingsPatch {
    remind_lead_minutes: Option<i32>,
    daily_digest: Option<bool>,
    digest_hour: Option<i32>,
}

async fn update_settings(State(state): State<AppState>, user: User, Json(body): Json<SettingsPatch>) -> Result<StatusCode, AppError> {
    if body.remind_lead_minutes.is_some_and(|m| !(0..=2880).contains(&m)) {
        return Err(AppError::BadRequest("Thời gian nhắc trước phải từ 0 đến 2880 phút.".into()));
    }
    if body.digest_hour.is_some_and(|h| !(0..=23).contains(&h)) {
        return Err(AppError::BadRequest("Giờ gửi lịch hằng ngày phải từ 0 đến 23.".into()));
    }
    sqlx::query(
        "UPDATE users SET remind_lead_minutes = COALESCE($2, remind_lead_minutes),
                          daily_digest = COALESCE($3, daily_digest),
                          digest_hour = COALESCE($4, digest_hour)
         WHERE id = $1",
    )
    .bind(user.id)
    .bind(body.remind_lead_minutes)
    .bind(body.daily_digest)
    .bind(body.digest_hour)
    .execute(&state.db)
    .await?;
    if body.remind_lead_minutes.is_some() {
        // Pending reminders keep the old lead time until recomputed.
        sqlx::query("DELETE FROM reminders WHERE user_id = $1 AND status = 'pending' AND NOT snoozed")
            .bind(user.id)
            .execute(&state.db)
            .await?;
        reschedule_tenant(&state, user.tenant_id).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct LinkRequest {
    channel: String,
    /// Messenger: send through this shop Page instead of the platform's reminder Page.
    page_id: Option<String>,
    /// Telegram: link a group chat instead of the person's own account.
    #[serde(default)]
    group: bool,
}

/// Makes sure the shop Page sends us button taps and m.me referrals, not only messages.
/// Pages connected before this feature were subscribed to messages and echoes only.
async fn subscribe_shop_page(state: &AppState, page: &str) {
    let Ok(token) = messenger_token(state, Some(page)).await else { return };
    let url = format!("{}/{page}/subscribed_apps", state.cfg.fb_graph_url.trim_end_matches('/'));
    let result = state
        .http
        .post(url)
        .query(&[("subscribed_fields", crate::facebook::PAGE_FIELDS), ("access_token", token.as_str())])
        .timeout(Duration::from_secs(15))
        .send()
        .await;
    match result {
        Ok(resp) if resp.status().is_success() => {}
        Ok(resp) => tracing::warn!(status = %resp.status(), %page, "could not extend page subscription"),
        Err(e) => tracing::warn!(error = %e, %page, "could not extend page subscription"),
    }
}

async fn new_link(state: &AppState, user: &User, channel: &str, address: Option<&str>, code: &str) -> Result<DateTime<Utc>, AppError> {
    let expires_at = Utc::now() + chrono::Duration::minutes(LINK_TTL_MINUTES);
    sqlx::query("DELETE FROM notify_links WHERE user_id = $1 AND channel = $2").bind(user.id).bind(channel).execute(&state.db).await?;
    sqlx::query("INSERT INTO notify_links (code_hash, user_id, channel, address, expires_at) VALUES ($1, $2, $3, $4, $5)")
        .bind(hash_key(code))
        .bind(user.id)
        .bind(channel)
        .bind(address)
        .bind(expires_at)
        .execute(&state.db)
        .await?;
    Ok(expires_at)
}

/// A one-time link that opens Messenger or Telegram with a code identifying this person.
async fn start_link(State(state): State<AppState>, user: User, Json(body): Json<LinkRequest>) -> Result<Json<Value>, AppError> {
    if !state.allow(&format!("notify-link:{}", user.id), 20, Duration::from_secs(3600)) {
        return Err(AppError::TooManyRequests);
    }
    let code = random_code(10);
    let url = match body.channel.as_str() {
        "messenger" if body.page_id.is_some() => {
            let page = body.page_id.clone().unwrap_or_default();
            if !shop_pages(&state, user.tenant_id).await?.iter().any(|(id, _)| *id == page) {
                return Err(AppError::BadRequest("Trang này không thuộc shop của bạn.".into()));
            }
            subscribe_shop_page(&state, &page).await;
            // The ref works when the chat opens with a "Get started" button; the prefilled
            // code works everywhere else (the person just taps send).
            format!("https://m.me/{page}?ref=HC-{code}&text=HC-{code}")
        }
        "messenger" if messenger_enabled(&state) => format!("https://m.me/{}?ref=HC-{code}", page_id(&state)),
        "telegram" if telegram_enabled(&state) => {
            let bot = telegram_username(&state).await.ok_or_else(|| AppError::Upstream("Không kết nối được tới Telegram, thử lại sau.".into()))?;
            if body.group {
                format!("https://t.me/{bot}?startgroup=HC-{code}")
            } else {
                format!("https://t.me/{bot}?start=HC-{code}")
            }
        }
        "messenger" | "telegram" => return Err(AppError::BadRequest("Kênh này chưa được quản trị viên bật.".into())),
        _ => return Err(AppError::BadRequest("Kênh không hợp lệ.".into())),
    };
    let expires_at = new_link(&state, &user, &body.channel, None, &code).await?;
    let bot = if body.channel == "telegram" { telegram_username(&state).await } else { None };
    Ok(Json(json!({ "url": url, "code": format!("HC-{code}"), "expires_at": expires_at, "bot": bot })))
}

#[derive(Deserialize)]
struct EmailRequest {
    email: String,
}

fn valid_email(email: &str) -> bool {
    let Some((name, domain)) = email.split_once('@') else { return false };
    !name.is_empty()
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && email.len() <= 200
        && !email.chars().any(|c| c.is_whitespace() || c == ',' || c == ';' || c == '<' || c == '>')
}

async fn start_email(State(state): State<AppState>, user: User, Json(body): Json<EmailRequest>) -> Result<Json<Value>, AppError> {
    if !email_enabled(&state) {
        return Err(AppError::BadRequest("Gửi email chưa được quản trị viên bật.".into()));
    }
    let email = body.email.trim().to_lowercase();
    if !valid_email(&email) {
        return Err(AppError::BadRequest("Địa chỉ email không hợp lệ.".into()));
    }
    if !state.allow(&format!("notify-email:{}", user.id), 5, Duration::from_secs(3600)) {
        return Err(AppError::TooManyRequests);
    }
    let digits: String = Uuid::new_v4().as_bytes().iter().take(6).map(|b| char::from(b'0' + b % 10)).collect();
    let expires_at = new_link(&state, &user, "email", Some(&email), &digits).await?;
    let text = format!(
        "Mã xác nhận email nhận nhắc lịch của bạn trên Halocom AI là: {digits}\n\nMã có hiệu lực trong {LINK_TTL_MINUTES} phút. Nếu bạn không yêu cầu, hãy bỏ qua email này.\n\n— Halocom AI"
    );
    send_email(&state, &email, "Mã xác nhận Halocom AI", &text).await.map_err(AppError::Upstream)?;
    Ok(Json(json!({ "sent_to": mask_email(&email), "expires_at": expires_at })))
}

#[derive(Deserialize)]
struct VerifyRequest {
    code: String,
}

async fn verify_email(State(state): State<AppState>, user: User, Json(body): Json<VerifyRequest>) -> Result<StatusCode, AppError> {
    if !state.allow(&format!("notify-verify:{}", user.id), 10, Duration::from_secs(900)) {
        return Err(AppError::TooManyRequests);
    }
    let found: Option<(Option<String>,)> = sqlx::query_as(
        "DELETE FROM notify_links WHERE code_hash = $1 AND user_id = $2 AND channel = 'email' AND expires_at > now() RETURNING address",
    )
    .bind(hash_key(body.code.trim()))
    .bind(user.id)
    .fetch_optional(&state.db)
    .await?;
    let Some((Some(address),)) = found else {
        return Err(AppError::BadRequest("Mã không đúng hoặc đã hết hạn.".into()));
    };
    sqlx::query(
        "INSERT INTO notify_targets (id, tenant_id, user_id, channel, address, label) VALUES ($1, $2, $3, 'email', $4, $4)
         ON CONFLICT (user_id, channel, address, (COALESCE(page_id, ''))) DO NOTHING",
    )
    .bind(Uuid::new_v4())
    .bind(user.tenant_id)
    .bind(user.id)
    .bind(&address)
    .execute(&state.db)
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn remove_target(State(state): State<AppState>, user: User, Path(id): Path<Uuid>) -> Result<StatusCode, AppError> {
    let done = sqlx::query("DELETE FROM notify_targets WHERE id = $1 AND user_id = $2").bind(id).bind(user.id).execute(&state.db).await?;
    if done.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn send_test(State(state): State<AppState>, user: User) -> Result<Json<Value>, AppError> {
    if !state.allow(&format!("notify-test:{}", user.id), 5, Duration::from_secs(600)) {
        return Err(AppError::TooManyRequests);
    }
    let deliveries = deliver(&state, user.tenant_id, user.id, &test_notice(&state), &mut HashSet::new()).await;
    Ok(Json(json!({ "deliveries": deliveries })))
}

// ---------- in-app notifications ----------

#[derive(Deserialize)]
struct NotificationQuery {
    limit: Option<i64>,
}

async fn list_notifications(State(state): State<AppState>, user: User, Query(q): Query<NotificationQuery>) -> Result<Json<Value>, AppError> {
    let limit = q.limit.unwrap_or(30).clamp(1, 100);
    let rows: Vec<(i64, Option<Uuid>, String, String, Option<DateTime<Utc>>, DateTime<Utc>)> = sqlx::query_as(
        "SELECT id, item_id, title, body, read_at, created_at FROM notifications WHERE user_id = $1 ORDER BY id DESC LIMIT $2",
    )
    .bind(user.id)
    .bind(limit)
    .fetch_all(&state.db)
    .await?;
    let (unread,): (i64,) = sqlx::query_as("SELECT count(*) FROM notifications WHERE user_id = $1 AND read_at IS NULL")
        .bind(user.id)
        .fetch_one(&state.db)
        .await?;
    Ok(Json(json!({
        "unread": unread,
        "items": rows.into_iter().map(|(id, item_id, title, body, read_at, created_at)| json!({
            "id": id, "item_id": item_id, "title": title, "body": body, "read": read_at.is_some(), "created_at": created_at,
        })).collect::<Vec<_>>(),
    })))
}

#[derive(Deserialize)]
struct ReadRequest {
    #[serde(default)]
    ids: Vec<i64>,
    #[serde(default)]
    all: bool,
}

async fn mark_read(State(state): State<AppState>, user: User, Json(body): Json<ReadRequest>) -> Result<StatusCode, AppError> {
    sqlx::query("UPDATE notifications SET read_at = now() WHERE user_id = $1 AND read_at IS NULL AND ($2 OR id = ANY($3))")
        .bind(user.id)
        .bind(body.all)
        .bind(&body.ids)
        .execute(&state.db)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_use_the_safe_alphabet() {
        let code = random_code(10);
        assert_eq!(code.len(), 10);
        assert!(looks_like_code(&code));
        assert!(looks_like_code(&format!("HC-{}", code.to_lowercase())));
        assert!(!looks_like_code("xin chao"));
    }

    #[test]
    fn payloads_fit_telegram_limit() {
        let id = Uuid::new_v4();
        for action in [Action::Done(id), Action::Snooze(id), Action::Tomorrow(id), Action::KeepAlive] {
            assert!(action.payload().len() <= 64);
        }
    }

    #[test]
    fn emails_are_checked_and_masked() {
        assert!(valid_email("chu.shop@gmail.com"));
        assert!(!valid_email("chu shop@gmail.com"));
        assert!(!valid_email("chushop@gmail"));
        assert_eq!(mask_email("chushop@gmail.com"), "c***@gmail.com");
    }

    #[test]
    fn messenger_window_is_24_hours() {
        assert!(window_open(Some(Utc::now() - chrono::Duration::hours(3))));
        assert!(!window_open(Some(Utc::now() - chrono::Duration::hours(25))));
        assert!(!window_open(None));
    }

    #[test]
    fn long_texts_are_cut() {
        assert_eq!(cut("abc", 5), "abc");
        assert_eq!(cut("abcdef", 4).chars().count(), 4);
    }
}
