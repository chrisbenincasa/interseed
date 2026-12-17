//! Source discovery implementations (`DirectorySource`, `QBittorrentSource`) and
//! pattern-based auto-queue rule engine for `interseed`.

pub mod directory;
pub mod qbittorrent;
pub mod rules;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use interseed_core::{Item, ItemMetadata, TransferResult};
use serde::{Deserialize, Serialize};

pub use directory::{DirectorySource, DirectorySourceConfig};
pub use qbittorrent::{QBittorrentConfig, QBittorrentSource, map_remote_path};
pub use rules::{
    FileExcludeFilter, QueueRule, QueueRuleEngine, RuleAction, RuleEvaluation, RuleMatcher,
};

/// Metadata describing an individual remote file belonging to a [`DiscoveredItem`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteFileSpec {
    /// Path relative to the item's root (or file basename for single-file items).
    pub relative_path: String,
    /// Full remote path addressable by the configured [`interseed_core::Transport`].
    pub remote_path: String,
    /// File size in bytes.
    pub size: u64,
    /// Optional remote modification timestamp.
    pub modified_at: Option<DateTime<Utc>>,
    /// Optional remote ETag (e.g. WebDAV).
    pub etag: Option<String>,
}

/// A candidate release discovered by a [`Source`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredItem {
    /// Stable source-scoped identifier (torrent infohash for qBittorrent,
    /// normalized remote root path for `DirectorySource`).
    pub external_id: String,
    /// Display name (torrent name or directory/file basename).
    pub name: String,
    /// Mapped remote root path addressable by the configured [`interseed_core::Transport`].
    pub remote_root: String,
    /// Total size of all included files in bytes.
    pub total_size: u64,
    /// Known files belonging to this item.
    pub files: Vec<RemoteFileSpec>,
    /// Optional source metadata (category, tags, tracker, remote mtime, save path).
    pub metadata: ItemMetadata,
}

/// Pluggable control-plane discovery backend (ADR-0004).
#[async_trait]
pub trait Source: Send + Sync {
    /// Short identifier for the source backend (e.g. `"directory"`, `"qbittorrent"`).
    fn kind(&self) -> &'static str;

    /// Poll the upstream source and return ready [`DiscoveredItem`]s.
    async fn discover(&self) -> TransferResult<Vec<DiscoveredItem>>;

    /// Stream ready [`DiscoveredItem`]s as they are discovered.
    ///
    /// Sources that walk remote directories override this to emit each item as soon
    /// as it finishes enumerating so the UI can display items incrementally.
    async fn discover_streaming(
        &self,
        tx: tokio::sync::mpsc::Sender<DiscoveredItem>,
    ) -> TransferResult<()> {
        for item in self.discover().await? {
            if tx.send(item).await.is_err() {
                break;
            }
        }
        Ok(())
    }

    /// Optional callback invoked once an [`Item`] has been atomically committed
    /// (e.g. adding a post-sync tag in qBittorrent).
    async fn on_committed(&self, _item: &Item) -> TransferResult<()> {
        Ok(())
    }
}
