use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use clap::Parser;
use interseed_core::{
    DEFAULT_MAX_GLOBAL_STREAMS, Profile, TransferError, TransferResult, Transport,
};
use interseed_postproc::{SizeOnlyVerifier, SshHashVerifier, Verifier};
use interseed_source::{
    DirectorySource, DirectorySourceConfig, QBittorrentConfig, QBittorrentSource, RuleAction,
    Source,
};
use interseed_transport::{
    HostKeyPolicy, HttpVersionMode, RemoteSshHasher, SftpConfig, SftpTransport, SshAuth, SshConfig,
    SshSessionPool, WebDavAuth, WebDavConfig, WebDavTransport,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Placeholder returned in API responses for any secret credential field.
pub const REDACTED_SECRET: &str = "••••••••";

/// CLI / environment bootstrap configuration for `interseed-server`.
#[derive(Debug, Clone, Parser)]
#[command(
    name = "interseed-server",
    version,
    about = "interseed seedbox synchronizer daemon"
)]
pub struct ServerCli {
    /// Directory for SQLite database (`interseed.db`) and local encryption keyfile (`secret.key`).
    #[arg(long, env = "INTERSEED_DATA_DIR", default_value = "./data")]
    pub data_dir: PathBuf,

    /// Bind host address.
    #[arg(long, env = "INTERSEED_HOST", default_value = "0.0.0.0")]
    pub host: String,

    /// HTTP listen port.
    #[arg(long, env = "INTERSEED_PORT", default_value_t = 8080)]
    pub port: u16,

    /// Enable permissive CORS headers for local Vite development.
    #[arg(long, env = "INTERSEED_DEV_CORS", default_value_t = false)]
    pub dev_cors: bool,
}

/// Global daemon settings persisted in SQLite `app_settings`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlobalSettings {
    #[serde(default = "default_max_global_streams")]
    pub max_global_streams: usize,
    #[serde(default)]
    pub default_bandwidth_limit_bytes_per_sec: u64,
    #[serde(default = "default_poll_interval_secs")]
    pub poll_interval_secs: u64,
    #[serde(default = "default_rule_action")]
    pub default_rule_action: RuleAction,
}

fn default_max_global_streams() -> usize {
    DEFAULT_MAX_GLOBAL_STREAMS
}

fn default_poll_interval_secs() -> u64 {
    30
}

fn default_rule_action() -> RuleAction {
    RuleAction::Manual
}

impl Default for GlobalSettings {
    fn default() -> Self {
        Self {
            max_global_streams: DEFAULT_MAX_GLOBAL_STREAMS,
            default_bandwidth_limit_bytes_per_sec: 0,
            poll_interval_secs: 30,
            default_rule_action: RuleAction::Manual,
        }
    }
}

/// Returns `true` if a JSON object key name holds sensitive credential material.
pub fn is_secret_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower.contains("password")
        || lower.contains("token")
        || lower.contains("secret")
        || lower.contains("passphrase")
        || lower.contains("private_key")
        || lower.contains("ssh_key")
        || lower.contains("api_key")
}

/// Recursively redact all secret fields in a JSON value in-place.
pub fn redact_json_value(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (k, v) in map.iter_mut() {
                if is_secret_key(k) {
                    match v {
                        Value::String(s) if !s.is_empty() => {
                            *v = Value::String(REDACTED_SECRET.to_string());
                        }
                        Value::Null | Value::String(_) => {}
                        _ => {
                            *v = Value::String(REDACTED_SECRET.to_string());
                        }
                    }
                } else {
                    redact_json_value(v);
                }
            }
        }
        Value::Array(items) => {
            for item in items.iter_mut() {
                redact_json_value(item);
            }
        }
        _ => {}
    }
}

/// Parse a raw JSON string and return a redacted `serde_json::Value`.
pub fn redact_json_str(raw: &str) -> Value {
    match serde_json::from_str::<Value>(raw) {
        Ok(mut v) => {
            redact_json_value(&mut v);
            v
        }
        Err(_) => Value::Object(serde_json::Map::new()),
    }
}

/// Merge incoming JSON over an existing stored JSON object, preserving any secret
/// field when the incoming payload carries `REDACTED_SECRET` or an empty string.
pub fn merge_redacted_secrets(existing: &Value, incoming: &Value) -> Value {
    match (existing, incoming) {
        (Value::Object(ex_map), Value::Object(in_map)) => {
            let mut out = serde_json::Map::with_capacity(in_map.len());
            for (k, in_val) in in_map {
                if is_secret_key(k) {
                    let keep_existing = match in_val {
                        Value::String(s) => s.is_empty() || s == REDACTED_SECRET,
                        Value::Null => true,
                        _ => false,
                    };
                    if keep_existing && let Some(ex_val) = ex_map.get(k) {
                        out.insert(k.clone(), ex_val.clone());
                        continue;
                    }
                }
                if let Some(ex_val) = ex_map.get(k) {
                    out.insert(k.clone(), merge_redacted_secrets(ex_val, in_val));
                } else {
                    out.insert(k.clone(), in_val.clone());
                }
            }
            Value::Object(out)
        }
        (_, in_val) => in_val.clone(),
    }
}

// -----------------------------------------------------------------------------
// Typed Profile Config DTOs (parsed from Profile.*_config_json)
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TransportConfigDto {
    Webdav {
        base_url: String,
        #[serde(default)]
        username: Option<String>,
        #[serde(default)]
        password: Option<String>,
        #[serde(default)]
        bearer_token: Option<String>,
        #[serde(default)]
        http_version: Option<String>,
        #[serde(default)]
        accept_invalid_certs: bool,
    },
    Sftp {
        host: String,
        #[serde(default = "default_ssh_port")]
        port: u16,
        username: String,
        #[serde(default)]
        password: Option<String>,
        #[serde(default)]
        private_key_path: Option<PathBuf>,
        #[serde(default)]
        passphrase: Option<String>,
        #[serde(default)]
        root_dir: String,
        #[serde(default = "default_sftp_max_sessions")]
        max_sessions: usize,
        #[serde(default = "default_sftp_max_in_flight")]
        max_in_flight: usize,
        #[serde(default = "default_sftp_read_size_kib")]
        read_size_kib: u32,
        #[serde(default)]
        insecure_accept_any_host_key: bool,
    },
}

fn default_ssh_port() -> u16 {
    22
}
fn default_sftp_max_sessions() -> usize {
    4
}
fn default_sftp_max_in_flight() -> usize {
    64
}
fn default_sftp_read_size_kib() -> u32 {
    128
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SourceConfigDto {
    Directory {
        #[serde(default)]
        remote_root: String,
        #[serde(default)]
        settle_window_secs: Option<u64>,
    },
    Qbittorrent {
        base_url: String,
        username: String,
        password: String,
        #[serde(default)]
        allowed_states: Option<Vec<String>>,
        #[serde(default)]
        category_filter: Option<String>,
        #[serde(default)]
        tag_filter: Option<String>,
        remote_path_from: String,
        remote_path_to: String,
        #[serde(default)]
        post_commit_tag: Option<String>,
    },
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum VerifierConfigDto {
    SizeOnly {},
    SshHash {
        host: String,
        #[serde(default = "default_ssh_port")]
        port: u16,
        username: String,
        #[serde(default)]
        password: Option<String>,
        #[serde(default)]
        private_key_path: Option<PathBuf>,
        #[serde(default)]
        passphrase: Option<String>,
        #[serde(default)]
        min_file_size: Option<u64>,
        #[serde(default)]
        insecure_accept_any_host_key: bool,
    },
}

#[allow(clippy::too_many_arguments)]
fn build_ssh_config(
    host: String,
    port: u16,
    username: String,
    password: Option<String>,
    private_key_path: Option<PathBuf>,
    passphrase: Option<String>,
    max_sessions: usize,
    insecure_accept_any_host_key: bool,
) -> TransferResult<SshConfig> {
    let auth = if let Some(path) = private_key_path.filter(|p| !p.as_os_str().is_empty()) {
        SshAuth::PrivateKeyFile { path, passphrase }
    } else if let Some(pw) = password.filter(|p| !p.is_empty()) {
        SshAuth::Password(pw)
    } else {
        return Err(TransferError::AuthFailed(
            "SSH config requires either password or private_key_path".into(),
        ));
    };

    let mut cfg = SshConfig::new(host, username, auth);
    cfg.port = port;
    cfg.max_sessions = max_sessions;
    cfg.host_key_policy = if insecure_accept_any_host_key {
        HostKeyPolicy::InsecureAcceptAny
    } else {
        HostKeyPolicy::KnownHosts { path: None }
    };
    Ok(cfg)
}

/// Construct a live [`Transport`] from a persisted [`Profile`].
pub fn build_transport(profile: &Profile) -> TransferResult<Arc<dyn Transport>> {
    let dto: TransportConfigDto =
        serde_json::from_str(&profile.transport_config_json).map_err(|e| {
            TransferError::Protocol(format!(
                "invalid transport_config_json for profile '{}': {e}",
                profile.name
            ))
        })?;

    match dto {
        TransportConfigDto::Webdav {
            base_url,
            username,
            password,
            bearer_token,
            http_version,
            accept_invalid_certs,
        } => {
            let mut cfg = WebDavConfig::new(base_url);
            cfg.accept_invalid_certs = accept_invalid_certs;
            cfg.http_version = match http_version.as_deref() {
                Some("http1_only") => HttpVersionMode::Http1Only,
                Some("http2_adaptive") => HttpVersionMode::Http2Adaptive,
                _ => HttpVersionMode::Auto,
            };
            cfg.auth = if let Some(token) = bearer_token.filter(|t| !t.is_empty()) {
                WebDavAuth::Bearer { token }
            } else if let Some(user) = username.filter(|u| !u.is_empty()) {
                WebDavAuth::Basic {
                    username: user,
                    password: password.unwrap_or_default(),
                }
            } else {
                WebDavAuth::None
            };
            Ok(Arc::new(WebDavTransport::new(cfg)?))
        }
        TransportConfigDto::Sftp {
            host,
            port,
            username,
            password,
            private_key_path,
            passphrase,
            root_dir,
            max_sessions,
            max_in_flight,
            read_size_kib,
            insecure_accept_any_host_key,
        } => {
            let ssh = build_ssh_config(
                host,
                port,
                username,
                password,
                private_key_path,
                passphrase,
                max_sessions,
                insecure_accept_any_host_key,
            )?;
            let mut cfg = SftpConfig::new(ssh);
            cfg.root_dir = root_dir;
            cfg.max_in_flight = max_in_flight;
            cfg.read_size_kib = read_size_kib;
            Ok(Arc::new(SftpTransport::new(cfg)))
        }
    }
}

/// Construct a live [`Source`] from a persisted [`Profile`].
pub fn build_source(
    profile: &Profile,
    transport: Arc<dyn Transport>,
) -> TransferResult<Arc<dyn Source>> {
    let dto: SourceConfigDto = serde_json::from_str(&profile.source_config_json).map_err(|e| {
        TransferError::Protocol(format!(
            "invalid source_config_json for profile '{}': {e}",
            profile.name
        ))
    })?;

    match dto {
        SourceConfigDto::Directory {
            remote_root,
            settle_window_secs,
        } => {
            let cfg = DirectorySourceConfig {
                remote_root,
                settle_window: settle_window_secs
                    .filter(|&s| s > 0)
                    .map(Duration::from_secs),
            };
            Ok(Arc::new(DirectorySource::from_config(transport, cfg)?))
        }
        SourceConfigDto::Qbittorrent {
            base_url,
            username,
            password,
            allowed_states,
            category_filter,
            tag_filter,
            remote_path_from,
            remote_path_to,
            post_commit_tag,
        } => {
            let cfg = QBittorrentConfig {
                base_url,
                username,
                password,
                allowed_states: allowed_states
                    .unwrap_or_else(interseed_source::qbittorrent::default_allowed_states),
                category_filter,
                tag_filter,
                remote_path_from,
                remote_path_to,
                post_commit_tag,
            };
            Ok(Arc::new(QBittorrentSource::new(cfg)?))
        }
    }
}

/// Construct an optional [`RemoteSshHasher`] if the profile uses `ssh_hash` verification.
pub fn build_ssh_hasher(profile: &Profile) -> TransferResult<Option<Arc<RemoteSshHasher>>> {
    let dto: VerifierConfigDto =
        serde_json::from_str(&profile.verifier_config_json).map_err(|e| {
            TransferError::Protocol(format!(
                "invalid verifier_config_json for profile '{}': {e}",
                profile.name
            ))
        })?;

    match dto {
        VerifierConfigDto::SizeOnly {} => Ok(None),
        VerifierConfigDto::SshHash {
            host,
            port,
            username,
            password,
            private_key_path,
            passphrase,
            insecure_accept_any_host_key,
            ..
        } => {
            let ssh = build_ssh_config(
                host,
                port,
                username,
                password,
                private_key_path,
                passphrase,
                2,
                insecure_accept_any_host_key,
            )?;
            let pool = Arc::new(SshSessionPool::new(ssh));
            Ok(Some(Arc::new(RemoteSshHasher::new(pool))))
        }
    }
}

/// Construct a live [`Verifier`] from a persisted [`Profile`].
pub fn build_verifier(profile: &Profile) -> TransferResult<Arc<dyn Verifier>> {
    let dto: VerifierConfigDto =
        serde_json::from_str(&profile.verifier_config_json).map_err(|e| {
            TransferError::Protocol(format!(
                "invalid verifier_config_json for profile '{}': {e}",
                profile.name
            ))
        })?;

    match dto {
        VerifierConfigDto::SizeOnly {} => Ok(Arc::new(SizeOnlyVerifier::new())),
        VerifierConfigDto::SshHash {
            host,
            port,
            username,
            password,
            private_key_path,
            passphrase,
            min_file_size,
            insecure_accept_any_host_key,
        } => {
            let ssh = build_ssh_config(
                host,
                port,
                username,
                password,
                private_key_path,
                passphrase,
                2,
                insecure_accept_any_host_key,
            )?;
            let pool = Arc::new(SshSessionPool::new(ssh));
            let hasher = Arc::new(RemoteSshHasher::new(pool));
            let mut verifier = SshHashVerifier::new(hasher);
            if let Some(min_sz) = min_file_size {
                verifier = verifier.with_min_file_size(min_sz);
            }
            Ok(Arc::new(verifier))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn redacts_secrets_and_preserves_on_merge() {
        let existing = json!({
            "kind": "webdav",
            "base_url": "https://box.example.com/webdav",
            "username": "alice",
            "password": "super-secret-password",
            "nested": { "api_key": "tok-123" }
        });

        let mut redacted = existing.clone();
        redact_json_value(&mut redacted);
        assert_eq!(redacted["password"], REDACTED_SECRET);
        assert_eq!(redacted["nested"]["api_key"], REDACTED_SECRET);
        assert_eq!(redacted["username"], "alice");

        // Merging redacted response back preserves original secret values
        let mut incoming = redacted;
        incoming["base_url"] = json!("https://new.example.com/webdav");
        let merged = merge_redacted_secrets(&existing, &incoming);
        assert_eq!(merged["base_url"], "https://new.example.com/webdav");
        assert_eq!(merged["password"], "super-secret-password");
        assert_eq!(merged["nested"]["api_key"], "tok-123");

        // Providing a new password overwrites it
        let mut updated = incoming;
        updated["password"] = json!("brand-new-pass");
        let merged2 = merge_redacted_secrets(&existing, &updated);
        assert_eq!(merged2["password"], "brand-new-pass");
    }
}
