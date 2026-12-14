//! Reports for the shop console: chat and comment activity over a period.
//! Everything is computed from the data the assistant already keeps; days are
//! Vietnam days (UTC+7).

use std::collections::HashMap;

use axum::extract::{Path, Query, State};
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Datelike, Duration, NaiveDate, TimeZone, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::types::Json as Sql;
use uuid::Uuid;

use crate::auth::Tenant;
use crate::error::AppError;
use crate::AppState;

const TZ: &str = "Asia/Ho_Chi_Minh";
/// Conversations that are not customers talking to the shop.
const REAL_CHAT: &str = "COALESCE(c.external_id, '') NOT LIKE 'fbcomment:%' AND COALESCE(c.external_id, '') NOT LIKE 'test:%'";

/// The social platform behind a conversation's `external_id`, as SQL.
/// Comments count as Facebook; no id means the owner's test chat.
pub fn platform_sql(column: &str) -> String {
    format!(
        "CASE WHEN {column} LIKE 'messenger:%' OR {column} LIKE 'fbcomment:%' THEN 'facebook'
              WHEN {column} LIKE 'zalo:%' THEN 'zalo'
              WHEN {column} LIKE 'web:%' THEN 'link'
              WHEN {column} IS NULL OR {column} LIKE 'test:%' THEN 'test'
              ELSE 'api' END"
    )
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/notebooks/{id}/report", get(report))
        .route("/v1/notebooks/{id}/comment-log", get(comment_log))
}

async fn require_notebook(state: &AppState, tenant: &Tenant, id: Uuid) -> Result<(), AppError> {
    let found: Option<(Uuid,)> = sqlx::query_as("SELECT id FROM notebooks WHERE id = $1 AND tenant_id = $2")
        .bind(id)
        .bind(tenant.id)
        .fetch_optional(&state.db)
        .await?;
    found.map(|_| ()).ok_or(AppError::NotFound)
}

#[derive(Deserialize)]
struct ReportQuery {
    days: Option<i64>,
    platform: Option<String>,
}

/// One row of a time series, keyed by its bucket's first day.
fn fill_series(buckets: &[String], rows: &[Value], fields: &[&str]) -> Vec<Value> {
    let by_day: HashMap<&str, &Value> = rows.iter().filter_map(|r| Some((r["d"].as_str()?, r))).collect();
    buckets
        .iter()
        .map(|day| {
            let mut point = serde_json::Map::new();
            point.insert("day".into(), json!(day));
            for field in fields {
                point.insert((*field).into(), by_day.get(day.as_str()).map_or(json!(0), |r| r[*field].clone()));
            }
            Value::Object(point)
        })
        .collect()
}

fn total(series: &[Value], field: &str) -> i64 {
    series.iter().filter_map(|p| p[field].as_i64()).sum()
}

async fn rows(query: sqlx::query::Query<'_, sqlx::Postgres, sqlx::postgres::PgArguments>, state: &AppState) -> Result<Vec<Value>, AppError> {
    Ok(query.fetch_all(&state.db).await?.into_iter().map(|r| {
        use sqlx::Row;
        r.get::<Sql<Value>, _>(0).0
    }).collect())
}

async fn report(
    State(state): State<AppState>,
    tenant: Tenant,
    Path(id): Path<Uuid>,
    Query(q): Query<ReportQuery>,
) -> Result<Json<Value>, AppError> {
    require_notebook(&state, &tenant, id).await?;
    let days = q.days.unwrap_or(7).clamp(1, 366);
    // Only fixed names reach the SQL below.
    let platform = ["facebook", "zalo", "link", "api"].into_iter().find(|p| q.platform.as_deref() == Some(*p));
    let platform_of = platform_sql("c.external_id");
    let real_chat = match platform {
        Some(p) => format!("{REAL_CHAT} AND {platform_of} = '{p}'"),
        None => REAL_CHAT.to_string(),
    };
    // Orders and contacts belong to a platform through their conversation.
    let from_platform = |alias: &str| match platform {
        Some(p) => format!(
            " AND EXISTS (SELECT 1 FROM conversations c WHERE c.id = {alias}.conversation_id AND {platform_of} = '{p}')"
        ),
        None => String::new(),
    };
    // Up to a month by day, longer by week.
    let (unit, step) = if days <= 31 { ("day", 1) } else { ("week", 7) };
    let today = (Utc::now() + Duration::hours(7)).date_naive();
    let mut start: NaiveDate = today - Duration::days(days - 1);
    if unit == "week" {
        start -= Duration::days(start.weekday().num_days_from_monday() as i64);
    }
    let since: DateTime<Utc> = Utc.from_utc_datetime(&start.and_hms_opt(0, 0, 0).unwrap()) - Duration::hours(7);
    let mut buckets = Vec::new();
    let mut day = start;
    while day <= today {
        buckets.push(day.format("%Y-%m-%d").to_string());
        day += Duration::days(step);
    }
    let (tid, bucket) = (tenant.id, format!("to_char(date_trunc('{unit}', {{col}} AT TIME ZONE '{TZ}'), 'YYYY-MM-DD')"));

    macro_rules! q {
        ($sql:expr) => {
            rows(sqlx::query(&format!("SELECT row_to_json(t) FROM ({}) t", $sql)).bind(id).bind(tid).bind(since), &state).await?
        };
    }

    // ---- chat
    let msg_bucket = bucket.replace("{col}", "m.created_at");
    let chat_rows = q!(format!(
        "SELECT {msg_bucket} AS d,
                count(*) FILTER (WHERE m.role = 'user') AS customer,
                count(*) FILTER (WHERE m.role = 'assistant' AND m.sender = 'ai') AS ai,
                count(*) FILTER (WHERE m.role = 'assistant' AND m.sender <> 'ai') AS staff
         FROM messages m JOIN conversations c ON c.id = m.conversation_id
         WHERE c.notebook_id = $1 AND c.tenant_id = $2 AND m.created_at >= $3 AND {real_chat}
         GROUP BY 1"
    ));
    let chat_series = fill_series(&buckets, &chat_rows, &["customer", "ai", "staff"]);
    let by_hour = q!(format!(
        "SELECT extract(hour FROM m.created_at AT TIME ZONE '{TZ}')::int AS hour, count(*) AS n
         FROM messages m JOIN conversations c ON c.id = m.conversation_id
         WHERE c.notebook_id = $1 AND c.tenant_id = $2 AND m.created_at >= $3 AND m.role = 'user' AND {real_chat}
         GROUP BY 1"
    ));
    let mut hours = vec![0i64; 24];
    for r in &by_hour {
        if let (Some(h), Some(n)) = (r["hour"].as_u64(), r["n"].as_i64()) {
            hours[h as usize % 24] = n;
        }
    }
    let people = q!(format!(
        "SELECT count(DISTINCT m.conversation_id) AS customers,
                count(DISTINCT m.conversation_id) FILTER (WHERE c.created_at >= $3) AS new_customers,
                count(DISTINCT m.conversation_id) FILTER (WHERE c.handoff_at >= $3) AS handoffs
         FROM messages m JOIN conversations c ON c.id = m.conversation_id
         WHERE c.notebook_id = $1 AND c.tenant_id = $2 AND m.created_at >= $3 AND m.role = 'user' AND {real_chat}"
    ));
    let orders = q!(format!(
        "SELECT count(*) AS orders, COALESCE(sum(total), 0)::bigint AS revenue,
                (SELECT count(*) FROM leads l WHERE l.notebook_id = $1 AND l.tenant_id = $2 AND l.created_at >= $3{}) AS leads
         FROM orders o WHERE o.notebook_id = $1 AND o.tenant_id = $2 AND o.created_at >= $3{}",
        from_platform("l"),
        from_platform("o")
    ));
    let top_customers = q!(format!(
        "SELECT COALESCE(NULLIF(c.customer_name, ''), 'Khách chưa rõ tên') AS name,
                {platform_of} AS platform,
                count(*) AS messages, max(m.created_at) AS last_at
         FROM messages m JOIN conversations c ON c.id = m.conversation_id
         WHERE c.notebook_id = $1 AND c.tenant_id = $2 AND m.created_at >= $3 AND m.role = 'user' AND {real_chat}
         GROUP BY c.id, c.customer_name, c.external_id ORDER BY messages DESC, last_at DESC LIMIT 10"
    ));
    let chat_questions = q!(format!(
        "SELECT lower(btrim(m.content)) AS text, count(*) AS n, count(DISTINCT m.conversation_id) AS people
         FROM messages m JOIN conversations c ON c.id = m.conversation_id
         WHERE c.notebook_id = $1 AND c.tenant_id = $2 AND m.created_at >= $3 AND m.role = 'user'
           AND length(btrim(m.content)) BETWEEN 4 AND 80 AND {real_chat}
         GROUP BY 1 HAVING count(*) >= 2 ORDER BY n DESC LIMIT 10"
    ));

    // ---- comments
    let log_bucket = bucket.replace("{col}", "created_at");
    let comment_rows = q!(format!(
        "SELECT {log_bucket} AS d, count(*) AS total,
                count(*) FILTER (WHERE status = 'replied') AS replied,
                count(*) FILTER (WHERE status = 'skipped') AS skipped,
                count(*) FILTER (WHERE status IN ('failed', 'limited')) AS failed
         FROM comment_log WHERE notebook_id = $1 AND tenant_id = $2 AND created_at >= $3 GROUP BY 1"
    ));
    let comment_series = fill_series(&buckets, &comment_rows, &["total", "replied", "skipped", "failed"]);
    let comment_status = q!("SELECT status, count(*) AS n FROM comment_log
                            WHERE notebook_id = $1 AND tenant_id = $2 AND created_at >= $3 GROUP BY 1");
    let top_posts = q!("SELECT l.post_id, COALESCE(NULLIF(max(r.post_text), ''), '') AS text,
                              count(*) AS comments, count(*) FILTER (WHERE l.status = 'replied') AS replied,
                              count(DISTINCT l.from_id) AS people, max(l.created_at) AS last_at,
                              bool_or(r.removed_at IS NOT NULL) AS removed
                       FROM comment_log l LEFT JOIN comment_rules r ON r.tenant_id = l.tenant_id AND r.page_id = l.page_id AND r.post_id = l.post_id
                       WHERE l.notebook_id = $1 AND l.tenant_id = $2 AND l.created_at >= $3
                       GROUP BY l.post_id ORDER BY comments DESC, last_at DESC LIMIT 10");
    let top_commenters = q!("SELECT COALESCE(max(from_name), 'Người dùng Facebook') AS name, count(*) AS comments, max(created_at) AS last_at
                            FROM comment_log WHERE notebook_id = $1 AND tenant_id = $2 AND created_at >= $3
                            GROUP BY from_id ORDER BY comments DESC, last_at DESC LIMIT 10");
    let comment_questions = q!("SELECT lower(btrim(message)) AS text, count(*) AS n, count(DISTINCT from_id) AS people
                               FROM comment_log WHERE notebook_id = $1 AND tenant_id = $2 AND created_at >= $3
                                 AND length(btrim(message)) BETWEEN 3 AND 120
                               GROUP BY 1 HAVING count(*) >= 2 ORDER BY n DESC LIMIT 10");
    let (posts_enabled,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM comment_rules r
         WHERE r.enabled AND r.removed_at IS NULL AND r.tenant_id = $2
           AND r.page_id IN (SELECT external_id FROM channels WHERE notebook_id = $1)",
    )
    .bind(id)
    .bind(tid)
    .fetch_one(&state.db)
    .await?;
    let status_n = |name: &str| comment_status.iter().find(|r| r["status"] == name).and_then(|r| r["n"].as_i64()).unwrap_or(0);
    let comments_total = total(&comment_series, "total");

    let first = |v: &Vec<Value>| v.first().cloned().unwrap_or(Value::Null);
    let (people, orders) = (first(&people), first(&orders));
    Ok(Json(json!({
        "days": days, "unit": unit, "since": since,
        "chat": {
            "customers": people["customers"], "new_customers": people["new_customers"], "handoffs": people["handoffs"],
            "customer_messages": total(&chat_series, "customer"), "ai_replies": total(&chat_series, "ai"), "staff_replies": total(&chat_series, "staff"),
            "orders": orders["orders"], "revenue": orders["revenue"], "leads": orders["leads"],
            "series": chat_series, "by_hour": hours, "top_customers": top_customers, "top_questions": chat_questions,
        },
        "comments": {
            "total": comments_total,
            "replied": status_n("replied"), "skipped": status_n("skipped"),
            "failed": status_n("failed") + status_n("limited"), "off": status_n("off"),
            "posts_active": top_posts.len(), "posts_enabled": posts_enabled,
            "series": comment_series, "top_posts": top_posts, "top_commenters": top_commenters, "top_questions": comment_questions,
        },
    })))
}

#[derive(Deserialize)]
struct LogQuery {
    status: Option<String>,
    post_id: Option<String>,
    /// Entries older than this log id (paging).
    before: Option<i64>,
    limit: Option<i64>,
}

async fn comment_log(
    State(state): State<AppState>,
    tenant: Tenant,
    Path(id): Path<Uuid>,
    Query(q): Query<LogQuery>,
) -> Result<Json<Value>, AppError> {
    require_notebook(&state, &tenant, id).await?;
    let limit = q.limit.unwrap_or(50).clamp(1, 100);
    let items: Vec<(Sql<Value>,)> = sqlx::query_as(
        "SELECT row_to_json(t) FROM (
             SELECT l.id, l.comment_id, l.post_id, l.from_name, l.message, l.status, l.reply, l.error, l.created_at, l.replied_at, l.removed_at, r.removed_at IS NOT NULL AS post_removed,
                    NULLIF(r.post_text, '') AS post_text
             FROM comment_log l LEFT JOIN comment_rules r ON r.tenant_id = l.tenant_id AND r.page_id = l.page_id AND r.post_id = l.post_id
             WHERE l.notebook_id = $1 AND l.tenant_id = $2
               AND ($3::text IS NULL OR l.status = $3) AND ($4::text IS NULL OR l.post_id = $4)
               AND ($5::bigint IS NULL OR l.id < $5)
             ORDER BY l.id DESC LIMIT $6) t",
    )
    .bind(id)
    .bind(tenant.id)
    .bind(q.status.filter(|s| !s.is_empty()))
    .bind(q.post_id.filter(|s| !s.is_empty()))
    .bind(q.before)
    .bind(limit)
    .fetch_all(&state.db)
    .await?;
    let items: Vec<Value> = items.into_iter().map(|(Sql(v),)| v).collect();
    Ok(Json(json!({ "items": items, "more": items.len() as i64 == limit })))
}
