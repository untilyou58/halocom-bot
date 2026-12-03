//! Username/password accounts for the web app.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::anyhow;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use axum::extract::State;
use axum::http::header::AUTHORIZATION;
use axum::http::HeaderMap;
use axum::routing::post;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::auth::{self, Admin};
use crate::error::AppError;
use crate::AppState;

/// Failed sign-ins per username: (count, time of the first failure).
pub type LoginAttempts = Arc<Mutex<HashMap<String, (u32, Instant)>>>;

const MAX_FAILURES: u32 = 8;
const FAILURE_WINDOW: Duration = Duration::from_secs(10 * 60);
const SESSION_DAYS: i32 = 30;
pub const MIN_PASSWORD_CHARS: usize = 8;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/auth/login", post(login))
        .route("/auth/logout", post(logout))
        .route("/admin/users", post(create_user))
}

pub fn hash_password(password: &str) -> Result<String, AppError> {
    let salt = SaltString::encode_b64(Uuid::new_v4().as_bytes()).map_err(|e| anyhow!("salt: {e}"))?;
    let hash = Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| anyhow!("hash password: {e}"))?;
    Ok(hash.to_string())
}

pub fn verify_password(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash)
        .map(|parsed| Argon2::default().verify_password(password.as_bytes(), &parsed).is_ok())
        .unwrap_or(false)
}

/// Verified when the username does not exist, so both cases take the same time.
fn dummy_hash() -> &'static str {
    static HASH: OnceLock<String> = OnceLock::new();
    HASH.get_or_init(|| hash_password("no such account").unwrap_or_default())
}

fn normalize_username(raw: &str) -> Result<String, AppError> {
    let name = raw.trim().to_lowercase();
    let valid = (3..=32).contains(&name.chars().count())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if valid {
        Ok(name)
    } else {
        Err(AppError::BadRequest(
            "'username' must be 3-32 characters: letters, digits, '.', '_' or '-'".into(),
        ))
    }
}

#[derive(Deserialize)]
struct Login {
    username: String,
    password: String,
}

async fn login(State(state): State<AppState>, Json(body): Json<Login>) -> Result<Json<Value>, AppError> {
    // A name that could never be an account still gets the generic answer.
    let username = normalize_username(&body.username).map_err(|_| AppError::Unauthorized)?;
    {
        let mut attempts = state.logins.lock().unwrap();
        attempts.retain(|_, (_, first)| first.elapsed() < FAILURE_WINDOW);
        if attempts.get(&username).is_some_and(|(count, _)| *count >= MAX_FAILURES) {
            return Err(AppError::TooManyRequests);
        }
    }

    let row: Option<(Uuid, String, String, bool, String)> = sqlx::query_as(
        "SELECT u.id, u.password_hash, t.name, u.is_admin, t.status FROM users u \
         JOIN tenants t ON t.id = u.tenant_id WHERE u.username = $1",
    )
    .bind(&username)
    .fetch_optional(&state.db)
    .await?;

    let hash = row.as_ref().map(|r| r.1.clone()).unwrap_or_else(|| dummy_hash().to_string());
    let password = body.password;
    let matches = tokio::task::spawn_blocking(move || verify_password(&password, &hash))
        .await
        .map_err(|e| anyhow!("verify task: {e}"))?;

    let Some((user_id, _, shop, is_admin, status)) = row.filter(|_| matches) else {
        let mut attempts = state.logins.lock().unwrap();
        attempts.entry(username).or_insert((0, Instant::now())).0 += 1;
        return Err(AppError::Unauthorized);
    };
    state.logins.lock().unwrap().remove(&username);
    if status != "active" {
        return Err(AppError::Forbidden("Shop này đang tạm khoá. Liên hệ quản trị viên Halocom AI.".into()));
    }

    let token = format!("st_{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    sqlx::query("DELETE FROM sessions WHERE expires_at < now()").execute(&state.db).await?;
    sqlx::query(
        "INSERT INTO sessions (token_hash, user_id, expires_at) \
         VALUES ($1, $2, now() + make_interval(days => $3))",
    )
    .bind(auth::hash_key(&token))
    .bind(user_id)
    .bind(SESSION_DAYS)
    .execute(&state.db)
    .await?;

    Ok(Json(json!({ "token": token, "username": username, "shop": shop, "is_admin": is_admin })))
}

async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<Value>, AppError> {
    let token = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or(AppError::Unauthorized)?;
    sqlx::query("DELETE FROM sessions WHERE token_hash = $1")
        .bind(auth::hash_key(token.trim()))
        .execute(&state.db)
        .await?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct CreateUser {
    username: String,
    password: String,
    /// Name of a new shop to create for this account.
    shop: Option<String>,
    /// Or an existing shop to add the account to.
    tenant_id: Option<Uuid>,
    /// Platform administrator: may manage every shop.
    #[serde(default)]
    is_admin: bool,
}

async fn create_user(
    State(state): State<AppState>,
    _admin: Admin,
    Json(body): Json<CreateUser>,
) -> Result<Json<Value>, AppError> {
    let username = normalize_username(&body.username)?;
    if body.password.chars().count() < MIN_PASSWORD_CHARS {
        return Err(AppError::BadRequest(format!(
            "'password' must be at least {MIN_PASSWORD_CHARS} characters"
        )));
    }
    let password = body.password;
    let password_hash = tokio::task::spawn_blocking(move || hash_password(&password))
        .await
        .map_err(|e| anyhow!("hash task: {e}"))??;

    let mut tx = state.db.begin().await?;
    let tenant_id = match (body.tenant_id, body.shop.as_deref().map(str::trim)) {
        (Some(id), _) => {
            let found: Option<(Uuid,)> = sqlx::query_as("SELECT id FROM tenants WHERE id = $1")
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?;
            found.ok_or(AppError::NotFound)?.0
        }
        (None, Some(shop)) if !shop.is_empty() => {
            let id = Uuid::new_v4();
            sqlx::query("INSERT INTO tenants (id, name) VALUES ($1, $2)")
                .bind(id)
                .bind(shop)
                .execute(&mut *tx)
                .await?;
            id
        }
        _ => return Err(AppError::BadRequest("'shop' or 'tenant_id' is required".into())),
    };
    let inserted = sqlx::query(
        "INSERT INTO users (id, tenant_id, username, password_hash, is_admin) VALUES ($1, $2, $3, $4, $5) \
         ON CONFLICT (username) DO NOTHING",
    )
    .bind(Uuid::new_v4())
    .bind(tenant_id)
    .bind(&username)
    .bind(password_hash)
    .bind(body.is_admin)
    .execute(&mut *tx)
    .await?;
    if inserted.rows_affected() == 0 {
        return Err(AppError::BadRequest(format!("Tên đăng nhập '{username}' đã có người dùng.")));
    }
    tx.commit().await?;

    Ok(Json(json!({ "tenant_id": tenant_id, "username": username })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_round_trip() {
        let hash = hash_password("mat-khau-dai").unwrap();
        assert!(verify_password("mat-khau-dai", &hash));
        assert!(!verify_password("mat-khau-sai", &hash));
        assert!(!verify_password("x", "not a hash"));
    }

    #[test]
    fn usernames() {
        assert_eq!(normalize_username("  Demo.Shop ").unwrap(), "demo.shop");
        assert!(normalize_username("ab").is_err());
        assert!(normalize_username("có dấu").is_err());
    }
}
