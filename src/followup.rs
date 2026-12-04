//! Nudges customers who went quiet after the assistant's last message.

use std::time::Duration;

use chrono::{Timelike, Utc};
use uuid::Uuid;

use crate::error::AppError;
use crate::{channels, rag, AppState};

const CHECK_EVERY: Duration = Duration::from_secs(30);
/// Vietnam is UTC+7 all year. Nobody wants a shop texting them at night.
const VIETNAM_UTC_OFFSET_HOURS: u32 = 7;
const BATCH: i64 = 20;

pub fn spawn(state: AppState) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(CHECK_EVERY);
        loop {
            ticker.tick().await;
            if let Err(e) = run_due(&state).await {
                tracing::error!(error = ?e, "follow-up pass failed");
            }
            if let Err(e) = resume_unanswered(&state).await {
                tracing::error!(error = ?e, "resume pass failed");
            }
        }
    });
}

/// Conversations a staff member took over and then left: the customer's latest
/// message has waited longer than the shop allows, so the assistant answers it.
/// Runs at any hour, because the customer is the one waiting.
async fn resume_unanswered(state: &AppState) -> Result<(), AppError> {
    let due: Vec<(Uuid, Uuid, Uuid, Option<String>, i64)> = sqlx::query_as(
        "SELECT c.id, c.tenant_id, c.notebook_id, c.external_id, last.id
         FROM conversations c
         JOIN notebooks n ON n.id = c.notebook_id
         JOIN tenants t ON t.id = c.tenant_id AND t.status = 'active'
         JOIN LATERAL (SELECT id, role, created_at FROM messages m
                       WHERE m.conversation_id = c.id ORDER BY m.id DESC LIMIT 1) last ON true
         WHERE c.handoff_at IS NOT NULL
           AND n.resume_minutes > 0
           AND last.role = 'user'
           AND last.created_at < now() - make_interval(mins => n.resume_minutes)
           AND last.created_at > now() - interval '23 hours'
           AND c.resume_tried_message IS DISTINCT FROM last.id
         ORDER BY last.created_at
         LIMIT $1",
    )
    .bind(BATCH)
    .fetch_all(&state.db)
    .await?;
    for (conversation_id, tenant_id, notebook_id, external_id, message_id) in due {
        // Mark the attempt first, so a failing conversation cannot be retried forever.
        sqlx::query("UPDATE conversations SET resume_tried_message = $2 WHERE id = $1")
            .bind(conversation_id)
            .bind(message_id)
            .execute(&state.db)
            .await?;
        match rag::answer_waiting(state, tenant_id, notebook_id, conversation_id, true).await {
            Ok(Some(text)) => {
                if let Some(external_id) = external_id {
                    if let Err(e) = channels::deliver(state, notebook_id, &external_id, &text).await {
                        tracing::error!(error = ?e, %conversation_id, "could not deliver resumed reply");
                    }
                }
            }
            Ok(None) => {}
            Err(e) => tracing::error!(error = ?e, %conversation_id, "could not resume conversation"),
        }
    }
    Ok(())
}

type Due = (Uuid, Uuid, Option<String>, Option<String>, Uuid, String, String, i32, i32, i32);

async fn run_due(state: &AppState) -> Result<(), AppError> {
    let hour = (Utc::now().hour() + VIETNAM_UTC_OFFSET_HOURS) % 24;
    if !(state.cfg.followup_from_hour..state.cfg.followup_until_hour).contains(&hour) {
        return Ok(());
    }
    // Due: the assistant spoke last, long enough ago (each follow-up waits twice
    // as long as the one before, as a person gives up gradually); the customer wrote within
    // the last 23 hours (Messenger only allows replies for 24); no staff member
    // has taken over; and the conversation has not already produced an order.
    let due: Vec<Due> = sqlx::query_as(
        "SELECT c.id, c.tenant_id, c.external_id, c.customer_name, n.id, n.instructions, n.persona,
                n.followup_minutes, n.followup_max, c.followups_sent
         FROM conversations c
         JOIN notebooks n ON n.id = c.notebook_id
         JOIN tenants t ON t.id = c.tenant_id AND t.status = 'active'
         JOIN LATERAL (SELECT role, created_at FROM messages m
                       WHERE m.conversation_id = c.id ORDER BY m.id DESC LIMIT 1) last ON true
         WHERE n.followup_max > 0
           AND c.handoff_at IS NULL
           AND c.followups_sent < n.followup_max
           AND last.role = 'assistant'
           AND last.created_at < now() - make_interval(mins => n.followup_minutes * (1 << c.followups_sent))
           AND (SELECT max(m.created_at) FROM messages m
                WHERE m.conversation_id = c.id AND m.role = 'user') > now() - interval '23 hours'
           AND NOT EXISTS (SELECT 1 FROM orders o WHERE o.conversation_id = c.id
                           AND o.created_at > now() - interval '24 hours')
         ORDER BY last.created_at
         LIMIT $1",
    )
    .bind(BATCH)
    .fetch_all(&state.db)
    .await?;

    for (conversation_id, tenant_id, external_id, customer_name, notebook_id, instructions, persona, minutes, max, sent) in due {
        // Count the attempt first, so a failing conversation cannot be retried forever.
        sqlx::query("UPDATE conversations SET followups_sent = followups_sent + 1 WHERE id = $1")
            .bind(conversation_id)
            .execute(&state.db)
            .await?;
        let input = rag::FollowUpInput {
            tenant_id,
            conversation_id,
            instructions,
            persona,
            customer_name,
            quiet_minutes: minutes * (1 << sent),
            number: sent + 1,
            max,
        };
        match rag::follow_up(state, input).await {
            Ok(Some(text)) => {
                if let Some(external_id) = external_id {
                    if let Err(e) = channels::deliver(state, notebook_id, &external_id, &text).await {
                        tracing::error!(error = ?e, %conversation_id, "could not deliver follow-up");
                    }
                }
            }
            // Nothing left to pick up: stop following up until the customer writes again.
            Ok(None) => {
                sqlx::query("UPDATE conversations SET followups_sent = $2 WHERE id = $1")
                    .bind(conversation_id)
                    .bind(max)
                    .execute(&state.db)
                    .await?;
            }
            Err(e) => tracing::error!(error = ?e, %conversation_id, "could not write follow-up"),
        }
    }
    Ok(())
}
