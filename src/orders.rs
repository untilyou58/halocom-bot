use serde_json::{json, Value};
use uuid::Uuid;

use crate::AppState;

pub struct OrderCtx {
    pub tenant_id: Uuid,
    pub notebook_id: Uuid,
    pub conversation_id: Uuid,
    /// The assistant records contacts (create_lead) instead of orders.
    pub lead_mode: bool,
}

/// Tool definition offered to Claude in every chat.
pub fn tool() -> Value {
    json!({
        "name": "create_order",
        "description": "Record the customer's order so staff can confirm and fulfil it. \
Call it once, right after the customer has explicitly confirmed your recap of the order, and \
only when you have every required detail. Use prices and the shipping fee exactly as the \
documents state them. The result contains the order code to give the customer. If it returns \
an error, fix what the error describes (usually by asking the customer) and call it again.",
        "strict": true,
        "input_schema": {
            "type": "object",
            "additionalProperties": false,
            "required": ["items", "shipping_fee", "recipient_name", "phone", "address", "payment_method", "note"],
            "properties": {
                "items": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["name", "quantity", "unit_price"],
                        "properties": {
                            "name": { "type": "string", "description": "Product and variant, e.g. \"Pancake dâu\"" },
                            "quantity": { "type": "integer" },
                            "unit_price": { "type": "integer", "description": "VND for one unit" }
                        }
                    }
                },
                "shipping_fee": {
                    "type": ["integer", "null"],
                    "description": "VND. null when the documents do not let you determine it."
                },
                "recipient_name": { "type": "string" },
                "phone": { "type": "string" },
                "address": { "type": "string" },
                "payment_method": { "type": ["string", "null"], "description": "e.g. \"COD\", \"Chuyển khoản\"" },
                "note": { "type": ["string", "null"] }
            }
        }
    })
}

/// Vietnamese numbers as customers type them ("0912 345 678", "+84912345678")
/// to the national form "0912345678".
pub fn normalize_phone(raw: &str) -> Option<String> {
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    let national = match digits.strip_prefix("84") {
        Some(rest) if raw.trim_start().starts_with('+') || digits.len() >= 11 => format!("0{rest}"),
        _ => digits,
    };
    let valid = national.starts_with('0') && matches!(national.len(), 10 | 11);
    valid.then_some(national)
}

/// Saves the order. `Err` is a message for the model explaining what to fix.
pub async fn create(state: &AppState, ctx: &OrderCtx, input: &Value) -> Result<Value, String> {
    let text = |field: &str| input[field].as_str().map(str::trim).unwrap_or("").to_string();

    let mut items = Vec::new();
    let mut subtotal: i64 = 0;
    for item in input["items"].as_array().into_iter().flatten() {
        let name = item["name"].as_str().map(str::trim).unwrap_or("");
        let quantity = item["quantity"].as_i64().unwrap_or(0);
        let unit_price = item["unit_price"].as_i64().unwrap_or(-1);
        if name.is_empty() || !(1..=1000).contains(&quantity) || !(0..=1_000_000_000).contains(&unit_price) {
            return Err("each item needs a name, a quantity from 1 to 1000 and a unit price in VND".into());
        }
        subtotal += quantity * unit_price;
        items.push(json!({ "name": name, "quantity": quantity, "unit_price": unit_price }));
    }
    if items.is_empty() {
        return Err("the order has no items".into());
    }

    let recipient_name = text("recipient_name");
    let address = text("address");
    if recipient_name.is_empty() || address.is_empty() {
        return Err("recipient_name and address are required; ask the customer for them".into());
    }
    let Some(phone) = normalize_phone(&text("phone")) else {
        return Err("the phone number is not a valid Vietnamese number; ask the customer to check it".into());
    };
    let shipping_fee = input["shipping_fee"].as_i64().filter(|fee| (0..=100_000_000).contains(fee));
    let total = subtotal + shipping_fee.unwrap_or(0);
    let items = Value::Array(items);

    let summary = |code: &str| {
        json!({
            "order_code": code,
            "subtotal": subtotal,
            "shipping_fee": shipping_fee,
            "total": total,
            "status": "pending staff confirmation",
        })
    };
    let failed = |e: sqlx::Error| {
        tracing::error!(error = %e, "could not save order");
        "the order could not be saved; tell the customer a staff member will follow up".to_string()
    };

    // The model may call again when the customer repeats "ok": same order, same code.
    let existing: Option<(String,)> = sqlx::query_as(
        "SELECT code FROM orders
         WHERE conversation_id = $1 AND status = 'pending' AND items = $2 AND phone = $3 AND address = $4",
    )
    .bind(ctx.conversation_id)
    .bind(&items)
    .bind(&phone)
    .bind(&address)
    .fetch_optional(&state.db)
    .await
    .map_err(failed)?;
    if let Some((code,)) = existing {
        return Ok(summary(&code));
    }

    let id = Uuid::new_v4();
    let code = format!("DH{}", &id.simple().to_string()[..6].to_uppercase());
    sqlx::query(
        "INSERT INTO orders (id, tenant_id, notebook_id, conversation_id, code, items, subtotal,
                             shipping_fee, total, recipient_name, phone, address, payment_method, note)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)",
    )
    .bind(id)
    .bind(ctx.tenant_id)
    .bind(ctx.notebook_id)
    .bind(ctx.conversation_id)
    .bind(&code)
    .bind(&items)
    .bind(subtotal)
    .bind(shipping_fee)
    .bind(total)
    .bind(&recipient_name)
    .bind(&phone)
    .bind(&address)
    .bind(input["payment_method"].as_str())
    .bind(input["note"].as_str())
    .execute(&state.db)
    .await
    .map_err(failed)?;

    Ok(summary(&code))
}

#[cfg(test)]
mod tests {
    use super::normalize_phone;

    #[test]
    fn phones_are_normalized() {
        assert_eq!(normalize_phone("0912 345 678").as_deref(), Some("0912345678"));
        assert_eq!(normalize_phone("+84 912.345.678").as_deref(), Some("0912345678"));
        assert_eq!(normalize_phone("84912345678").as_deref(), Some("0912345678"));
        assert_eq!(normalize_phone("024 3825 1234").as_deref(), Some("02438251234"));
        assert_eq!(normalize_phone("12345"), None);
        assert_eq!(normalize_phone("912345678"), None);
    }
}
