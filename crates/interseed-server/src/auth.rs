use std::collections::HashMap;
use std::sync::RwLock;

use argon2::password_hash::rand_core::{OsRng, RngCore};
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Duration, Utc};
use interseed_core::{Store, TransferError, TransferResult};
use serde::{Deserialize, Serialize};

use crate::state::AppState;

pub const AUTH_SETTINGS_KEY: &str = "auth_config";
pub const SESSION_COOKIE_NAME: &str = "interseed_session";

/// `*arr`-style UI authentication mode (design.md Section 9).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMode {
    /// No login required (trusted LAN or external reverse-proxy auth).
    #[default]
    None,
    /// Local Forms login (Argon2id password hash + session cookie) + `X-Api-Key`.
    Forms,
}

/// Persisted authentication configuration (encrypted at rest in `app_settings`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthConfig {
    pub mode: AuthMode,
    pub username: String,
    pub password_hash: Option<String>,
    pub api_key: String,
}

/// Publicly safe view of auth configuration returned by `GET /api/v1/settings`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublicAuthSettings {
    pub mode: AuthMode,
    pub username: String,
    pub has_password: bool,
    pub api_key: String,
}

#[derive(Debug, Clone)]
struct SessionEntry {
    username: String,
    expires_at: DateTime<Utc>,
}

/// Manages UI authentication, Argon2id password verification, API keys, and sessions.
pub struct AuthManager {
    config: RwLock<AuthConfig>,
    sessions: RwLock<HashMap<String, SessionEntry>>,
}

impl AuthManager {
    /// Load persisted auth config from SQLite or initialize defaults with a fresh API key.
    pub async fn load_or_init(store: &Store) -> TransferResult<Self> {
        let config = if let Some(raw) = store.get_setting(AUTH_SETTINGS_KEY).await? {
            serde_json::from_str::<AuthConfig>(&raw).map_err(|e| {
                TransferError::Protocol(format!("invalid persisted auth_config: {e}"))
            })?
        } else {
            let cfg = AuthConfig {
                mode: AuthMode::None,
                username: "admin".to_string(),
                password_hash: None,
                api_key: generate_random_hex(32),
            };
            let json = serde_json::to_string(&cfg)
                .map_err(|e| TransferError::Protocol(format!("serialize auth_config: {e}")))?;
            store.set_setting(AUTH_SETTINGS_KEY, &json).await?;
            cfg
        };

        Ok(Self {
            config: RwLock::new(config),
            sessions: RwLock::new(HashMap::new()),
        })
    }

    pub fn config_snapshot(&self) -> AuthConfig {
        self.config
            .read()
            .expect("auth config lock poisoned")
            .clone()
    }

    pub fn public_settings(&self) -> PublicAuthSettings {
        let cfg = self.config_snapshot();
        PublicAuthSettings {
            mode: cfg.mode,
            username: cfg.username,
            has_password: cfg.password_hash.is_some(),
            api_key: cfg.api_key,
        }
    }

    /// Update auth mode, username, optional new plaintext password, and optional API key rotation.
    pub async fn update_config(
        &self,
        store: &Store,
        mode: AuthMode,
        username: Option<String>,
        new_password: Option<String>,
        rotate_api_key: bool,
    ) -> TransferResult<PublicAuthSettings> {
        let mut updated = self.config_snapshot();
        updated.mode = mode;
        if let Some(u) = username.filter(|u| !u.trim().is_empty()) {
            updated.username = u.trim().to_string();
        }
        if let Some(pw) = new_password.filter(|p| !p.is_empty()) {
            updated.password_hash = Some(hash_password(&pw)?);
        }
        if updated.mode == AuthMode::Forms && updated.password_hash.is_none() {
            return Err(TransferError::Protocol(
                "enabling forms authentication requires setting a password".into(),
            ));
        }
        if rotate_api_key {
            updated.api_key = generate_random_hex(32);
        }

        let json = serde_json::to_string(&updated)
            .map_err(|e| TransferError::Protocol(format!("serialize auth_config: {e}")))?;
        store.set_setting(AUTH_SETTINGS_KEY, &json).await?;

        {
            let mut guard = self.config.write().expect("auth config lock poisoned");
            *guard = updated;
        }
        Ok(self.public_settings())
    }

    /// Verify username + password and issue a new session token on success.
    pub fn login(&self, username: &str, password: &str) -> Option<String> {
        let cfg = self.config_snapshot();
        if cfg.mode == AuthMode::None {
            return Some(self.create_session(&cfg.username));
        }
        let hash = cfg.password_hash.as_deref()?;
        if username != cfg.username || !verify_password(password, hash) {
            return None;
        }
        Some(self.create_session(username))
    }

    fn create_session(&self, username: &str) -> String {
        let token = generate_random_hex(32);
        let entry = SessionEntry {
            username: username.to_string(),
            expires_at: Utc::now() + Duration::days(7),
        };
        let mut guard = self.sessions.write().expect("sessions lock poisoned");
        guard.insert(token.clone(), entry);
        token
    }

    pub fn validate_session(&self, token: &str) -> Option<String> {
        let now = Utc::now();
        let guard = self.sessions.read().expect("sessions lock poisoned");
        guard.get(token).and_then(|entry| {
            if entry.expires_at > now {
                Some(entry.username.clone())
            } else {
                None
            }
        })
    }

    pub fn revoke_session(&self, token: &str) {
        let mut guard = self.sessions.write().expect("sessions lock poisoned");
        guard.remove(token);
    }

    /// Check whether an incoming HTTP request is authenticated.
    pub fn is_request_authenticated(&self, headers: &HeaderMap, query: Option<&str>) -> bool {
        let cfg = self.config_snapshot();
        if cfg.mode == AuthMode::None {
            return true;
        }

        // 1. Check X-Api-Key header
        if let Some(val) = headers.get("x-api-key").and_then(|v| v.to_str().ok())
            && constant_time_eq(val.trim().as_bytes(), cfg.api_key.as_bytes())
        {
            return true;
        }

        // 2. Check `?api_key=` query parameter (needed for browser EventSource SSE)
        if let Some(q) = query {
            for pair in q.split('&') {
                if let Some((k, v)) = pair.split_once('=')
                    && k == "api_key"
                    && constant_time_eq(v.as_bytes(), cfg.api_key.as_bytes())
                {
                    return true;
                }
            }
        }

        // 3. Check session cookie
        if let Some(token) = extract_session_cookie(headers)
            && self.validate_session(&token).is_some()
        {
            return true;
        }

        false
    }
}

pub fn extract_session_cookie(headers: &HeaderMap) -> Option<String> {
    let cookie_header = headers.get(header::COOKIE)?.to_str().ok()?;
    for part in cookie_header.split(';') {
        let trimmed = part.trim();
        if let Some((name, val)) = trimmed.split_once('=')
            && name == SESSION_COOKIE_NAME
        {
            return Some(val.to_string());
        }
    }
    None
}

pub fn hash_password(password: &str) -> TransferResult<String> {
    let salt = SaltString::generate(&mut OsRng);
    let argon2 = Argon2::default();
    argon2
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| TransferError::Protocol(format!("argon2 hash failed: {e}")))
}

pub fn verify_password(password: &str, hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

pub fn generate_random_hex(num_bytes: usize) -> String {
    let mut buf = vec![0u8; num_bytes];
    OsRng.fill_bytes(&mut buf);
    hex::encode(buf)
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Axum middleware enforcing `*arr`-style authentication on `/api/v1/*` routes.
pub async fn auth_middleware(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    let path = req.uri().path();
    if matches!(
        path,
        "/auth/status"
            | "/auth/login"
            | "/auth/logout"
            | "/api/v1/auth/status"
            | "/api/v1/auth/login"
            | "/api/v1/auth/logout"
    ) {
        return next.run(req).await;
    }

    if state
        .auth()
        .is_request_authenticated(req.headers(), req.uri().query())
    {
        next.run(req).await
    } else {
        (
            StatusCode::UNAUTHORIZED,
            axum::Json(serde_json::json!({
                "error": "authentication required"
            })),
        )
            .into_response()
    }
}
