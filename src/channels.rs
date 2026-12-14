//! Facebook Messenger: one platform-owned Facebook App (secret and verify
//! token in the environment), many tenant Pages (one row in `channels` each).

use std::collections::HashMap;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::Sha256;
use uuid::Uuid;

use crate::auth::Tenant;
use crate::error::AppError;
use crate::rag;
use crate::AppState;

/// Messenger and Zalo reject text messages longer than 2000 characters.
const MAX_MESSAGE_CHARS: usize = 1900;
/// Longer customer messages are cut: nobody types this much, and it is all billed.
pub(crate) const MAX_INBOUND_CHARS: usize = 2000;

/// Between a message being marked seen and the typing indicator appearing.
pub(crate) const READING_PAUSE: Duration = Duration::from_millis(1200);
pub(crate) const TEXT_ONLY_REPLY: &str =
    "Dạ mình nhắn chữ giúp em nha, em chưa xem được hình với ghi âm ạ.";
pub(crate) const ERROR_REPLY: &str =
    "Dạ bên em đang nghẽn chút, mình nhắn lại giúp em sau ít phút nha.";

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/notebooks/{id}/channels", get(list_channels))
        .route("/v1/notebooks/{id}/channels/messenger", post(connect_messenger))
        .route("/v1/channels/{id}", delete(delete_channel))
        .route("/webhooks/messenger", get(verify_webhook).post(receive_webhook))
}

#[derive(Serialize, sqlx::FromRow)]
struct Channel {
    id: Uuid,
    notebook_id: Uuid,
    kind: String,
    external_id: String,
    name: Option<String>,
    avatar: Option<String>,
    /// The platform could not renew the channel's token (Zalo): the shop must connect again.
    needs_reconnect: bool,
    /// Why the platform refused to send the last reply, in words for the shop.
    send_error: Option<String>,
    created_at: DateTime<Utc>,
}

const CHANNEL_COLUMNS: &str = "id, notebook_id, kind, external_id, name, avatar, token_error IS NOT NULL AS needs_reconnect, send_error, created_at";

async fn require_notebook(state: &AppState, tenant: &Tenant, id: Uuid) -> Result<(), AppError> {
    let found: Option<(Uuid,)> =
        sqlx::query_as("SELECT id FROM notebooks WHERE id = $1 AND tenant_id = $2")
            .bind(id)
            .bind(tenant.id)
            .fetch_optional(&state.db)
            .await?;
    found.map(|_| ()).ok_or(AppError::NotFound)
}

#[derive(Deserialize)]
struct ConnectMessenger {
    page_id: String,
    page_access_token: String,
}

async fn connect_messenger(
    State(state): State<AppState>,
    tenant: Tenant,
    Path(id): Path<Uuid>,
    Json(body): Json<ConnectMessenger>,
) -> Result<Json<Channel>, AppError> {
    require_notebook(&state, &tenant, id).await?;
    let page_id = body.page_id.trim();
    let token = body.page_access_token.trim();
    if page_id.is_empty() || token.is_empty() {
        return Err(AppError::BadRequest("'page_id' and 'page_access_token' are required".into()));
    }
    // A Page answers from one notebook; reconnecting moves it, but never across tenants.
    let channel = sqlx::query_as::<_, Channel>(&format!(
        "INSERT INTO channels (id, tenant_id, notebook_id, kind, external_id, access_token)
         VALUES ($1, $2, $3, 'messenger', $4, $5)
         ON CONFLICT (kind, external_id) DO UPDATE
             SET notebook_id = EXCLUDED.notebook_id, access_token = EXCLUDED.access_token
             WHERE channels.tenant_id = EXCLUDED.tenant_id
         RETURNING {CHANNEL_COLUMNS}"
    ))
    .bind(Uuid::new_v4())
    .bind(tenant.id)
    .bind(id)
    .bind(page_id)
    .bind(token)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::BadRequest("this Page is already connected to another account".into()))?;
    crate::comments::adopt(&state, tenant.id, id, page_id).await;
    Ok(Json(channel))
}

async fn list_channels(
    State(state): State<AppState>,
    tenant: Tenant,
    Path(id): Path<Uuid>,
) -> Result<Json<Vec<Channel>>, AppError> {
    require_notebook(&state, &tenant, id).await?;
    let channels = sqlx::query_as::<_, Channel>(&format!(
        "SELECT {CHANNEL_COLUMNS} FROM channels WHERE notebook_id = $1 ORDER BY created_at"
    ))
    .bind(id)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(channels))
}

async fn delete_channel(
    State(state): State<AppState>,
    tenant: Tenant,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    let removed: Option<(String, String, String)> = sqlx::query_as(
        "DELETE FROM channels WHERE id = $1 AND tenant_id = $2 RETURNING kind, external_id, access_token",
    )
    .bind(id)
    .bind(tenant.id)
    .fetch_optional(&state.db)
    .await?;
    let (kind, page_id, token) = removed.ok_or(AppError::NotFound)?;
    if kind == "messenger" {
        crate::facebook::unsubscribe(&state, &page_id, &token).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Facebook's one-time check when the webhook URL is registered.
async fn verify_webhook(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<String, StatusCode> {
    let expected = &state.settings().fb_verify_token;
    let matches = !expected.is_empty()
        && params.get("hub.mode").map(String::as_str) == Some("subscribe")
        && params.get("hub.verify_token") == Some(expected);
    if matches {
        Ok(params.get("hub.challenge").cloned().unwrap_or_default())
    } else {
        Err(StatusCode::FORBIDDEN)
    }
}

async fn receive_webhook(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> StatusCode {
    let secret = &state.settings().fb_app_secret;
    if secret.is_empty() {
        return StatusCode::SERVICE_UNAVAILABLE;
    }
    // Anyone can reach this URL; only Facebook can sign the body with the app secret.
    let signature = headers
        .get("x-hub-signature-256")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("sha256="))
        .and_then(|v| hex::decode(v).ok());
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key length");
    mac.update(&body);
    let signed = signature.is_some_and(|sig| mac.verify_slice(&sig).is_ok());
    if !signed {
        tracing::warn!("Facebook webhook rejected: bad or missing signature (check the App Secret)");
        return StatusCode::UNAUTHORIZED;
    }

    let Ok(payload) = serde_json::from_slice::<Value>(&body) else {
        return StatusCode::BAD_REQUEST;
    };
    tracing::info!(object = %payload["object"], entries = payload["entry"].as_array().map_or(0, Vec::len), "Facebook webhook received");
    for entry in payload["entry"].as_array().into_iter().flatten() {
        let page_id = id_string(&entry["id"]);
        // The platform's own reminder Page: its messages are for `notify`, never a shop's AI.
        if crate::notify::is_notify_page(&state, &page_id) {
            for event in entry["messaging"].as_array().into_iter().flatten() {
                crate::notify::messenger_event(state.clone(), event.clone());
            }
            continue;
        }
        // Comments under the Page's posts.
        for change in entry["changes"].as_array().into_iter().flatten() {
            if change["field"] == "feed" {
                let (state, page_id, value) = (state.clone(), page_id.clone(), change["value"].clone());
                tokio::spawn(async move {
                    if let Err(e) = crate::comments::handle_feed(&state, &page_id, &value).await {
                        tracing::error!(error = ?e, %page_id, "comment reply failed");
                    }
                });
            }
        }
        for event in entry["messaging"].as_array().into_iter().flatten() {
            // Staff get reminders through the shop's own Page too: link codes and
            // reminder buttons are for `notify`, not the shop's AI.
            if crate::notify::is_shop_notify_event(event) {
                crate::notify::shop_page_event(state.clone(), page_id.clone(), event.clone());
                continue;
            }
            let message = &event["message"];
            let (psid, mid) = (id_string(&event["sender"]["id"]), id_string(&message["mid"]));
            if message.is_null() || psid.is_empty() || mid.is_empty() {
                continue;
            }
            // Echoes are the Page's own outgoing messages: ours, or a staff member
            // typing in the Page inbox, who then owns the conversation.
            if message["is_echo"] == true {
                let app_id = id_string(&message["app_id"]);
                let customer = id_string(&event["recipient"]["id"]);
                let our_app = state.settings().fb_app_id;
                let ours = !our_app.is_empty() && app_id == our_app;
                if !ours && !customer.is_empty() {
                    let text = message["text"].as_str().unwrap_or("").trim().to_string();
                    let (state, page_id) = (state.clone(), page_id.clone());
                    tokio::spawn(async move {
                        if let Err(e) = handle_staff_echo(&state, &page_id, &customer, &mid, text).await {
                            tracing::error!(error = ?e, %page_id, "messenger echo failed");
                        }
                    });
                }
                continue;
            }
            crate::notify::touch_shop_window(state.clone(), page_id.clone(), psid.clone());
            let text = message["text"].as_str().map(str::trim).filter(|t| !t.is_empty()).map(String::from);
            let (state, page_id) = (state.clone(), page_id.clone());
            // Facebook retries unless it gets a fast 200, so answer in the background.
            tokio::spawn(async move {
                if let Err(e) = handle_message(&state, &page_id, &psid, &mid, text).await {
                    tracing::error!(error = ?e, %page_id, "messenger message failed");
                }
            });
        }
    }
    StatusCode::OK
}

pub(crate) fn id_string(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

/// A message sent from the Page that this server did not send: a person
/// answered from the Page inbox. Record it and stop the assistant for this
/// customer until staff hand the conversation back or leave it unanswered.
async fn handle_staff_echo(state: &AppState, page_id: &str, psid: &str, mid: &str, text: String) -> anyhow::Result<()> {
    // Our own sends are recorded when the Send API answers; give that a moment
    // to land before deciding this one came from a person.
    tokio::time::sleep(Duration::from_secs(3)).await;
    let fresh = sqlx::query("INSERT INTO channel_events (id) VALUES ($1) ON CONFLICT DO NOTHING")
        .bind(format!("messenger:{mid}"))
        .execute(&state.db)
        .await?
        .rows_affected()
        == 1;
    if !fresh {
        return Ok(());
    }
    let channel: Option<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT tenant_id, notebook_id FROM channels WHERE kind = 'messenger' AND external_id = $1",
    )
    .bind(page_id)
    .fetch_optional(&state.db)
    .await?;
    let Some((tenant_id, notebook_id)) = channel else {
        return Ok(());
    };
    let (conversation_id,): (Uuid,) = sqlx::query_as(
        "INSERT INTO conversations (id, tenant_id, notebook_id, external_id, handoff_at)
         VALUES ($1, $2, $3, $4, now())
         ON CONFLICT (notebook_id, external_id) DO UPDATE SET handoff_at = COALESCE(conversations.handoff_at, now())
         RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(tenant_id)
    .bind(notebook_id)
    .bind(format!("messenger:{psid}"))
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

async fn handle_message(
    state: &AppState,
    page_id: &str,
    psid: &str,
    mid: &str,
    text: Option<String>,
) -> anyhow::Result<()> {
    let fresh = sqlx::query("INSERT INTO channel_events (id) VALUES ($1) ON CONFLICT DO NOTHING")
        .bind(format!("messenger:{mid}"))
        .execute(&state.db)
        .await?
        .rows_affected()
        == 1;
    if !fresh {
        return Ok(());
    }

    let channel: Option<(Uuid, Uuid, String)> = sqlx::query_as(
        "SELECT c.tenant_id, c.notebook_id, c.access_token
         FROM channels c JOIN tenants t ON t.id = c.tenant_id
         WHERE c.kind = 'messenger' AND c.external_id = $1 AND t.status = 'active'",
    )
    .bind(page_id)
    .fetch_optional(&state.db)
    .await?;
    let Some((tenant_id, notebook_id, token)) = channel else {
        tracing::warn!(%page_id, "message for a Page that is not connected");
        return Ok(());
    };
    let external_id = format!("messenger:{psid}");

    // After a handoff a staff member owns the conversation: keep the customer's
    // messages for the record, but don't talk over the staff.
    let paused: Option<(Uuid,)> = sqlx::query_as(
        "SELECT id FROM conversations
         WHERE notebook_id = $1 AND external_id = $2 AND handoff_at IS NOT NULL",
    )
    .bind(notebook_id)
    .bind(&external_id)
    .fetch_optional(&state.db)
    .await?;
    if let Some((conversation_id,)) = paused {
        if let Some(text) = text {
            sqlx::query("INSERT INTO messages (conversation_id, role, content) VALUES ($1, 'user', $2)")
                .bind(conversation_id)
                .bind(text)
                .execute(&state.db)
                .await?;
        }
        return Ok(());
    }

    let Some(text) = text else {
        return send_text(state, &token, psid, TEXT_ONLY_REPLY, Duration::ZERO).await;
    };

    let known: Option<(Option<String>,)> = sqlx::query_as(
        "SELECT customer_name FROM conversations WHERE notebook_id = $1 AND external_id = $2",
    )
    .bind(notebook_id)
    .bind(&external_id)
    .fetch_optional(&state.db)
    .await?;
    let customer_name = match known {
        Some((Some(_),)) => None,
        _ => profile_name(state, &token, psid).await,
    };

    // Keep the message at once, then give the customer a moment: people often send
    // one thought as several short messages, and each should not get its own reply.
    let text: String = text.chars().take(MAX_INBOUND_CHARS).collect();
    let conversation_id =
        rag::store_customer_message(state, tenant_id, notebook_id, &external_id, customer_name.as_deref(), &text).await?;
    if !last_in_burst(state, conversation_id).await {
        return Ok(()); // a newer message arrived; its turn answers for all of them
    }

    // Like a person: the message is seen, read for a moment, then typed. The
    // answer still goes out if these indicators fail.
    let _ = send(state, &token, json!({ "recipient": { "id": psid }, "sender_action": "mark_seen" })).await;
    tokio::time::sleep(READING_PAUSE).await;
    let _ = send(state, &token, json!({ "recipient": { "id": psid }, "sender_action": "typing_on" })).await;
    let typing_since = std::time::Instant::now();
    match rag::answer_waiting(state, tenant_id, notebook_id, conversation_id, false).await {
        Ok(Some(answer)) => send_text(state, &token, psid, &answer, typing_since.elapsed()).await,
        Ok(None) => Ok(()),
        // Over the per-customer limit or the shop's monthly quota: stay quiet
        // rather than answer every further message with an apology.
        Err(e @ (AppError::TooManyRequests | AppError::Forbidden(_))) => {
            tracing::warn!(error = ?e, %conversation_id, "messenger message left unanswered");
            Ok(())
        }
        Err(e) => {
            tracing::error!(error = ?e, "could not answer messenger message");
            send_text(state, &token, psid, ERROR_REPLY, Duration::ZERO).await
        }
    }
}

/// Waits a moment for the customer to finish typing. True when no newer
/// message arrived in the meantime, so this turn answers the whole burst.
pub(crate) async fn last_in_burst(state: &AppState, conversation_id: Uuid) -> bool {
    let turn = {
        let mut inbound = state.inbound.lock().unwrap();
        let counter = inbound.entry(conversation_id).or_insert(0);
        *counter += 1;
        *counter
    };
    tokio::time::sleep(Duration::from_secs(state.cfg.reply_wait_seconds)).await;
    let mut inbound = state.inbound.lock().unwrap();
    if inbound.get(&conversation_id) != Some(&turn) {
        return false;
    }
    inbound.remove(&conversation_id);
    true
}

/// The customer's display name, if the Page is allowed to read it.
async fn profile_name(state: &AppState, token: &str, psid: &str) -> Option<String> {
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
    profile["name"].as_str().map(str::trim).filter(|n| !n.is_empty()).map(String::from)
}

/// Sends a message the assistant started on its own (a follow-up) to the
/// customer behind `external_id`, when that customer is on a connected channel.
pub async fn deliver(state: &AppState, notebook_id: Uuid, external_id: &str, text: &str) -> anyhow::Result<()> {
    if let Some(rest) = external_id.strip_prefix("zalo:") {
        return crate::zalo::deliver(state, notebook_id, rest, text).await;
    }
    let Some(psid) = external_id.strip_prefix("messenger:") else {
        return Ok(());
    };
    let channel: Option<(String,)> = sqlx::query_as(
        "SELECT access_token FROM channels WHERE kind = 'messenger' AND notebook_id = $1 LIMIT 1",
    )
    .bind(notebook_id)
    .fetch_optional(&state.db)
    .await?;
    match channel {
        Some((token,)) => send_text(state, &token, psid, text, Duration::ZERO).await,
        None => Ok(()),
    }
}

/// Paragraphs separated by a blank line go out as separate chat bubbles.
pub(crate) fn bubbles(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for paragraph in text.split("\n\n").map(str::trim).filter(|p| !p.is_empty()) {
        let chars: Vec<char> = paragraph.chars().collect();
        out.extend(chars.chunks(MAX_MESSAGE_CHARS).map(|part| part.iter().collect::<String>()));
    }
    out
}

/// How long a person would take to type `text`, within reason.
pub(crate) fn typing_pause(text: &str) -> Duration {
    Duration::from_millis((600 + 30 * text.chars().count() as u64).min(3500))
}

/// Sends `text` as chat bubbles, each after a typing pause. `typed` is how long
/// the typing indicator has already been showing for the first bubble.
async fn send_text(state: &AppState, token: &str, psid: &str, text: &str, typed: Duration) -> anyhow::Result<()> {
    for (index, part) in bubbles(text).into_iter().enumerate() {
        let pause = if index == 0 { typing_pause(&part).saturating_sub(typed) } else { typing_pause(&part) };
        if !pause.is_zero() {
            let _ = send(state, token, json!({ "recipient": { "id": psid }, "sender_action": "typing_on" })).await;
            tokio::time::sleep(pause).await;
        }
        send(
            state,
            token,
            json!({
                "recipient": { "id": psid },
                "messaging_type": "RESPONSE",
                "message": { "text": part },
            }),
        )
        .await?;
    }
    Ok(())
}

async fn send(state: &AppState, token: &str, body: Value) -> anyhow::Result<()> {
    let url = format!("{}/me/messages", state.cfg.fb_graph_url.trim_end_matches('/'));
    let resp = state
        .http
        .post(url)
        .query(&[("access_token", token)])
        .json(&body)
        .send()
        .await?;
    let status = resp.status();
    if !status.is_success() {
        let detail = resp.text().await.unwrap_or_default();
        anyhow::bail!("Messenger Send API returned {status}: {detail}");
    }
    // Remember what we sent, so its echo is not mistaken for a staff member's message.
    let sent: Value = resp.json().await.unwrap_or(Value::Null);
    if let Some(mid) = sent["message_id"].as_str() {
        let _ = sqlx::query("INSERT INTO channel_events (id) VALUES ($1) ON CONFLICT DO NOTHING")
            .bind(format!("messenger:{mid}"))
            .execute(&state.db)
            .await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_lines_split_bubbles() {
        assert_eq!(bubbles("Dạ có ạ.\n\n\nChị lấy size nào ạ?\n"), ["Dạ có ạ.", "Chị lấy size nào ạ?"]);
        assert_eq!(bubbles("- 1 áo\n- 2 quần"), ["- 1 áo\n- 2 quần"]);
        assert_eq!(bubbles(&"a".repeat(MAX_MESSAGE_CHARS + 5)).len(), 2);
    }
}
