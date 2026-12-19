use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use russh::ChannelMsg;
use russh::client::{self, Handle};
use russh::keys::{
    PrivateKeyWithHashAlg, PublicKey, check_known_hosts, check_known_hosts_path, load_secret_key,
};
use tokio::sync::{Mutex, OnceCell, OwnedSemaphorePermit, Semaphore};
use tracing::{debug, warn};

use interseed_core::{HashAlgorithm, TransferError, TransferResult};

/// OpenSSH's default `MaxStartups` starts dropping unauthenticated connections at 10.
/// We hard-cap the persistent session pool at 8 to stay safely below that threshold.
pub const HARD_MAX_SSH_SESSIONS: usize = 8;

/// Host-key verification policy for SSH/SFTP connections.
#[derive(Debug, Clone)]
pub enum HostKeyPolicy {
    /// Verify against `~/.ssh/known_hosts` (or a custom `known_hosts` file path).
    KnownHosts { path: Option<PathBuf> },
    /// Explicitly opt-in to accept any server host key (useful for quick benchmarks).
    InsecureAcceptAny,
}

impl Default for HostKeyPolicy {
    fn default() -> Self {
        Self::KnownHosts { path: None }
    }
}

/// Authentication method for SSH/SFTP sessions.
#[derive(Debug, Clone)]
pub enum SshAuth {
    Password(String),
    PrivateKeyFile {
        path: PathBuf,
        passphrase: Option<String>,
    },
}

/// Shared SSH connection & pool configuration used by [`crate::SftpTransport`] and [`RemoteSshHasher`].
#[derive(Debug, Clone)]
pub struct SshConfig {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub auth: SshAuth,
    pub host_key_policy: HostKeyPolicy,
    /// Maximum concurrent persistent SSH sessions in the pool (clamped to `1..=8`).
    pub max_sessions: usize,
    pub connect_timeout: Duration,
    pub keepalive_interval: Option<Duration>,
    pub window_size: u32,
}

impl SshConfig {
    pub fn new(host: impl Into<String>, username: impl Into<String>, auth: SshAuth) -> Self {
        Self {
            host: host.into(),
            port: 22,
            username: username.into(),
            auth,
            host_key_policy: HostKeyPolicy::default(),
            max_sessions: 4,
            connect_timeout: Duration::from_secs(15),
            keepalive_interval: Some(Duration::from_secs(30)),
            window_size: 2 * 1024 * 1024,
        }
    }

    pub fn effective_max_sessions(&self) -> usize {
        self.max_sessions.clamp(1, HARD_MAX_SSH_SESSIONS)
    }
}

pub(crate) struct SshClientHandler {
    host: String,
    port: u16,
    host_key_policy: HostKeyPolicy,
}

impl client::Handler for SshClientHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKey,
    ) -> Result<bool, Self::Error> {
        match &self.host_key_policy {
            HostKeyPolicy::InsecureAcceptAny => Ok(true),
            HostKeyPolicy::KnownHosts { path } => {
                let check = match path {
                    Some(p) => check_known_hosts_path(&self.host, self.port, server_public_key, p),
                    None => check_known_hosts(&self.host, self.port, server_public_key),
                };
                match check {
                    Ok(true) => Ok(true),
                    Ok(false) => {
                        warn!(
                            host = %self.host,
                            port = self.port,
                            "SSH server host key not found in known_hosts; rejecting connection"
                        );
                        Ok(false)
                    }
                    Err(err) => {
                        warn!(
                            host = %self.host,
                            port = self.port,
                            error = %err,
                            "SSH known_hosts verification error; rejecting connection"
                        );
                        Ok(false)
                    }
                }
            }
        }
    }
}

/// Bounded pool of persistent authenticated `russh` sessions.
///
/// Reuses live SSH sessions across chunks, directory listings, and remote hash
/// executions while enforcing a hard ceiling below OpenSSH's `MaxStartups`.
pub struct SshSessionPool {
    config: SshConfig,
    semaphore: Arc<Semaphore>,
    idle: Arc<Mutex<Vec<Arc<Handle<SshClientHandler>>>>>,
}

/// Checked-out SSH session handle that automatically returns to the pool when dropped
/// (unless explicitly marked unhealthy via [`PooledSshSession::discard`]).
pub struct PooledSshSession {
    handle: Option<Arc<Handle<SshClientHandler>>>,
    idle: Arc<Mutex<Vec<Arc<Handle<SshClientHandler>>>>>,
    _permit: OwnedSemaphorePermit,
}

impl PooledSshSession {
    pub(crate) fn handle(&self) -> &Handle<SshClientHandler> {
        self.handle
            .as_ref()
            .expect("pooled SSH session handle is present until drop")
    }

    /// Drop this session without returning it to the idle pool (e.g. after a transport error).
    pub fn discard(&mut self) {
        self.handle = None;
    }
}

impl Drop for PooledSshSession {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take()
            && !handle.is_closed()
            && let Ok(mut guard) = self.idle.try_lock()
        {
            guard.push(handle);
        }
    }
}

impl SshSessionPool {
    pub fn new(config: SshConfig) -> Self {
        let max_sessions = config.effective_max_sessions();
        Self {
            config,
            semaphore: Arc::new(Semaphore::new(max_sessions)),
            idle: Arc::new(Mutex::new(Vec::with_capacity(max_sessions))),
        }
    }

    pub fn config(&self) -> &SshConfig {
        &self.config
    }

    pub fn max_sessions(&self) -> usize {
        self.config.effective_max_sessions()
    }

    /// Check out a live SSH session from the pool, connecting a new one if none are idle.
    pub async fn checkout(&self) -> TransferResult<PooledSshSession> {
        let permit = Arc::clone(&self.semaphore)
            .acquire_owned()
            .await
            .map_err(|_| TransferError::LocalIo("SSH session pool semaphore closed".into()))?;

        // Pop the most-recently-used healthy idle session if available.
        {
            let mut guard = self.idle.lock().await;
            while let Some(candidate) = guard.pop() {
                if !candidate.is_closed() {
                    return Ok(PooledSshSession {
                        handle: Some(candidate),
                        idle: Arc::clone(&self.idle),
                        _permit: permit,
                    });
                }
            }
        }

        let handle = self.connect_and_authenticate().await?;
        Ok(PooledSshSession {
            handle: Some(Arc::new(handle)),
            idle: Arc::clone(&self.idle),
            _permit: permit,
        })
    }

    async fn connect_and_authenticate(&self) -> TransferResult<Handle<SshClientHandler>> {
        let russh_cfg = client::Config {
            window_size: self.config.window_size,
            keepalive_interval: self.config.keepalive_interval,
            ..client::Config::default()
        };

        let handler = SshClientHandler {
            host: self.config.host.clone(),
            port: self.config.port,
            host_key_policy: self.config.host_key_policy.clone(),
        };

        let addr = (self.config.host.as_str(), self.config.port);
        let connect_fut = client::connect(Arc::new(russh_cfg), addr, handler);

        let mut handle = tokio::time::timeout(self.config.connect_timeout, connect_fut)
            .await
            .map_err(|_| {
                TransferError::Timeout(format!(
                    "SSH connect to {}:{} timed out after {:?}",
                    self.config.host, self.config.port, self.config.connect_timeout
                ))
            })?
            .map_err(map_russh_connect_error)?;

        let auth_ok = match &self.config.auth {
            SshAuth::Password(password) => handle
                .authenticate_password(&self.config.username, password)
                .await
                .map_err(map_russh_auth_error)?
                .success(),
            SshAuth::PrivateKeyFile { path, passphrase } => {
                let key = load_secret_key(path, passphrase.as_deref()).map_err(|e| {
                    TransferError::AuthFailed(format!(
                        "failed to load SSH private key {}: {e}",
                        path.display()
                    ))
                })?;
                let rsa_hash = handle
                    .best_supported_rsa_hash()
                    .await
                    .map_err(map_russh_auth_error)?
                    .flatten();
                let key_with_alg = PrivateKeyWithHashAlg::new(Arc::new(key), rsa_hash);
                handle
                    .authenticate_publickey(&self.config.username, key_with_alg)
                    .await
                    .map_err(map_russh_auth_error)?
                    .success()
            }
        };

        if !auth_ok {
            return Err(TransferError::AuthFailed(format!(
                "SSH authentication failed for {}@{}:{}",
                self.config.username, self.config.host, self.config.port
            )));
        }

        debug!(
            host = %self.config.host,
            port = self.config.port,
            user = %self.config.username,
            "established pooled SSH session"
        );
        Ok(handle)
    }

    /// Execute a command on a pooled SSH exec channel and return `(exit_code, stdout, stderr)`.
    pub async fn exec_command(&self, command: &str) -> TransferResult<(u32, String, String)> {
        let mut session = self.checkout().await?;
        let mut channel = match session.handle().channel_open_session().await {
            Ok(ch) => ch,
            Err(e) => {
                session.discard();
                return Err(TransferError::ConnectionReset(format!(
                    "failed to open SSH exec channel: {e}"
                )));
            }
        };

        if let Err(e) = channel.exec(true, command).await {
            session.discard();
            return Err(TransferError::ConnectionReset(format!(
                "failed to exec remote command: {e}"
            )));
        }

        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let mut exit_code: Option<u32> = None;

        while let Some(msg) = channel.wait().await {
            match msg {
                ChannelMsg::Data { data } => stdout.extend_from_slice(&data),
                ChannelMsg::ExtendedData { data, ext: 1 } => {
                    stderr.extend_from_slice(&data);
                }
                ChannelMsg::ExitStatus { exit_status } => {
                    exit_code = Some(exit_status);
                }
                ChannelMsg::Eof | ChannelMsg::Close => {}
                _ => {}
            }
        }

        let stdout_str = String::from_utf8_lossy(&stdout).into_owned();
        let stderr_str = String::from_utf8_lossy(&stderr).into_owned();
        Ok((exit_code.unwrap_or(0), stdout_str, stderr_str))
    }
}

fn map_russh_connect_error(err: russh::Error) -> TransferError {
    let msg = err.to_string();
    if msg.contains("Unknown server key") || msg.contains("Host key") {
        TransferError::AuthFailed(format!(
            "SSH host key verification failed ({msg}); add host to known_hosts or pass --insecure-accept-host-key"
        ))
    } else {
        TransferError::ConnectionReset(format!("SSH connection error: {msg}"))
    }
}

fn map_russh_auth_error(err: russh::Error) -> TransferError {
    TransferError::AuthFailed(format!("SSH authentication error: {err}"))
}

/// POSIX single-quote shell escaping (`'` -> `'\''`).
pub fn shell_escape_posix(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 2);
    out.push('\'');
    for ch in input.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// Remote SSH file hasher that auto-detects `b3sum` -> `xxhsum` -> `sha256sum`
/// over a pooled SSH exec channel (ADR-0005).
pub struct RemoteSshHasher {
    pool: Arc<SshSessionPool>,
    detected: OnceCell<HashAlgorithm>,
}

impl RemoteSshHasher {
    pub fn new(pool: Arc<SshSessionPool>) -> Self {
        Self {
            pool,
            detected: OnceCell::new(),
        }
    }

    /// Detect and cache the fastest available remote hasher (`b3sum` -> `xxhsum` -> `sha256sum`).
    pub async fn detect_algorithm(&self) -> TransferResult<HashAlgorithm> {
        let algo = self
            .detected
            .get_or_try_init(|| async {
                const PROBE_CMD: &str = "if command -v b3sum >/dev/null 2>&1; then echo b3sum; \
                     elif command -v xxhsum >/dev/null 2>&1; then echo xxhsum; \
                     elif command -v sha256sum >/dev/null 2>&1; then echo sha256sum; \
                     else echo none; fi";
                let (code, stdout, stderr) = self.pool.exec_command(PROBE_CMD).await?;
                if code != 0 {
                    return Err(TransferError::Protocol(format!(
                        "remote hasher probe failed (exit {code}): {}",
                        stderr.trim()
                    )));
                }
                match stdout.trim() {
                    "b3sum" => Ok(HashAlgorithm::Blake3),
                    "xxhsum" => Ok(HashAlgorithm::XxHash64),
                    "sha256sum" => Ok(HashAlgorithm::Sha256),
                    other => Err(TransferError::Protocol(format!(
                        "no supported remote hasher (b3sum/xxhsum/sha256sum) found on host (got '{other}')"
                    ))),
                }
            })
            .await?;
        Ok(*algo)
    }

    /// Compute the remote digest of `remote_path` using `preferred` (or auto-detected) algorithm.
    pub async fn hash_remote_file(
        &self,
        remote_path: &str,
        preferred: Option<HashAlgorithm>,
    ) -> TransferResult<(HashAlgorithm, String)> {
        let algo = match preferred {
            Some(a) => a,
            None => self.detect_algorithm().await?,
        };

        let escaped = shell_escape_posix(remote_path);
        let cmd = match algo {
            HashAlgorithm::Blake3 => format!("b3sum -- {escaped}"),
            HashAlgorithm::XxHash64 => format!("xxhsum -H1 -- {escaped}"),
            HashAlgorithm::Sha256 => format!("sha256sum -- {escaped}"),
        };

        let (code, stdout, stderr) = self.pool.exec_command(&cmd).await?;
        if code != 0 {
            let err_msg = stderr.trim();
            if err_msg.contains("No such file") {
                return Err(TransferError::NotFound(remote_path.to_string()));
            }
            return Err(TransferError::Protocol(format!(
                "remote {} failed (exit {code}): {err_msg}",
                algo.remote_binary()
            )));
        }

        let digest = parse_hash_output(&stdout, algo)?;
        Ok((algo, digest))
    }
}

fn parse_hash_output(stdout: &str, algo: HashAlgorithm) -> TransferResult<String> {
    let token = stdout
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim_start_matches('\\')
        .to_ascii_lowercase();

    let expected_len = match algo {
        HashAlgorithm::Blake3 | HashAlgorithm::Sha256 => 64,
        HashAlgorithm::XxHash64 => 16,
    };

    if token.len() != expected_len || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(TransferError::Protocol(format!(
            "unexpected {} output: '{}'",
            algo.remote_binary(),
            stdout.trim()
        )));
    }
    Ok(token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_escape_handles_spaces_quotes_and_metacharacters() {
        assert_eq!(shell_escape_posix("/data/simple.mkv"), "'/data/simple.mkv'");
        assert_eq!(
            shell_escape_posix("/data/It's a $(test) `file` [1080p].mkv"),
            "'/data/It'\\''s a $(test) `file` [1080p].mkv'"
        );
    }

    #[test]
    fn parses_standard_hash_outputs() {
        let sha =
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855  /tmp/test.mkv\n";
        assert_eq!(
            parse_hash_output(sha, HashAlgorithm::Sha256).unwrap(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );

        let xxh = "ef46db3751d8e999  /tmp/test.mkv\n";
        assert_eq!(
            parse_hash_output(xxh, HashAlgorithm::XxHash64).unwrap(),
            "ef46db3751d8e999"
        );
    }

    #[test]
    fn ssh_pool_caps_sessions_below_max_startups() {
        let mut cfg = SshConfig::new("example.com", "user", SshAuth::Password("pw".into()));
        cfg.max_sessions = 32;
        assert_eq!(cfg.effective_max_sessions(), HARD_MAX_SSH_SESSIONS);
        cfg.max_sessions = 0;
        assert_eq!(cfg.effective_max_sessions(), 1);
    }
}
