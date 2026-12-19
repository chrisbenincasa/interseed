use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use futures_util::StreamExt;
use futures_util::stream::FuturesOrdered;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::client::rawsession::RawSftpSession;
use russh_sftp::protocol::{FileAttributes, OpenFlags, StatusCode};
use tokio::sync::mpsc;

use interseed_core::{
    BoxByteStream, ProbeReport, RemoteEntry, TransferError, TransferResult, Transport,
    TransportCapabilities,
};

use crate::ssh::{PooledSshSession, SshConfig, SshSessionPool};

/// Configuration for [`SftpTransport`].
#[derive(Debug, Clone)]
pub struct SftpConfig {
    pub ssh: SshConfig,
    /// Optional remote root directory prepended to relative paths.
    pub root_dir: String,
    /// Number of concurrent SFTP `SSH_FXP_READ` requests pipelined per stream.
    pub max_in_flight: usize,
    /// Size of each pipelined SFTP read request in KiB (e.g. 64, 128, 256).
    pub read_size_kib: u32,
}

impl SftpConfig {
    pub fn new(ssh: SshConfig) -> Self {
        Self {
            ssh,
            root_dir: String::new(),
            max_in_flight: 64,
            read_size_kib: 128,
        }
    }
}

/// Native pure-Rust SFTP transport built on `russh` + `russh-sftp` with a bounded
/// persistent SSH session pool and deep async read pipelining (ADR-0002).
pub struct SftpTransport {
    pool: Arc<SshSessionPool>,
    root_dir: String,
    max_in_flight: usize,
    read_size_bytes: u32,
}

impl SftpTransport {
    pub fn new(config: SftpConfig) -> Self {
        let pool = Arc::new(SshSessionPool::new(config.ssh));
        Self::with_pool(
            pool,
            config.root_dir,
            config.max_in_flight,
            config.read_size_kib,
        )
    }

    pub fn with_pool(
        pool: Arc<SshSessionPool>,
        root_dir: impl Into<String>,
        max_in_flight: usize,
        read_size_kib: u32,
    ) -> Self {
        let root_dir = root_dir.into().trim_end_matches('/').to_string();
        let max_in_flight = max_in_flight.clamp(1, 256);
        let read_size_bytes = read_size_kib.clamp(16, 512) * 1024;
        Self {
            pool,
            root_dir,
            max_in_flight,
            read_size_bytes,
        }
    }

    pub fn session_pool(&self) -> Arc<SshSessionPool> {
        Arc::clone(&self.pool)
    }

    fn resolve_remote_path(&self, remote_path: &str) -> String {
        let trimmed = remote_path.trim_start_matches('/');
        if self.root_dir.is_empty() {
            if remote_path.starts_with('/') {
                remote_path.to_string()
            } else {
                trimmed.to_string()
            }
        } else if trimmed.is_empty() {
            self.root_dir.clone()
        } else {
            format!("{}/{}", self.root_dir, trimmed)
        }
    }

    async fn open_raw_sftp(session: &mut PooledSshSession) -> TransferResult<Arc<RawSftpSession>> {
        let channel = match session.handle().channel_open_session().await {
            Ok(ch) => ch,
            Err(e) => {
                session.discard();
                return Err(TransferError::ConnectionReset(format!(
                    "failed to open SFTP channel: {e}"
                )));
            }
        };

        if let Err(e) = channel.request_subsystem(true, "sftp").await {
            session.discard();
            return Err(TransferError::ConnectionReset(format!(
                "failed to start SFTP subsystem: {e}"
            )));
        }

        let raw = RawSftpSession::new(channel.into_stream());
        raw.set_timeout(60);
        raw.init().await.map_err(|e| {
            session.discard();
            map_sftp_error(e, "SFTP init")
        })?;

        Ok(Arc::new(raw))
    }
}

#[async_trait]
impl Transport for SftpTransport {
    fn kind(&self) -> &'static str {
        "sftp"
    }

    fn capabilities(&self) -> TransportCapabilities {
        TransportCapabilities {
            supports_range: true,
            supports_listing: true,
            supports_resume: true,
            max_recommended_streams: self.pool.max_sessions(),
        }
    }

    async fn probe(&self, sample_path: Option<&str>) -> TransferResult<ProbeReport> {
        let started = Instant::now();
        let mut session = self.pool.checkout().await?;
        let raw = Self::open_raw_sftp(&mut session).await?;
        let latency_ms = started.elapsed().as_millis() as u64;

        let mut details = vec![format!(
            "SFTP subsystem initialized (pool_max_sessions={}, max_in_flight={}, read_size_kib={})",
            self.pool.max_sessions(),
            self.max_in_flight,
            self.read_size_bytes / 1024
        )];

        let mut range_supported = true;
        if let Some(path) = sample_path {
            let full = self.resolve_remote_path(path);
            let attrs = raw
                .stat(&full)
                .await
                .map_err(|e| map_sftp_error(e, &format!("SFTP stat {full}")))?;
            let size = attrs.attrs.size.unwrap_or(0);
            if size > 0 {
                let handle = raw
                    .open(&full, OpenFlags::READ, FileAttributes::empty())
                    .await
                    .map_err(|e| map_sftp_error(e, &format!("SFTP open {full}")))?;
                let data = raw
                    .read(&handle.handle, 0, 1)
                    .await
                    .map_err(|e| map_sftp_error(e, &format!("SFTP read {full}")))?;
                let _ = raw.close(&handle.handle).await;
                range_supported = data.data.len() == 1;
            }
            details.push(format!(
                "Verified stat + range read on '{full}' ({size} bytes)"
            ));
        }

        Ok(ProbeReport {
            transport_kind: self.kind().to_string(),
            reachable: true,
            auth_ok: true,
            range_supported,
            server_banner: Some(format!(
                "{}:{}",
                self.pool.config().host,
                self.pool.config().port
            )),
            latency_ms,
            details,
        })
    }

    async fn list_dir(&self, remote_path: &str) -> TransferResult<Vec<RemoteEntry>> {
        let mut session = self.pool.checkout().await?;
        let raw = Self::open_raw_sftp(&mut session).await?;
        let full = self.resolve_remote_path(remote_path);
        let dir_path = if full.is_empty() { "." } else { full.as_str() };

        let handle = raw
            .opendir(dir_path)
            .await
            .map_err(|e| map_sftp_error(e, &format!("SFTP opendir {dir_path}")))?;

        let rel_prefix = remote_path.trim_matches('/');
        let mut entries = Vec::new();

        loop {
            match raw.readdir(&handle.handle).await {
                Ok(name_pkt) => {
                    for file in name_pkt.files {
                        if file.filename == "." || file.filename == ".." {
                            continue;
                        }
                        let rel_path = if rel_prefix.is_empty() {
                            file.filename.clone()
                        } else {
                            format!("{rel_prefix}/{}", file.filename)
                        };
                        entries.push(attrs_to_entry(rel_path, &file.attrs));
                    }
                }
                Err(SftpError::Status(status)) if status.status_code == StatusCode::Eof => break,
                Err(e) => {
                    let _ = raw.close(&handle.handle).await;
                    return Err(map_sftp_error(e, &format!("SFTP readdir {dir_path}")));
                }
            }
        }

        let _ = raw.close(&handle.handle).await;
        Ok(entries)
    }

    async fn stat(&self, remote_path: &str) -> TransferResult<RemoteEntry> {
        let mut session = self.pool.checkout().await?;
        let raw = Self::open_raw_sftp(&mut session).await?;
        let full = self.resolve_remote_path(remote_path);

        let attrs = raw
            .stat(&full)
            .await
            .map_err(|e| map_sftp_error(e, &format!("SFTP stat {full}")))?;

        Ok(attrs_to_entry(
            remote_path.trim_start_matches('/').to_string(),
            &attrs.attrs,
        ))
    }

    async fn fetch_range(
        &self,
        remote_path: &str,
        offset: u64,
        length: u64,
    ) -> TransferResult<BoxByteStream> {
        if length == 0 {
            return Ok(Box::pin(futures_util::stream::empty()));
        }

        let mut session = self.pool.checkout().await?;
        let raw = Self::open_raw_sftp(&mut session).await?;
        let full = self.resolve_remote_path(remote_path);

        let handle = raw
            .open(&full, OpenFlags::READ, FileAttributes::empty())
            .await
            .map_err(|e| map_sftp_error(e, &format!("SFTP open {full}")))?
            .handle;

        let max_in_flight = self.max_in_flight;
        let read_size = self.read_size_bytes;
        let (tx, rx) = mpsc::channel::<TransferResult<Bytes>>(max_in_flight.clamp(8, 64));

        tokio::spawn(async move {
            let mut session = session;
            let end_offset = offset.saturating_add(length);
            let mut next_offset = offset;
            let mut in_flight = FuturesOrdered::new();

            async fn read_packet(
                raw: Arc<RawSftpSession>,
                handle: String,
                req_offset: u64,
                req_len: u32,
            ) -> (u64, u32, Result<russh_sftp::protocol::Data, SftpError>) {
                let res = raw.read(&handle, req_offset, req_len).await;
                (req_offset, req_len, res)
            }

            // Prime the async read pipeline up to `max_in_flight` concurrent packets.
            while next_offset < end_offset && in_flight.len() < max_in_flight {
                let req_len = (end_offset - next_offset).min(read_size as u64) as u32;
                let req_offset = next_offset;
                next_offset += req_len as u64;

                in_flight.push_back(read_packet(
                    Arc::clone(&raw),
                    handle.clone(),
                    req_offset,
                    req_len,
                ));
            }

            let mut had_error = false;
            while let Some((req_offset, req_len, res)) = in_flight.next().await {
                // Keep the pipeline saturated as responses return.
                while next_offset < end_offset && in_flight.len() < max_in_flight {
                    let next_len = (end_offset - next_offset).min(read_size as u64) as u32;
                    let next_req_offset = next_offset;
                    next_offset += next_len as u64;

                    in_flight.push_back(read_packet(
                        Arc::clone(&raw),
                        handle.clone(),
                        next_req_offset,
                        next_len,
                    ));
                }

                match res {
                    Ok(pkt) => {
                        let got = pkt.data.len();
                        if got == 0 {
                            had_error = true;
                            let _ = tx
                                .send(Err(TransferError::TruncatedStream {
                                    expected: req_len as u64,
                                    actual: 0,
                                }))
                                .await;
                            break;
                        }

                        if tx.send(Ok(Bytes::from(pkt.data))).await.is_err() {
                            break;
                        }

                        // OpenSSH sftp-server may cap a single SSH_FXP_READ response (e.g. 32 KiB)
                        // below our configured `read_size_kib`. Drain the exact remainder in-order
                        // before advancing so zero holes can ever occur.
                        let mut filled = got as u32;
                        while filled < req_len {
                            let rem_offset = req_offset + filled as u64;
                            let rem_len = req_len - filled;
                            match raw.read(&handle, rem_offset, rem_len).await {
                                Ok(rem_pkt) => {
                                    if rem_pkt.data.is_empty() {
                                        had_error = true;
                                        let _ = tx
                                            .send(Err(TransferError::TruncatedStream {
                                                expected: req_len as u64,
                                                actual: filled as u64,
                                            }))
                                            .await;
                                        break;
                                    }
                                    filled += rem_pkt.data.len() as u32;
                                    if tx.send(Ok(Bytes::from(rem_pkt.data))).await.is_err() {
                                        had_error = true;
                                        break;
                                    }
                                }
                                Err(e) => {
                                    had_error = true;
                                    let _ = tx
                                        .send(Err(map_sftp_error(e, "SFTP remainder read")))
                                        .await;
                                    break;
                                }
                            }
                        }

                        if had_error {
                            break;
                        }
                    }
                    Err(e) => {
                        had_error = true;
                        let _ = tx.send(Err(map_sftp_error(e, "SFTP pipelined read"))).await;
                        break;
                    }
                }
            }

            if had_error {
                session.discard();
            } else {
                let _ = tokio::time::timeout(Duration::from_secs(5), raw.close(&handle)).await;
            }
        });

        let stream = futures_util::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        });

        Ok(Box::pin(stream))
    }
}

fn attrs_to_entry(path: String, attrs: &FileAttributes) -> RemoteEntry {
    let modified_at = attrs
        .mtime
        .and_then(|secs| DateTime::<Utc>::from_timestamp(secs as i64, 0));
    RemoteEntry {
        path,
        is_dir: attrs.is_dir(),
        size: attrs.size.unwrap_or(0),
        modified_at,
        etag: None,
    }
}

fn map_sftp_error(err: SftpError, context: &str) -> TransferError {
    match err {
        SftpError::Status(status) => match status.status_code {
            StatusCode::NoSuchFile => {
                TransferError::NotFound(format!("{context}: {}", status.error_message))
            }
            StatusCode::PermissionDenied => {
                TransferError::AuthFailed(format!("{context}: {}", status.error_message))
            }
            StatusCode::ConnectionLost | StatusCode::NoConnection => {
                TransferError::ConnectionReset(format!("{context}: {}", status.error_message))
            }
            _ => TransferError::Protocol(format!(
                "{context}: SFTP {:?} ({})",
                status.status_code, status.error_message
            )),
        },
        SftpError::Timeout => TransferError::Timeout(format!("{context}: SFTP request timed out")),
        SftpError::IO(msg) => TransferError::ConnectionReset(format!("{context}: {msg}")),
        other => TransferError::IoTransient(format!("{context}: {other}")),
    }
}
