//! "Teach the AI" chat: the shop owner tells a trainer model what changed, in
//! plain language, and it keeps the assistant's knowledge notes and
//! instructions up to date.

use axum::extract::{Path, State};
use axum::routing::post;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::auth::Tenant;
use crate::error::AppError;
use crate::ingest::{self, Input};
use crate::{llm, persona, AppState};

const MAX_TURNS: usize = 40;
const MAX_TURN_CHARS: usize = 20_000;
/// Text of existing notes shown to the trainer; longer knowledge bases are listed by title.
const NOTES_BUDGET_CHARS: usize = 60_000;
const MAX_NOTE_CHARS: usize = 30_000;

const TRAINER_PROMPT: &str = "\
You help the owner of a Vietnamese business keep their customer-chat AI assistant up to \
date. The owner is not technical. They tell you, in ordinary chat, what the assistant should \
know or how it should behave — a new price, a changed policy, a schedule, a correction to \
something it said wrong — and you turn that into saved changes.

The assistant has two things you can change:

- Knowledge notes: the facts it answers customers from (prices, schedules, policies, \
procedures). Each note has a title and plain-text content. Facts belong here.
- Instructions: how it behaves — tone, forms of address, what to prioritise, what never to \
say, when to pass a customer to staff. Behaviour belongs here.

How to work:

- Reply in Vietnamese, briefly and plainly, as a helpful colleague would in chat. No \
markdown symbols; the chat shows plain text.
- Before saving, make sure the change is complete and unambiguous. If something a customer \
would need is missing or unclear — which product or option it applies to, the amount, from \
when, whether it replaces the old information or adds to it — ask. One or two short \
questions at a time, and only questions that matter; don't interrogate the owner about \
details they clearly don't care about.
- When the change is clear, save it straight away with the tools. Don't ask for permission \
to save something the owner has just told you to change.
- When new information changes something in an existing note, rewrite that note with \
save_note and its source_id, keeping everything else in it intact. Never leave the old and \
the new fact side by side in different notes, because the assistant would not know which \
one is right. Create a new note only for a new topic.
- Write notes as clear, complete Vietnamese sentences that make sense on their own, with \
exact figures and units. Keep the owner's facts exactly as given; don't add facts, \
assumptions or marketing language of your own.
- update_instructions replaces the whole instructions text, so include everything that \
should remain along with the change.
- After saving, tell the owner in one or two sentences what you changed, so they can check \
it. If they taught you something that contradicts an existing note and you can't tell which \
is right, ask instead of guessing.
- Files and web pages the owner adds go into the knowledge base directly. Once processed \
you can read their text like a note, and save_note with their source_id replaces them with \
a corrected note. A source shown without text is still being processed or too long to show: \
if a fact in it is out of date, say so and offer to save the correct fact as a note.";

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/notebooks/{id}/train", post(train).get(history))
        .route("/v1/notebooks/{id}/train/reset", post(reset))
        .route("/v1/notebooks/{id}/train/file", post(file_note))
}

/// Turns of the teaching chat shown to the owner when they open it.
const HISTORY_LIMIT: i64 = 300;

#[derive(Deserialize)]
struct Turn {
    role: String,
    content: String,
}

#[derive(Deserialize)]
struct TrainRequest {
    /// The owner's new message; earlier turns come from the saved history.
    message: Option<String>,
    /// Older clients send the whole conversation instead, ending with the owner's message.
    messages: Option<Vec<Turn>>,
}

async fn require_notebook(state: &AppState, tenant: &Tenant, id: Uuid) -> Result<(), AppError> {
    let owned: Option<(Uuid,)> = sqlx::query_as("SELECT id FROM notebooks WHERE id = $1 AND tenant_id = $2")
        .bind(id)
        .bind(tenant.id)
        .fetch_optional(&state.db)
        .await?;
    owned.map(|_| ()).ok_or(AppError::NotFound)
}

/// The saved teaching chat, oldest first, including "start over" markers.
async fn history(State(state): State<AppState>, tenant: Tenant, Path(id): Path<Uuid>) -> Result<Json<Value>, AppError> {
    require_notebook(&state, &tenant, id).await?;
    let mut rows: Vec<(String, String, Value, chrono::DateTime<chrono::Utc>)> = sqlx::query_as(
        "SELECT role, content, changes, created_at FROM train_messages WHERE notebook_id = $1 ORDER BY id DESC LIMIT $2",
    )
    .bind(id)
    .bind(HISTORY_LIMIT)
    .fetch_all(&state.db)
    .await?;
    rows.reverse();
    Ok(Json(json!(rows
        .into_iter()
        .map(|(role, content, changes, at)| json!({ "role": role, "content": content, "changes": changes, "created_at": at }))
        .collect::<Vec<_>>())))
}

/// "Start over": the trainer forgets the chat so far, the owner can still read it.
async fn reset(State(state): State<AppState>, tenant: Tenant, Path(id): Path<Uuid>) -> Result<axum::http::StatusCode, AppError> {
    require_notebook(&state, &tenant, id).await?;
    sqlx::query("INSERT INTO train_messages (tenant_id, notebook_id, role) VALUES ($1, $2, 'reset')")
        .bind(tenant.id)
        .bind(id)
        .execute(&state.db)
        .await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct FileNote {
    name: String,
}

/// Records in the teaching chat that the owner attached a file, so the trainer knows about it.
async fn file_note(
    State(state): State<AppState>,
    tenant: Tenant,
    Path(id): Path<Uuid>,
    Json(body): Json<FileNote>,
) -> Result<axum::http::StatusCode, AppError> {
    require_notebook(&state, &tenant, id).await?;
    let name: String = body.name.trim().chars().take(200).collect();
    sqlx::query(
        "INSERT INTO train_messages (tenant_id, notebook_id, role, content, changes) VALUES ($1, $2, 'user', $3, $4)",
    )
    .bind(tenant.id)
    .bind(id)
    .bind(format!("(Tôi vừa đính kèm tệp \"{name}\" vào kho kiến thức.)"))
    .bind(json!([{ "type": "file_added", "title": name }]))
    .execute(&state.db)
    .await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

/// The turns since the last "start over", as the trainer should see them.
async fn saved_turns(state: &AppState, notebook_id: Uuid) -> Result<Vec<Turn>, AppError> {
    let mut rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT role, content FROM train_messages
         WHERE notebook_id = $1
           AND id > COALESCE((SELECT max(id) FROM train_messages WHERE notebook_id = $1 AND role = 'reset'), 0)
         ORDER BY id DESC LIMIT $2",
    )
    .bind(notebook_id)
    .bind(MAX_TURNS as i64 - 1)
    .fetch_all(&state.db)
    .await?;
    rows.reverse();
    // The API needs the conversation to open with the owner.
    while rows.first().is_some_and(|(role, _)| role != "user") {
        rows.remove(0);
    }
    Ok(rows.into_iter().map(|(role, content)| Turn { role, content }).collect())
}

fn tools() -> Value {
    json!([
        {
            "name": "save_note",
            "description": "Create a knowledge note, or replace an existing note's content. \
Pass the note's source_id to replace it (the full new content, not just the changed part), \
or null to create a new note.",
            "strict": true,
            "input_schema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["source_id", "title", "content"],
                "properties": {
                    "source_id": { "type": ["string", "null"] },
                    "title": { "type": "string" },
                    "content": { "type": "string" }
                }
            }
        },
        {
            "name": "delete_source",
            "description": "Remove a note or file from the knowledge base, when the owner says it no longer applies.",
            "strict": true,
            "input_schema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["source_id"],
                "properties": { "source_id": { "type": "string" } }
            }
        },
        {
            "name": "update_instructions",
            "description": "Replace the assistant's behaviour instructions with new text.",
            "strict": true,
            "input_schema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["instructions"],
                "properties": { "instructions": { "type": "string" } }
            }
        }
    ])
}

/// The assistant's current state, as the trainer sees it.
async fn snapshot(state: &AppState, notebook_id: Uuid) -> Result<String, AppError> {
    let (name, instructions, persona_id): (String, String, String) =
        sqlx::query_as("SELECT name, instructions, persona FROM notebooks WHERE id = $1")
            .bind(notebook_id)
            .fetch_one(&state.db)
            .await?;
    let sources: Vec<(Uuid, String, String, Option<String>)> = sqlx::query_as(
        "SELECT id, kind, title, content FROM sources WHERE notebook_id = $1 ORDER BY created_at",
    )
    .bind(notebook_id)
    .fetch_all(&state.db)
    .await?;

    let role = persona::get(&persona_id).map(|p| p.label).unwrap_or("");
    let mut out = format!("Assistant: {name}\nRole: {role}\n\n<instructions>\n{}\n</instructions>\n\n", instructions.trim());
    out.push_str("Knowledge base:\n");
    if sources.is_empty() {
        out.push_str("(empty)\n");
    }
    let mut budget = NOTES_BUDGET_CHARS;
    for (id, kind, title, content) in sources {
        let tag = if kind == "text" { "note" } else { kind.as_str() };
        match content {
            Some(text) if text.chars().count() <= budget => {
                budget -= text.chars().count();
                out.push_str(&format!("<{tag} source_id=\"{id}\" title=\"{title}\">\n{text}\n</{tag}>\n"));
            }
            Some(_) => out.push_str(&format!("<{tag} source_id=\"{id}\" title=\"{title}\" content=\"too long to show\"/>\n")),
            None => out.push_str(&format!("<{tag} source_id=\"{id}\" title=\"{title}\"/>\n")),
        }
    }
    Ok(out)
}

/// Runs one tool call. `Ok` carries (result for the model, change shown to the owner).
async fn apply(state: &AppState, tenant: &Tenant, notebook_id: Uuid, name: &str, input: &Value) -> Result<(String, Value), String> {
    let failed = |e: sqlx::Error| {
        tracing::error!(error = %e, "trainer tool failed");
        "the change could not be saved because of a server error".to_string()
    };
    let source_id = |value: &Value| -> Result<Uuid, String> {
        value.as_str().and_then(|s| Uuid::parse_str(s).ok()).ok_or_else(|| "source_id is not a valid id from the knowledge base".to_string())
    };
    match name {
        "save_note" => {
            let title = input["title"].as_str().map(str::trim).unwrap_or("");
            let content = input["content"].as_str().map(str::trim).unwrap_or("");
            if title.is_empty() || content.is_empty() {
                return Err("title and content are required".into());
            }
            if content.chars().count() > MAX_NOTE_CHARS {
                return Err(format!("a note can hold at most {MAX_NOTE_CHARS} characters; split it by topic"));
            }
            let replaced = if input["source_id"].is_null() {
                false
            } else {
                let id = source_id(&input["source_id"])?;
                let done = sqlx::query("DELETE FROM sources WHERE id = $1 AND notebook_id = $2")
                    .bind(id)
                    .bind(notebook_id)
                    .execute(&state.db)
                    .await
                    .map_err(failed)?;
                if done.rows_affected() == 0 {
                    return Err("no source with that source_id in the knowledge base".into());
                }
                true
            };
            let id = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO sources (id, tenant_id, notebook_id, kind, title, content) VALUES ($1, $2, $3, 'text', $4, $5)",
            )
            .bind(id)
            .bind(tenant.id)
            .bind(notebook_id)
            .bind(title)
            .bind(content)
            .execute(&state.db)
            .await
            .map_err(failed)?;
            ingest::spawn(state.clone(), tenant.id, notebook_id, id, Input::Text(content.to_string()));
            let kind = if replaced { "note_updated" } else { "note_created" };
            Ok((format!("saved; the note's source_id is now {id}"), json!({ "type": kind, "title": title, "source_id": id })))
        }
        "delete_source" => {
            let id = source_id(&input["source_id"])?;
            let title: Option<(String,)> =
                sqlx::query_as("DELETE FROM sources WHERE id = $1 AND notebook_id = $2 RETURNING title")
                    .bind(id)
                    .bind(notebook_id)
                    .fetch_optional(&state.db)
                    .await
                    .map_err(failed)?;
            match title {
                Some((title,)) => Ok(("deleted".into(), json!({ "type": "source_deleted", "title": title }))),
                None => Err("no source with that source_id".into()),
            }
        }
        "update_instructions" => {
            let text = input["instructions"].as_str().map(str::trim).unwrap_or("");
            if text.chars().count() > MAX_TURN_CHARS {
                return Err("instructions are too long; keep them under 20000 characters".into());
            }
            sqlx::query("UPDATE notebooks SET instructions = $2 WHERE id = $1")
                .bind(notebook_id)
                .bind(text)
                .execute(&state.db)
                .await
                .map_err(failed)?;
            Ok(("saved".into(), json!({ "type": "instructions_updated", "title": "Hướng dẫn cho AI" })))
        }
        _ => Err("unknown tool".into()),
    }
}

async fn train(
    State(state): State<AppState>,
    tenant: Tenant,
    Path(id): Path<Uuid>,
    Json(body): Json<TrainRequest>,
) -> Result<Json<Value>, AppError> {
    require_notebook(&state, &tenant, id).await?;

    // With `message`, the conversation is the saved history plus the new message,
    // and both sides of this turn are saved afterwards.
    let new_message = body.message.as_deref().map(str::trim).filter(|m| !m.is_empty()).map(String::from);
    let all_turns: Vec<Turn> = match (&new_message, body.messages) {
        (Some(message), _) => {
            let mut turns = saved_turns(&state, id).await?;
            turns.push(Turn { role: "user".into(), content: message.clone() });
            turns
        }
        (None, Some(messages)) => messages,
        (None, None) => return Err(AppError::BadRequest("'message' is required".into())),
    };
    let turns: Vec<&Turn> = all_turns.iter().filter(|t| !t.content.trim().is_empty()).collect();
    let valid = !turns.is_empty()
        && turns.len() <= MAX_TURNS
        && turns.iter().all(|t| matches!(t.role.as_str(), "user" | "assistant") && t.content.chars().count() <= MAX_TURN_CHARS)
        && turns.first().is_some_and(|t| t.role == "user")
        && turns.last().is_some_and(|t| t.role == "user");
    if !valid {
        return Err(AppError::BadRequest(
            "Cuộc trò chuyện quá dài hoặc không hợp lệ. Bấm \"Bắt đầu lại\" rồi thử lại.".into(),
        ));
    }
    // The API wants alternating turns; merge neighbours with the same role.
    let mut messages: Vec<Value> = Vec::new();
    for turn in turns {
        match messages.last_mut() {
            Some(last) if last["role"] == turn.role.as_str() => {
                let joined = format!("{}\n\n{}", last["content"].as_str().unwrap_or(""), turn.content.trim());
                last["content"] = json!(joined);
            }
            _ => messages.push(json!({ "role": turn.role, "content": turn.content.trim() })),
        }
    }

    let mut changes: Vec<Value> = Vec::new();
    let mut reply = String::new();
    // Built once: the model's thinking blocks are bound to the system prompt, so it
    // must not change between the passes of one request. Tool results carry the
    // ids of notes rewritten along the way.
    let system = format!(
        "{TRAINER_PROMPT}\n\n## The assistant right now\n\n{}",
        snapshot(&state, id).await?
    );
    for _ in 0..6 {
        let request = json!({
            "model": state.settings().llm_model,
            "max_tokens": 8000,
            "system": system,
            "messages": messages,
            "output_config": { "effort": state.settings().llm_effort },
            "tools": tools(),
        });
        let resp = llm::send(&state, &request, false).await?;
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
        if resp["stop_reason"] != "tool_use" {
            break;
        }
        let mut results = Vec::new();
        for block in content.iter().filter(|b| b["type"] == "tool_use") {
            let outcome = apply(&state, &tenant, id, block["name"].as_str().unwrap_or(""), &block["input"]).await;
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
            "Mình chưa xử lý được yêu cầu này, bạn nói lại giúp mình nhé.".into()
        } else {
            "Mình đã lưu thay đổi.".into()
        };
    }
    if let Some(message) = new_message {
        let mut tx = state.db.begin().await?;
        sqlx::query("INSERT INTO train_messages (tenant_id, notebook_id, role, content) VALUES ($1, $2, 'user', $3)")
            .bind(tenant.id)
            .bind(id)
            .bind(&message)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO train_messages (tenant_id, notebook_id, role, content, changes) VALUES ($1, $2, 'assistant', $3, $4)",
        )
        .bind(tenant.id)
        .bind(id)
        .bind(&reply)
        .bind(json!(changes))
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
    }
    Ok(Json(json!({ "reply": reply, "changes": changes })))
}
