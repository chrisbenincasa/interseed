use std::pin::Pin;

use async_trait::async_trait;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use futures_core::Stream;
use serde::{Deserialize, Serialize};

use crate::error::TransferResult;

/// Boxed asynchronous byte stream returned by [`Transport::fetch_range`].
pub type BoxByteStream = Pin<Box<dyn Stream<Item = TransferResult<Bytes>> + Send + 'static>>;

/// Metadata for a remote file or directory returned by `stat` or `list_dir`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteEntry {
    /// Normalized remote path relative to the transport root (leading `/` stripped).
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified_at: Option<DateTime<Utc>>,
    pub etag: Option<String>,
}

/// Static capabilities advertised by a [`Transport`] backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransportCapabilities {
    /// Supports fetching arbitrary `[offset, offset + length)` byte ranges.
    pub supports_range: bool,
    /// Supports directory enumeration (`list_dir`) for `DirectorySource`.
    pub supports_listing: bool,
    /// Supports resuming partially transferred files via range requests.
    pub supports_resume: bool,
    /// Recommended upper bound on concurrent streams for this transport.
    pub max_recommended_streams: usize,
}

/// Result of [`Transport::probe`], used by CLI diagnostics and the UI "Test Connection" button.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeReport {
    pub transport_kind: String,
    pub reachable: bool,
    pub auth_ok: bool,
    pub range_supported: bool,
    pub server_banner: Option<String>,
    pub latency_ms: u64,
    pub details: Vec<String>,
}

/// Pluggable data-plane protocol backend (ADR-0002).
#[async_trait]
pub trait Transport: Send + Sync {
    /// Short identifier for the transport backend (e.g. `"webdav"`, `"sftp"`).
    fn kind(&self) -> &'static str;

    /// Capabilities supported by this transport instance.
    fn capabilities(&self) -> TransportCapabilities;

    /// Validate connectivity, authentication, and range-request support.
    ///
    /// If `sample_path` is provided, the transport verifies `206 Partial Content`
    /// (or range reads) against that remote file.
    async fn probe(&self, sample_path: Option<&str>) -> TransferResult<ProbeReport>;

    /// List entries directly beneath `remote_path`.
    async fn list_dir(&self, remote_path: &str) -> TransferResult<Vec<RemoteEntry>>;

    /// Stat a single remote file or directory.
    async fn stat(&self, remote_path: &str) -> TransferResult<RemoteEntry>;

    /// Fetch the exact byte range `[offset, offset + length)` as a byte stream.
    async fn fetch_range(
        &self,
        remote_path: &str,
        offset: u64,
        length: u64,
    ) -> TransferResult<BoxByteStream>;
}
