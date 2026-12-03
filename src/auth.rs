use axum::extract::FromRequestParts;
use axum::http::header::AUTHORIZATION;
use axum::http::request::Parts;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::error::AppError;
use crate::AppState;

pub fn hash_key(key: &str) -> String {
    hex::encode(Sha256::digest(key.as_bytes()))
}

/// Returns (plaintext key, hash). Only the hash is stored.
pub fn new_api_key() -> (String, String) {
    let key = format!("pk_{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let hash = hash_key(&key);
    (key, hash)
}

/// The tenant behind the request's `Authorization: Bearer` token: an API key (`pk_...`)
/// or a web session (`st_...`).
pub struct Tenant {
    pub id: Uuid,
}

impl FromRequestParts<AppState> for Tenant {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, AppError> {
        let key = parts
            .headers
            .get(AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .ok_or(AppError::Unauthorized)?;
        let key = key.trim();
        // A suspended shop loses both its sessions and its API keys.
        let query = if key.starts_with("st_") {
            "SELECT u.tenant_id FROM sessions s JOIN users u ON u.id = s.user_id \
             JOIN tenants t ON t.id = u.tenant_id \
             WHERE s.token_hash = $1 AND s.expires_at > now() AND t.status = 'active'"
        } else {
            "SELECT k.tenant_id FROM api_keys k JOIN tenants t ON t.id = k.tenant_id \
             WHERE k.key_hash = $1 AND k.revoked_at IS NULL AND t.status = 'active'"
        };
        let row: Option<(Uuid,)> = sqlx::query_as(query)
        .bind(hash_key(key))
        .fetch_optional(&state.db)
        .await?;
        row.map(|(id,)| Tenant { id }).ok_or(AppError::Unauthorized)
    }
}

fn bearer(parts: &Parts) -> Option<&str> {
    parts
        .headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
}

/// The signed-in person behind a web session.
pub struct User {
    pub id: Uuid,
    pub tenant_id: Uuid,
    pub username: String,
    pub is_admin: bool,
}

impl FromRequestParts<AppState> for User {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, AppError> {
        let token = bearer(parts).ok_or(AppError::Unauthorized)?;
        let row: Option<(Uuid, Uuid, String, bool)> = sqlx::query_as(
            "SELECT u.id, u.tenant_id, u.username, u.is_admin FROM sessions s \
             JOIN users u ON u.id = s.user_id JOIN tenants t ON t.id = u.tenant_id \
             WHERE s.token_hash = $1 AND s.expires_at > now() AND t.status = 'active'",
        )
        .bind(hash_key(token))
        .fetch_optional(&state.db)
        .await?;
        row.map(|(id, tenant_id, username, is_admin)| User { id, tenant_id, username, is_admin })
            .ok_or(AppError::Unauthorized)
    }
}

/// Platform operator: a signed-in admin account, or the `x-admin-token` header (scripts).
pub struct Admin;

impl FromRequestParts<AppState> for Admin {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, AppError> {
        if let Some(token) = parts.headers.get("x-admin-token").and_then(|v| v.to_str().ok()) {
            // Compare digests so the comparison time does not depend on the token.
            return if hash_key(token) == hash_key(&state.cfg.admin_token) {
                Ok(Admin)
            } else {
                Err(AppError::Unauthorized)
            };
        }
        let user = User::from_request_parts(parts, state).await?;
        if user.is_admin {
            Ok(Admin)
        } else {
            Err(AppError::Forbidden("Chỉ quản trị viên mới dùng được chức năng này.".into()))
        }
    }
}
