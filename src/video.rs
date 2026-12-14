//! Auto-edited videos for calendar items: shops upload footage per scene, ask
//! for an edit, and get a finished vertical video back.
//!
//! The heavy work (ffmpeg, speech recognition, the AI edit) runs in the separate
//! `video-worker` service. It shares `MEDIA_DIR` and the database with this app:
//! this app writes `video_clips` and `video_jobs`, the worker claims jobs and
//! writes `video_renders`. Layout under `MEDIA_DIR`:
//!   {tenant}/{item}/clips/{clip}.{ext}       uploaded footage and music
//!   {tenant}/{item}/renders/{render}.mp4     finished videos (+ .jpg cover)
//!   work/{item}/                             the worker's cache

use std::path::PathBuf;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use chrono::{DateTime, Datelike, TimeZone, Utc};
use hmac::{Hmac, Mac};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use uuid::Uuid;

use crate::auth::User;
use crate::content::owned_item;
use crate::error::AppError;
use crate::AppState;

/// Upload chunks are at most this big (Cloudflare refuses requests over 100 MB).
const CHUNK_MAX: usize = 16 * 1024 * 1024;
const CLIP_MAX_BYTES: i64 = 2 * 1024 * 1024 * 1024;
const MUSIC_MAX_BYTES: i64 = 50 * 1024 * 1024;
const CLIPS_PER_ITEM: i64 = 60;
/// Footage a shop may keep on the server at once.
const TENANT_STORAGE_BYTES: i64 = 30 * 1024 * 1024 * 1024;
const VIDEO_EXTS: &[&str] = &["mp4", "mov", "m4v", "webm", "mkv", "3gp", "avi"];
const MUSIC_EXTS: &[&str] = &["mp3", "m4a", "aac", "wav", "ogg", "flac"];
/// Signed media links stay valid this long.
const LINK_HOURS: i64 = 12;
const FEEDBACK_MAX_CHARS: usize = 2000;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/content/{id}/video", get(overview))
        .route("/v1/content/{id}/clips", post(new_clip))
        .route("/v1/content/{id}/video/jobs", post(start_job))
        .route("/v1/clips/{id}", get(clip_status).patch(move_clip).delete(delete_clip))
        .route("/v1/clips/{id}/data", put(upload_chunk).layer(DefaultBodyLimit::max(CHUNK_MAX + 64 * 1024)))
        .route("/v1/video/jobs/{id}/cancel", post(cancel_job))
        .route("/media/{kind}/{id}", get(media))
}

fn media_dir(state: &AppState) -> PathBuf {
    PathBuf::from(&state.cfg.media_dir)
}

fn item_dir(state: &AppState, tenant_id: Uuid, item_id: Uuid) -> PathBuf {
    media_dir(state).join(tenant_id.to_string()).join(item_id.to_string())
}

fn clip_path(state: &AppState, tenant_id: Uuid, item_id: Uuid, clip_id: Uuid, ext: &str) -> PathBuf {
    item_dir(state, tenant_id, item_id).join("clips").join(format!("{clip_id}.{ext}"))
}

/// Removes everything stored for a calendar item (after the item is deleted).
pub fn remove_item_media(state: &AppState, tenant_id: Uuid, item_id: Uuid) {
    let dirs = [item_dir(state, tenant_id, item_id), media_dir(state).join("work").join(item_id.to_string())];
    tokio::spawn(async move {
        for dir in dirs {
            if let Err(e) = tokio::fs::remove_dir_all(&dir).await {
                if e.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!(error = %e, dir = %dir.display(), "could not remove item media");
                }
            }
        }
    });
}

/// Removes all of a shop's media (after the shop is deleted).
pub fn remove_tenant_media(state: &AppState, tenant_id: Uuid) {
    let dir = media_dir(state).join(tenant_id.to_string());
    tokio::spawn(async move {
        let _ = tokio::fs::remove_dir_all(dir).await;
    });
}

// ---------- signed media links ----------

fn link_key(state: &AppState) -> Vec<u8> {
    Sha256::digest(format!("media-links:{}", state.cfg.admin_token).as_bytes()).to_vec()
}

fn signature(state: &AppState, kind: &str, id: Uuid, exp: i64) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(&link_key(state)).expect("HMAC accepts any key length");
    mac.update(format!("{kind}:{id}:{exp}").as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

/// A link a `<video>` tag can load without the Bearer token: media cannot send headers.
fn signed_url(state: &AppState, kind: &str, id: Uuid) -> String {
    // Rounded so the same link is reused for an hour and the browser cache works.
    let exp = (Utc::now().timestamp() / 3600 + LINK_HOURS) * 3600;
    format!("/media/{kind}/{id}?exp={exp}&sig={}", signature(state, kind, id, exp))
}

#[derive(Deserialize)]
struct MediaQuery {
    exp: i64,
    sig: String,
    #[serde(default)]
    dl: Option<String>,
}

async fn media(State(state): State<AppState>, Path((kind, id)): Path<(String, Uuid)>, Query(q): Query<MediaQuery>, headers: HeaderMap) -> Result<Response, AppError> {
    let expected = signature(&state, &kind, id, q.exp);
    let valid = q.exp > Utc::now().timestamp()
        && hex::decode(&q.sig).is_ok_and(|given| {
            let mut mac = Hmac::<Sha256>::new_from_slice(&link_key(&state)).expect("HMAC accepts any key length");
            mac.update(format!("{kind}:{id}:{}", q.exp).as_bytes());
            mac.verify_slice(&given).is_ok()
        });
    if !valid || expected.is_empty() {
        return Err(AppError::Unauthorized);
    }
    let (path, content_type, name) = match kind.as_str() {
        "clip" => {
            let row: Option<(Uuid, Uuid, String, String, String)> =
                sqlx::query_as("SELECT tenant_id, item_id, ext, filename, kind FROM video_clips WHERE id = $1 AND status = 'ready'")
                    .bind(id)
                    .fetch_optional(&state.db)
                    .await?;
            let (tenant_id, item_id, ext, filename, clip_kind) = row.ok_or(AppError::NotFound)?;
            let mime = match (clip_kind.as_str(), ext.as_str()) {
                ("music", "mp3") => "audio/mpeg",
                ("music", "wav") => "audio/wav",
                ("music", "ogg") => "audio/ogg",
                ("music", _) => "audio/mp4",
                (_, "webm") => "video/webm",
                (_, "mov") => "video/quicktime",
                _ => "video/mp4",
            };
            (clip_path(&state, tenant_id, item_id, id, &ext), mime, filename)
        }
        "render" | "cover" => {
            let row: Option<(Uuid, Uuid, String)> = sqlx::query_as(
                "SELECT r.tenant_id, r.item_id, i.title FROM video_renders r JOIN content_items i ON i.id = r.item_id WHERE r.id = $1",
            )
            .bind(id)
            .fetch_optional(&state.db)
            .await?;
            let (tenant_id, item_id, title) = row.ok_or(AppError::NotFound)?;
            let ext = if kind == "render" { "mp4" } else { "jpg" };
            let dir = item_dir(&state, tenant_id, item_id).join("renders");
            (dir.join(format!("{id}.{ext}")), if kind == "render" { "video/mp4" } else { "image/jpeg" }, format!("{}.{ext}", file_stem(&title)))
        }
        _ => return Err(AppError::NotFound),
    };
    let download = q.dl.is_some().then_some(name);
    serve_file(&path, content_type, &headers, download).await
}

/// A file name made of ASCII letters, digits and dashes ("Son lì đỏ" → "son-li-do").
fn file_stem(title: &str) -> String {
    let mut out = String::new();
    for c in title.to_lowercase().chars() {
        let c = match c {
            'à' | 'á' | 'ả' | 'ã' | 'ạ' | 'ă' | 'ằ' | 'ắ' | 'ẳ' | 'ẵ' | 'ặ' | 'â' | 'ầ' | 'ấ' | 'ẩ' | 'ẫ' | 'ậ' => 'a',
            'è' | 'é' | 'ẻ' | 'ẽ' | 'ẹ' | 'ê' | 'ề' | 'ế' | 'ể' | 'ễ' | 'ệ' => 'e',
            'ì' | 'í' | 'ỉ' | 'ĩ' | 'ị' => 'i',
            'ò' | 'ó' | 'ỏ' | 'õ' | 'ọ' | 'ô' | 'ồ' | 'ố' | 'ổ' | 'ỗ' | 'ộ' | 'ơ' | 'ờ' | 'ớ' | 'ở' | 'ỡ' | 'ợ' => 'o',
            'ù' | 'ú' | 'ủ' | 'ũ' | 'ụ' | 'ư' | 'ừ' | 'ứ' | 'ử' | 'ữ' | 'ự' => 'u',
            'ỳ' | 'ý' | 'ỷ' | 'ỹ' | 'ỵ' => 'y',
            'đ' => 'd',
            c if c.is_ascii_alphanumeric() => c,
            _ => '-',
        };
        if c != '-' || !out.ends_with('-') {
            out.push(c);
        }
    }
    let out = out.trim_matches('-').chars().take(60).collect::<String>();
    if out.is_empty() { "video".into() } else { out }
}

/// "bytes=a-b" / "bytes=a-" / "bytes=-n" → (start, end inclusive).
fn parse_range(value: &str, len: u64) -> Option<(u64, u64)> {
    let spec = value.strip_prefix("bytes=")?.split(',').next()?.trim();
    let (a, b) = spec.split_once('-')?;
    if len == 0 {
        return None;
    }
    let (start, end) = if a.is_empty() {
        let n: u64 = b.parse().ok()?;
        (len.saturating_sub(n), len - 1)
    } else {
        let start: u64 = a.parse().ok()?;
        let end = if b.is_empty() { len - 1 } else { b.parse::<u64>().ok()?.min(len - 1) };
        (start, end)
    };
    (start <= end && start < len).then_some((start, end))
}

/// Serves a file with HTTP range support, so videos can be scrubbed.
async fn serve_file(path: &std::path::Path, content_type: &str, headers: &HeaderMap, download: Option<String>) -> Result<Response, AppError> {
    let mut file = match tokio::fs::File::open(path).await {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(AppError::NotFound),
        Err(e) => return Err(anyhow::anyhow!("open media: {e}").into()),
    };
    let len = file.metadata().await.map_err(|e| anyhow::anyhow!("stat media: {e}"))?.len();
    let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok()).map(|v| parse_range(v, len));
    let (status, start, end) = match range {
        Some(Some((a, b))) => (StatusCode::PARTIAL_CONTENT, a, b),
        Some(None) => {
            return Ok((StatusCode::RANGE_NOT_SATISFIABLE, [(header::CONTENT_RANGE, format!("bytes */{len}"))]).into_response());
        }
        None => (StatusCode::OK, 0, len.saturating_sub(1)),
    };
    let count = if len == 0 { 0 } else { end - start + 1 };
    file.seek(std::io::SeekFrom::Start(start)).await.map_err(|e| anyhow::anyhow!("seek media: {e}"))?;
    let body = Body::from_stream(tokio_util::io::ReaderStream::with_capacity(file.take(count), 256 * 1024));
    let mut resp = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CONTENT_LENGTH, count)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CACHE_CONTROL, "private, max-age=3600")
        .body(body)
        .map_err(|e| anyhow::anyhow!("media response: {e}"))?;
    if status == StatusCode::PARTIAL_CONTENT {
        resp.headers_mut().insert(header::CONTENT_RANGE, HeaderValue::from_str(&format!("bytes {start}-{end}/{len}")).expect("ascii"));
    }
    if let Some(name) = download {
        if let Ok(value) = HeaderValue::from_str(&format!("attachment; filename=\"{name}\"")) {
            resp.headers_mut().insert(header::CONTENT_DISPOSITION, value);
        }
    }
    Ok(resp)
}

// ---------- overview ----------

#[derive(sqlx::FromRow)]
struct Clip {
    id: Uuid,
    tenant_id: Uuid,
    item_id: Uuid,
    scene: Option<i32>,
    kind: String,
    filename: String,
    ext: String,
    size_bytes: i64,
    received: i64,
    status: String,
    probe: Option<Value>,
    created_at: DateTime<Utc>,
}

const CLIP_COLUMNS: &str = "id, tenant_id, item_id, scene, kind, filename, ext, size_bytes, received, status, probe, created_at";

fn clip_json(state: &AppState, c: &Clip) -> Value {
    let duration = c.probe.as_ref().and_then(|p| p["duration"].as_f64());
    json!({
        "id": c.id, "scene": c.scene, "kind": c.kind, "filename": c.filename, "size_bytes": c.size_bytes,
        "received": c.received, "status": c.status, "duration": duration, "created_at": c.created_at,
        "url": (c.status == "ready").then(|| signed_url(state, "clip", c.id)),
    })
}

async fn owned_clip(state: &AppState, user: &User, id: Uuid) -> Result<Clip, AppError> {
    sqlx::query_as::<_, Clip>(&format!("SELECT {CLIP_COLUMNS} FROM video_clips WHERE id = $1 AND tenant_id = $2"))
        .bind(id)
        .bind(user.tenant_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or(AppError::NotFound)
}

fn month_start() -> DateTime<Utc> {
    let now = Utc::now().with_timezone(&crate::content::vn());
    crate::content::vn()
        .with_ymd_and_hms(now.year(), now.month(), 1, 0, 0, 0)
        .single()
        .expect("fixed offset")
        .with_timezone(&Utc)
}

/// AI edits this month (full edits and AI revisions; failed and cancelled ones are free).
async fn edits_this_month(state: &AppState, tenant_id: Uuid) -> Result<i64, AppError> {
    let (n,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM video_jobs WHERE tenant_id = $1 AND kind IN ('edit', 'revise')
           AND status IN ('queued', 'running', 'done') AND created_at >= $2",
    )
    .bind(tenant_id)
    .bind(month_start())
    .fetch_one(&state.db)
    .await?;
    Ok(n)
}

async fn overview(State(state): State<AppState>, user: User, Path(id): Path<Uuid>) -> Result<Json<Value>, AppError> {
    owned_item(&state, user.tenant_id, id).await?;
    let clips: Vec<Clip> = sqlx::query_as(&format!(
        "SELECT {CLIP_COLUMNS} FROM video_clips
         WHERE item_id = $1 AND tenant_id = $2 AND (status <> 'uploading' OR updated_at > now() - interval '1 day')
         ORDER BY scene NULLS LAST, created_at"
    ))
    .bind(id)
    .bind(user.tenant_id)
    .fetch_all(&state.db)
    .await?;
    let job: Option<(Uuid, String, String, String, i32, Option<String>, Value, DateTime<Utc>, Option<DateTime<Utc>>, Option<DateTime<Utc>>)> = sqlx::query_as(
        "SELECT id, kind, status, stage, progress, error, metrics, created_at, started_at, finished_at
         FROM video_jobs WHERE item_id = $1 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(id)
    .fetch_optional(&state.db)
    .await?;
    let job = match job {
        Some((job_id, kind, status, stage, progress, error, metrics, created_at, started_at, finished_at)) => {
            let ahead: (i64,) = sqlx::query_as("SELECT count(*) FROM video_jobs WHERE status = 'queued' AND created_at < $1")
                .bind(created_at)
                .fetch_one(&state.db)
                .await?;
            let running: (i64,) = sqlx::query_as("SELECT count(*) FROM video_jobs WHERE status = 'running'").fetch_one(&state.db).await?;
            Some(json!({
                "id": job_id, "kind": kind, "status": status, "stage": stage, "progress": progress, "error": error,
                "created_at": created_at, "started_at": started_at, "finished_at": finished_at,
                "queue_ahead": if status == "queued" { ahead.0 + running.0 } else { 0 },
                "cost": {
                    "claude_usd": metrics["claude_usd_total"], "server_usd": metrics["est_server_usd"],
                    "wall_s": metrics["totals"]["wall_s"], "cpu_s": metrics["totals"]["cpu_s"],
                },
            }))
        }
        None => None,
    };
    let renders: Vec<(Uuid, Value, f32, i64, Value, Value, DateTime<Utc>)> = sqlx::query_as(
        "SELECT id, edl, duration_s, size_bytes, checks, review, created_at FROM video_renders
         WHERE item_id = $1 AND tenant_id = $2 ORDER BY created_at DESC LIMIT 6",
    )
    .bind(id)
    .bind(user.tenant_id)
    .fetch_all(&state.db)
    .await?;
    let s = state.settings();
    Ok(Json(json!({
        "clips": clips.iter().map(|c| clip_json(&state, c)).collect::<Vec<_>>(),
        "job": job,
        "renders": renders.into_iter().map(|(rid, edl, duration, size, checks, review, created_at)| {
            let download = format!("{}&dl=1", signed_url(&state, "render", rid));
            json!({
                "id": rid, "edl": edl, "duration_s": duration, "size_bytes": size, "checks": checks, "review": review,
                "created_at": created_at, "url": signed_url(&state, "render", rid), "download_url": download,
                "cover_url": signed_url(&state, "cover", rid),
            })
        }).collect::<Vec<_>>(),
        "usage": { "used": edits_this_month(&state, user.tenant_id).await?, "limit": s.video_monthly_limit },
        "ai_ready": !s.anthropic_api_key.is_empty(),
        "limits": { "clip_max_bytes": CLIP_MAX_BYTES, "music_max_bytes": MUSIC_MAX_BYTES, "chunk_bytes": 8 * 1024 * 1024,
                    "video_exts": VIDEO_EXTS, "music_exts": MUSIC_EXTS },
    })))
}

// ---------- uploads ----------

#[derive(Deserialize)]
struct NewClip {
    scene: Option<i32>,
    #[serde(default = "clip_kind")]
    kind: String,
    filename: String,
    size: i64,
}

fn clip_kind() -> String {
    "clip".into()
}

fn extension(filename: &str) -> String {
    filename.rsplit_once('.').map(|(_, e)| e.to_lowercase()).unwrap_or_default()
}

async fn new_clip(State(state): State<AppState>, user: User, Path(id): Path<Uuid>, Json(body): Json<NewClip>) -> Result<Json<Value>, AppError> {
    let item = owned_item(&state, user.tenant_id, id).await?;
    if !state.allow(&format!("clip-new:{}", user.tenant_id), 300, Duration::from_secs(3600)) {
        return Err(AppError::TooManyRequests);
    }
    let ext = extension(&body.filename);
    let (allowed, max) = match body.kind.as_str() {
        "clip" => (VIDEO_EXTS, CLIP_MAX_BYTES),
        "music" => (MUSIC_EXTS, MUSIC_MAX_BYTES),
        _ => return Err(AppError::BadRequest("Loại file không hợp lệ.".into())),
    };
    if !allowed.contains(&ext.as_str()) {
        return Err(AppError::BadRequest(format!("Chưa hỗ trợ file .{ext}. Dùng {}.", allowed.join(", "))));
    }
    if body.size <= 0 || body.size > max {
        return Err(AppError::BadRequest(format!("File phải nhỏ hơn {} MB.", max / 1024 / 1024)));
    }
    let scenes = item.script["scenes"].as_array().map(|s| s.len() as i32).unwrap_or(0);
    let scene = if body.kind == "music" { None } else { body.scene };
    if scene.is_some_and(|s| s < 0 || s >= scenes) {
        return Err(AppError::BadRequest("Cảnh không có trong kịch bản.".into()));
    }
    let (count, used): (i64, Option<i64>) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM video_clips WHERE item_id = $1), (SELECT sum(size_bytes)::bigint FROM video_clips WHERE tenant_id = $2)",
    )
    .bind(id)
    .bind(user.tenant_id)
    .fetch_one(&state.db)
    .await?;
    if count >= CLIPS_PER_ITEM {
        return Err(AppError::BadRequest(format!("Mỗi video tối đa {CLIPS_PER_ITEM} file.")));
    }
    if used.unwrap_or(0) + body.size > TENANT_STORAGE_BYTES {
        return Err(AppError::Forbidden(format!(
            "Shop đã dùng hết {} GB lưu footage. Xoá bớt footage của các video đã đăng rồi thử lại.",
            TENANT_STORAGE_BYTES / 1024 / 1024 / 1024
        )));
    }
    let clip_id = Uuid::new_v4();
    let name: String = body.filename.chars().filter(|c| !c.is_control()).take(200).collect();
    sqlx::query(
        "INSERT INTO video_clips (id, tenant_id, item_id, scene, kind, filename, ext, size_bytes, created_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(clip_id)
    .bind(user.tenant_id)
    .bind(id)
    .bind(scene)
    .bind(&body.kind)
    .bind(&name)
    .bind(&ext)
    .bind(body.size)
    .bind(user.id)
    .execute(&state.db)
    .await?;
    let path = clip_path(&state, user.tenant_id, id, clip_id, &ext);
    if let Some(dir) = path.parent() {
        tokio::fs::create_dir_all(dir).await.map_err(|e| anyhow::anyhow!("create clip dir: {e}"))?;
    }
    tokio::fs::File::create(&path).await.map_err(|e| anyhow::anyhow!("create clip file: {e}"))?;
    Ok(Json(json!({ "id": clip_id, "received": 0, "chunk_bytes": 8 * 1024 * 1024 })))
}

async fn clip_status(State(state): State<AppState>, user: User, Path(id): Path<Uuid>) -> Result<Json<Value>, AppError> {
    let clip = owned_clip(&state, &user, id).await?;
    Ok(Json(clip_json(&state, &clip)))
}

#[derive(Deserialize)]
struct ChunkQuery {
    offset: i64,
}

/// Writes one chunk at `offset`. A chunk that does not continue the file is
/// refused with the current size, so an interrupted upload resumes where it stopped.
async fn upload_chunk(State(state): State<AppState>, user: User, Path(id): Path<Uuid>, Query(q): Query<ChunkQuery>, body: Bytes) -> Result<Response, AppError> {
    let mut tx = state.db.begin().await?;
    let clip: Option<Clip> = sqlx::query_as(&format!("SELECT {CLIP_COLUMNS} FROM video_clips WHERE id = $1 AND tenant_id = $2 FOR UPDATE"))
        .bind(id)
        .bind(user.tenant_id)
        .fetch_optional(&mut *tx)
        .await?;
    let clip = clip.ok_or(AppError::NotFound)?;
    if clip.status != "uploading" || q.offset != clip.received {
        return Ok((StatusCode::CONFLICT, Json(json!({ "received": clip.received, "status": clip.status }))).into_response());
    }
    let end = clip.received + body.len() as i64;
    if body.is_empty() || end > clip.size_bytes {
        return Err(AppError::BadRequest("Dữ liệu tải lên không khớp kích thước file.".into()));
    }
    let path = clip_path(&state, clip.tenant_id, clip.item_id, clip.id, &clip.ext);
    let mut file = tokio::fs::OpenOptions::new().write(true).open(&path).await.map_err(|e| anyhow::anyhow!("open clip: {e}"))?;
    // Drops whatever a failed earlier attempt wrote past the confirmed size.
    file.set_len(clip.received as u64).await.map_err(|e| anyhow::anyhow!("truncate clip: {e}"))?;
    file.seek(std::io::SeekFrom::Start(clip.received as u64)).await.map_err(|e| anyhow::anyhow!("seek clip: {e}"))?;
    file.write_all(&body).await.map_err(|e| anyhow::anyhow!("write clip: {e}"))?;
    file.flush().await.map_err(|e| anyhow::anyhow!("flush clip: {e}"))?;
    let done = end == clip.size_bytes;
    sqlx::query("UPDATE video_clips SET received = $2, status = $3, updated_at = now() WHERE id = $1")
        .bind(id)
        .bind(end)
        .bind(if done { "ready" } else { "uploading" })
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(json!({ "received": end, "status": if done { "ready" } else { "uploading" } })).into_response())
}

async fn item_busy(state: &AppState, item_id: Uuid) -> Result<bool, AppError> {
    let (n,): (i64,) = sqlx::query_as("SELECT count(*) FROM video_jobs WHERE item_id = $1 AND status IN ('queued', 'running')")
        .bind(item_id)
        .fetch_one(&state.db)
        .await?;
    Ok(n > 0)
}

#[derive(Deserialize)]
struct MoveClip {
    scene: Option<i32>,
}

async fn move_clip(State(state): State<AppState>, user: User, Path(id): Path<Uuid>, Json(body): Json<MoveClip>) -> Result<StatusCode, AppError> {
    let clip = owned_clip(&state, &user, id).await?;
    let item = owned_item(&state, user.tenant_id, clip.item_id).await?;
    let scenes = item.script["scenes"].as_array().map(|s| s.len() as i32).unwrap_or(0);
    if clip.kind != "clip" || body.scene.is_some_and(|s| s < 0 || s >= scenes) {
        return Err(AppError::BadRequest("Cảnh không có trong kịch bản.".into()));
    }
    sqlx::query("UPDATE video_clips SET scene = $2, updated_at = now() WHERE id = $1").bind(id).bind(body.scene).execute(&state.db).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_clip(State(state): State<AppState>, user: User, Path(id): Path<Uuid>) -> Result<StatusCode, AppError> {
    let clip = owned_clip(&state, &user, id).await?;
    if clip.status == "ready" && item_busy(&state, clip.item_id).await? {
        return Err(AppError::BadRequest("Video đang được dựng. Chờ xong hoặc huỷ việc dựng rồi xoá file.".into()));
    }
    sqlx::query("DELETE FROM video_clips WHERE id = $1").bind(id).execute(&state.db).await?;
    let path = clip_path(&state, clip.tenant_id, clip.item_id, clip.id, &clip.ext);
    if let Err(e) = tokio::fs::remove_file(&path).await {
        if e.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!(error = %e, "could not remove clip file");
        }
    }
    Ok(StatusCode::NO_CONTENT)
}

// ---------- jobs ----------

#[derive(Deserialize)]
struct JobRequest {
    kind: String,
    music: Option<String>,
    captions: Option<bool>,
    feedback: Option<String>,
    edl: Option<Value>,
}

async fn start_job(State(state): State<AppState>, user: User, Path(id): Path<Uuid>, Json(body): Json<JobRequest>) -> Result<Json<Value>, AppError> {
    owned_item(&state, user.tenant_id, id).await?;
    if !state.allow(&format!("video-job:{}", user.tenant_id), 30, Duration::from_secs(3600)) {
        return Err(AppError::TooManyRequests);
    }
    if item_busy(&state, id).await? {
        return Err(AppError::BadRequest("Video này đang được dựng. Chờ xong rồi thử lại.".into()));
    }
    let s = state.settings();
    let uses_ai = matches!(body.kind.as_str(), "edit" | "revise");
    if uses_ai && s.anthropic_api_key.is_empty() {
        return Err(AppError::BadRequest("AI chưa được cấu hình. Báo quản trị viên nhập key Claude.".into()));
    }
    if uses_ai && edits_this_month(&state, user.tenant_id).await? >= s.video_monthly_limit {
        return Err(AppError::Forbidden(format!(
            "Shop đã dùng hết {} lượt AI dựng video của tháng này. Liên hệ Halocom để nâng hạn mức.",
            s.video_monthly_limit
        )));
    }
    let mut options = serde_json::Map::new();
    if let Some(music) = body.music.as_deref() {
        let ok = matches!(music, "none" | "calm" | "upbeat")
            || match Uuid::parse_str(music) {
                Ok(clip) => {
                    let found: Option<(Uuid,)> = sqlx::query_as(
                        "SELECT id FROM video_clips WHERE id = $1 AND item_id = $2 AND kind = 'music' AND status = 'ready'",
                    )
                    .bind(clip)
                    .bind(id)
                    .fetch_optional(&state.db)
                    .await?;
                    found.is_some()
                }
                Err(_) => false,
            };
        if !ok {
            return Err(AppError::BadRequest("Nhạc nền không hợp lệ.".into()));
        }
        options.insert("music".into(), json!(music));
    }
    if let Some(captions) = body.captions {
        options.insert("captions".into(), json!(captions));
    }
    let has_render = || async {
        let (n,): (i64,) = sqlx::query_as("SELECT count(*) FROM video_renders WHERE item_id = $1").bind(id).fetch_one(&state.db).await?;
        Ok::<bool, AppError>(n > 0)
    };
    match body.kind.as_str() {
        "edit" => {
            let (n,): (i64,) = sqlx::query_as("SELECT count(*) FROM video_clips WHERE item_id = $1 AND kind = 'clip' AND status = 'ready'")
                .bind(id)
                .fetch_one(&state.db)
                .await?;
            if n == 0 {
                return Err(AppError::BadRequest("Chưa có đoạn video nào. Tải footage cho các cảnh trước nhé.".into()));
            }
        }
        "revise" => {
            let feedback = body.feedback.as_deref().unwrap_or("").trim();
            if feedback.is_empty() || feedback.chars().count() > FEEDBACK_MAX_CHARS {
                return Err(AppError::BadRequest(format!("Viết yêu cầu sửa (tối đa {FEEDBACK_MAX_CHARS} ký tự).")));
            }
            if !has_render().await? {
                return Err(AppError::BadRequest("Chưa có bản dựng nào để sửa.".into()));
            }
            options.insert("feedback".into(), json!(feedback));
        }
        "render" => {
            let edl = body.edl.clone().unwrap_or(Value::Null);
            let segments = edl["segments"].as_array().map(|s| s.len()).unwrap_or(0);
            if !(1..=60).contains(&segments) || serde_json::to_string(&edl).map(|t| t.len()).unwrap_or(usize::MAX) > 200_000 {
                return Err(AppError::BadRequest("Bản dựng không hợp lệ.".into()));
            }
            if !has_render().await? {
                return Err(AppError::BadRequest("Chưa có bản dựng nào để sửa.".into()));
            }
            options.insert("edl".into(), edl);
        }
        _ => return Err(AppError::BadRequest("Loại việc không hợp lệ.".into())),
    }
    let job_id = Uuid::new_v4();
    sqlx::query("INSERT INTO video_jobs (id, tenant_id, item_id, kind, options, created_by) VALUES ($1, $2, $3, $4, $5, $6)")
        .bind(job_id)
        .bind(user.tenant_id)
        .bind(id)
        .bind(&body.kind)
        .bind(Value::Object(options))
        .bind(user.id)
        .execute(&state.db)
        .await?;
    Ok(Json(json!({ "id": job_id, "status": "queued" })))
}

async fn cancel_job(State(state): State<AppState>, user: User, Path(id): Path<Uuid>) -> Result<StatusCode, AppError> {
    let done = sqlx::query(
        "UPDATE video_jobs SET status = 'cancelled', finished_at = now(), notified_at = now()
         WHERE id = $1 AND tenant_id = $2 AND status IN ('queued', 'running')",
    )
    .bind(id)
    .bind(user.tenant_id)
    .execute(&state.db)
    .await?;
    if done.rows_affected() == 0 {
        return Err(AppError::BadRequest("Việc dựng này đã xong hoặc đã huỷ.".into()));
    }
    Ok(StatusCode::NO_CONTENT)
}

// ---------- "your video is ready" ----------

/// Tells the person who asked for an edit when it is done or failed, on the
/// places they chose for "video" notices.
pub fn spawn(state: AppState) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(10));
        loop {
            ticker.tick().await;
            if let Err(e) = announce_finished(&state).await {
                tracing::error!(error = ?e, "video notification pass failed");
            }
            if let Err(e) = drop_abandoned_uploads(&state).await {
                tracing::error!(error = ?e, "abandoned upload cleanup failed");
            }
        }
    });
}

/// Uploads nobody finished within two days free their space.
async fn drop_abandoned_uploads(state: &AppState) -> Result<(), AppError> {
    let rows: Vec<(Uuid, Uuid, Uuid, String)> = sqlx::query_as(
        "DELETE FROM video_clips WHERE id IN (
             SELECT id FROM video_clips WHERE status = 'uploading' AND updated_at < now() - interval '2 days' LIMIT 50)
         RETURNING id, tenant_id, item_id, ext",
    )
    .fetch_all(&state.db)
    .await?;
    for (id, tenant_id, item_id, ext) in rows {
        let _ = tokio::fs::remove_file(clip_path(state, tenant_id, item_id, id, &ext)).await;
    }
    Ok(())
}

async fn announce_finished(state: &AppState) -> Result<(), AppError> {
    let rows: Vec<(Uuid, Uuid, Uuid, Option<Uuid>, String, Option<String>, String)> = sqlx::query_as(
        "WITH due AS (
             SELECT id FROM video_jobs WHERE status IN ('done', 'failed') AND notified_at IS NULL
             ORDER BY finished_at LIMIT 20 FOR UPDATE SKIP LOCKED)
         UPDATE video_jobs j SET notified_at = now() FROM due, content_items i
         WHERE j.id = due.id AND i.id = j.item_id
         RETURNING j.id, j.tenant_id, j.item_id, j.created_by, j.status, j.error, i.title",
    )
    .fetch_all(&state.db)
    .await?;
    for (job_id, tenant_id, item_id, user_id, status, error, title) in rows {
        let Some(user_id) = user_id else { continue };
        let (title, body) = if status == "done" {
            let render: Option<(f32, Value)> = sqlx::query_as("SELECT duration_s, review FROM video_renders WHERE job_id = $1")
                .bind(job_id)
                .fetch_optional(&state.db)
                .await?;
            let (duration, review) = render.unwrap_or((0.0, Value::Null));
            let notes = review["notes"].as_str().unwrap_or("").trim();
            let mut body = format!("Video dài {} giây đã sẵn sàng để xem, tải về và đăng.", duration.round() as i64);
            if !notes.is_empty() {
                body.push_str(&format!("\nGhi chú của AI: {}", notes.chars().take(400).collect::<String>()));
            }
            (format!("🎬 Đã dựng xong: {title}"), body)
        } else {
            (format!("⚠️ Chưa dựng được: {title}"), error.unwrap_or_else(|| "Có lỗi khi dựng video, vui lòng thử lại.".into()))
        };
        crate::notify::notify_user(state, tenant_id, user_id, "video", title, body, Some(item_id), format!("video:{job_id}")).await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_are_parsed() {
        assert_eq!(parse_range("bytes=0-99", 1000), Some((0, 99)));
        assert_eq!(parse_range("bytes=900-", 1000), Some((900, 999)));
        assert_eq!(parse_range("bytes=-100", 1000), Some((900, 999)));
        assert_eq!(parse_range("bytes=0-5000", 1000), Some((0, 999)));
        assert_eq!(parse_range("bytes=1000-", 1000), None);
        assert_eq!(parse_range("bytes=5-1", 1000), None);
        assert_eq!(parse_range("items=0-1", 1000), None);
    }

    #[test]
    fn file_names_are_ascii() {
        assert_eq!(file_stem("Son lì Đỏ Mộc Lan!"), "son-li-do-moc-lan");
        assert_eq!(file_stem("???"), "video");
    }

    #[test]
    fn extensions() {
        assert_eq!(extension("IMG_0001.MOV"), "mov");
        assert_eq!(extension("noext"), "");
    }
}
