use std::time::Duration;

use serde_json::{json, Value};

use crate::config::EMBED_DIM;
use crate::error::AppError;
use crate::AppState;

const BATCH: usize = 64;

/// Embeds `texts` in order. `is_query` picks the query-side encoding where the
/// provider distinguishes it from documents.
pub async fn embed(
    state: &AppState,
    texts: &[String],
    is_query: bool,
) -> Result<Vec<Vec<f32>>, AppError> {
    let cfg = &state.cfg;
    if cfg.embed_api_key.is_empty() {
        return Err(AppError::Upstream("EMBED_API_KEY is not configured".into()));
    }
    let url = format!("{}/embeddings", cfg.embed_base_url.trim_end_matches('/'));
    let mut out = Vec::with_capacity(texts.len());

    for batch in texts.chunks(BATCH) {
        let mut body = json!({ "model": cfg.embed_model, "input": batch });
        if cfg.embed_provider == "voyage" {
            body["input_type"] = json!(if is_query { "query" } else { "document" });
            body["output_dimension"] = json!(EMBED_DIM);
        } else {
            body["dimensions"] = json!(EMBED_DIM);
        }

        let payload = send(state, &url, &body, is_query).await?;

        let mut rows: Vec<(u64, Vec<f32>)> = payload["data"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .enumerate()
                    .map(|(i, item)| {
                        let index = item["index"].as_u64().unwrap_or(i as u64);
                        let vector = item["embedding"]
                            .as_array()
                            .map(|v| v.iter().filter_map(|x| x.as_f64()).map(|x| x as f32).collect())
                            .unwrap_or_default();
                        (index, vector)
                    })
                    .collect()
            })
            .unwrap_or_default();
        rows.sort_by_key(|(index, _)| *index);

        if rows.len() != batch.len() || rows.iter().any(|(_, v)| v.len() != EMBED_DIM) {
            return Err(AppError::Upstream(format!(
                "embedding provider did not return {} vectors of {EMBED_DIM} dimensions; check EMBED_MODEL",
                batch.len()
            )));
        }
        out.extend(rows.into_iter().map(|(_, v)| v));
    }
    Ok(out)
}

/// Posts one batch, waiting out rate limits and transient failures. Ingestion
/// runs in the background and can wait a long time; a customer waiting on a
/// chat answer cannot.
async fn send(state: &AppState, url: &str, body: &Value, is_query: bool) -> Result<Value, AppError> {
    let delays: &[u64] = if is_query { &[1, 3] } else { &[5, 15, 30, 45] };
    let mut attempt = 0;
    loop {
        let failure = match state
            .http
            .post(url)
            .bearer_auth(&state.cfg.embed_api_key)
            .json(body)
            .send()
            .await
        {
            Ok(resp) => {
                let status = resp.status();
                let payload: Value = resp.json().await.unwrap_or(Value::Null);
                if status.is_success() {
                    return Ok(payload);
                }
                tracing::warn!(%status, %payload, "embedding provider error");
                let message = format!("embedding provider returned {status}");
                if !(status.as_u16() == 429 || status.is_server_error()) {
                    return Err(AppError::Upstream(message));
                }
                message
            }
            Err(e) => format!("embedding request failed: {e}"),
        };
        let Some(delay) = delays.get(attempt) else {
            return Err(AppError::Upstream(failure));
        };
        attempt += 1;
        tokio::time::sleep(Duration::from_secs(*delay)).await;
    }
}

/// pgvector text literal, bound as `$n::vector`.
pub fn to_pgvector(v: &[f32]) -> String {
    let parts: Vec<String> = v.iter().map(|x| x.to_string()).collect();
    format!("[{}]", parts.join(","))
}
