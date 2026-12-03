//! Customers who want the business to contact them (enrolment, booking, quote).

use serde_json::{json, Value};
use uuid::Uuid;

use crate::orders::{normalize_phone, OrderCtx};
use crate::AppState;

/// Tool definition offered to Claude when the assistant's job is collecting contacts.
pub fn tool() -> Value {
    json!({
        "name": "create_lead",
        "description": "Record a customer who wants to sign up or wants the business to contact \
them, so that a staff member calls them. Call it as soon as you have their name and phone \
number and know what they are interested in; put anything the staff should know before \
calling (preferred time, location, a question you could not answer) in `note`. Calling it \
again for the same customer updates their record. If it returns an error, fix what the error \
describes, usually by asking the customer, and call it again.",
        "strict": true,
        "input_schema": {
            "type": "object",
            "additionalProperties": false,
            "required": ["name", "phone", "interest", "note"],
            "properties": {
                "name": { "type": "string" },
                "phone": { "type": "string" },
                "interest": { "type": "string", "description": "What they want, e.g. \"Học bằng B số tự động\"" },
                "note": { "type": ["string", "null"] }
            }
        }
    })
}

/// Saves the lead. `Err` is a message for the model explaining what to fix.
pub async fn create(state: &AppState, ctx: &OrderCtx, input: &Value) -> Result<Value, String> {
    let text = |field: &str| input[field].as_str().map(str::trim).unwrap_or("").to_string();
    let name = text("name");
    if name.is_empty() {
        return Err("name is required; ask the customer for it".into());
    }
    let Some(phone) = normalize_phone(&text("phone")) else {
        return Err("the phone number is not a valid Vietnamese number; ask the customer to check it".into());
    };
    let failed = |e: sqlx::Error| {
        tracing::error!(error = %e, "could not save lead");
        "the record could not be saved; tell the customer a staff member will follow up".to_string()
    };

    // One record per customer and conversation; later calls refine it.
    let updated = sqlx::query(
        "UPDATE leads SET name = $3, interest = $4, note = COALESCE($5, note)
         WHERE conversation_id = $1 AND phone = $2",
    )
    .bind(ctx.conversation_id)
    .bind(&phone)
    .bind(&name)
    .bind(text("interest"))
    .bind(input["note"].as_str())
    .execute(&state.db)
    .await
    .map_err(failed)?;
    if updated.rows_affected() == 0 {
        sqlx::query(
            "INSERT INTO leads (id, tenant_id, notebook_id, conversation_id, name, phone, interest, note)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(Uuid::new_v4())
        .bind(ctx.tenant_id)
        .bind(ctx.notebook_id)
        .bind(ctx.conversation_id)
        .bind(&name)
        .bind(&phone)
        .bind(text("interest"))
        .bind(input["note"].as_str())
        .execute(&state.db)
        .await
        .map_err(failed)?;
    }
    Ok(json!({ "saved": true, "name": name, "phone": phone, "next": "a staff member will call the customer" }))
}
