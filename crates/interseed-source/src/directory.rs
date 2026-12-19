//! Directory-polling [`Source`] backed by any list-capable [`Transport`] (ADR-0004).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures_util::stream::{self, StreamExt};
use interseed_core::{ItemMetadata, RemoteEntry, TransferError, TransferResult, Transport};
use serde::{Deserialize, Serialize};
use tracing::{debug, warn};

use crate::{DiscoveredItem, RemoteFileSpec, Source};

/// Configuration for [`DirectorySource`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectorySourceConfig {
    /// Remote root directory path relative to the transport root.
    pub remote_root: String,
    /// Optional anti-race settle window. When set, an item's total size and latest
    /// modification timestamp must remain unchanged for at least this duration
    /// across `discover()` polls before the item is emitted.
    #[serde(default)]
    pub settle_window: Option<Duration>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SettleRecord {
    total_size: u64,
    latest_mtime: Option<DateTime<Utc>>,
    first_seen_stable_at: Instant,
}

/// Discovers top-level files and directories under a remote root using any
/// list-capable [`Transport`] (WebDAV, SFTP, etc.).
pub struct DirectorySource {
    transport: Arc<dyn Transport>,
    remote_root: String,
    settle_window: Option<Duration>,
    settle_tracker: Mutex<HashMap<String, SettleRecord>>,
}

impl DirectorySource {
    /// Create a new [`DirectorySource`], verifying that `transport` supports directory listing.
    pub fn new(
        transport: Arc<dyn Transport>,
        remote_root: impl Into<String>,
        settle_window: Option<Duration>,
    ) -> TransferResult<Self> {
        if !transport.capabilities().supports_listing {
            return Err(TransferError::Protocol(format!(
                "transport '{}' does not support directory listing (required by DirectorySource)",
                transport.kind()
            )));
        }
        Ok(Self {
            transport,
            remote_root: normalize_remote_path(&remote_root.into()),
            settle_window,
            settle_tracker: Mutex::new(HashMap::new()),
        })
    }

    /// Create a [`DirectorySource`] from a [`DirectorySourceConfig`].
    pub fn from_config(
        transport: Arc<dyn Transport>,
        config: DirectorySourceConfig,
    ) -> TransferResult<Self> {
        Self::new(transport, config.remote_root, config.settle_window)
    }

    /// Recursively enumerate all files beneath a top-level directory entry.
    async fn enumerate_directory_files(
        &self,
        item_root: &str,
        dir_mtime: Option<DateTime<Utc>>,
    ) -> TransferResult<(Vec<RemoteFileSpec>, u64, Option<DateTime<Utc>>)> {
        let mut files = Vec::new();
        let mut total_size: u64 = 0;
        let mut latest_mtime = dir_mtime;

        let mut queue = VecDeque::new();
        let mut visited = HashSet::new();
        queue.push_back(item_root.to_string());
        visited.insert(item_root.to_string());

        let prefix = format!("{item_root}/");

        while let Some(dir_path) = queue.pop_front() {
            let entries = match self.transport.list_dir(&dir_path).await {
                Ok(entries) => entries,
                Err(err) => {
                    warn!(
                        dir = %dir_path,
                        error = %err,
                        "skipping unreadable subdirectory during scan"
                    );
                    continue;
                }
            };
            for entry in entries {
                let norm = normalize_remote_path(&entry.path);
                if norm.is_empty() || norm == dir_path {
                    continue;
                }
                if entry.is_dir {
                    if visited.insert(norm.clone()) {
                        queue.push_back(norm);
                    }
                } else {
                    let relative_path = norm
                        .strip_prefix(&prefix)
                        .unwrap_or_else(|| basename(&norm))
                        .to_string();
                    total_size = total_size.saturating_add(entry.size);
                    latest_mtime = max_mtime(latest_mtime, entry.modified_at);
                    files.push(RemoteFileSpec {
                        relative_path,
                        remote_path: norm,
                        size: entry.size,
                        modified_at: entry.modified_at,
                        etag: entry.etag,
                    });
                }
            }
        }

        files.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
        Ok((files, total_size, latest_mtime))
    }

    async fn build_item_from_entry(
        &self,
        entry: RemoteEntry,
    ) -> TransferResult<Option<DiscoveredItem>> {
        let norm = normalize_remote_path(&entry.path);
        if norm.is_empty() || norm == self.remote_root {
            return Ok(None);
        }

        let name = basename(&norm).to_string();
        let (files, total_size, latest_mtime) = if entry.is_dir {
            self.enumerate_directory_files(&norm, entry.modified_at)
                .await?
        } else {
            let file = RemoteFileSpec {
                relative_path: name.clone(),
                remote_path: norm.clone(),
                size: entry.size,
                modified_at: entry.modified_at,
                etag: entry.etag,
            };
            (vec![file], entry.size, entry.modified_at)
        };

        Ok(Some(DiscoveredItem {
            external_id: norm.clone(),
            name,
            remote_root: norm,
            total_size,
            files,
            metadata: ItemMetadata {
                remote_mtime: latest_mtime,
                ..Default::default()
            },
        }))
    }
}

#[async_trait]
impl Source for DirectorySource {
    fn kind(&self) -> &'static str {
        "directory"
    }

    async fn discover(&self) -> TransferResult<Vec<DiscoveredItem>> {
        let (tx, mut rx) = tokio::sync::mpsc::channel(64);
        let discover_fut = self.discover_streaming(tx);
        let collect_fut = async move {
            let mut items = Vec::new();
            while let Some(item) = rx.recv().await {
                items.push(item);
            }
            items
        };
        let (res, mut items) = tokio::join!(discover_fut, collect_fut);
        res?;
        items.sort_by(|a, b| a.external_id.cmp(&b.external_id));
        Ok(items)
    }

    async fn discover_streaming(
        &self,
        tx: tokio::sync::mpsc::Sender<DiscoveredItem>,
    ) -> TransferResult<()> {
        let top_entries = self.transport.list_dir(&self.remote_root).await?;
        let mut seen_ids = HashSet::with_capacity(top_entries.len());

        let mut entry_stream = stream::iter(top_entries)
            .map(|entry| async move {
                let entry_path = entry.path.clone();
                match self.build_item_from_entry(entry).await {
                    Ok(opt) => opt,
                    Err(err) => {
                        warn!(
                            entry = %entry_path,
                            error = %err,
                            "skipping unreadable entry during directory scan"
                        );
                        None
                    }
                }
            })
            .buffer_unordered(8);

        while let Some(maybe_item) = entry_stream.next().await {
            let Some(item) = maybe_item else {
                continue;
            };
            seen_ids.insert(item.external_id.clone());

            let ready = match self.settle_window {
                None => true,
                Some(window) if window.is_zero() => true,
                Some(window) => {
                    let mtime = item.metadata.remote_mtime;
                    // If the remote server reports a modification time already older than
                    // the settle window, the item is already stable — emit immediately on
                    // first scan instead of making the user wait for a second poll.
                    let already_settled_by_mtime = mtime
                        .and_then(|mt| {
                            chrono::Duration::from_std(window)
                                .ok()
                                .map(|w| Utc::now().signed_duration_since(mt) >= w)
                        })
                        .unwrap_or(false);

                    if already_settled_by_mtime {
                        true
                    } else {
                        let now = Instant::now();
                        let mut tracker = self
                            .settle_tracker
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        match tracker.get_mut(&item.external_id) {
                            Some(rec)
                                if rec.total_size == item.total_size
                                    && rec.latest_mtime == mtime =>
                            {
                                if now.duration_since(rec.first_seen_stable_at) >= window {
                                    true
                                } else {
                                    debug!(
                                        external_id = %item.external_id,
                                        "item still within directory settle window"
                                    );
                                    false
                                }
                            }
                            _ => {
                                tracker.insert(
                                    item.external_id.clone(),
                                    SettleRecord {
                                        total_size: item.total_size,
                                        latest_mtime: mtime,
                                        first_seen_stable_at: now,
                                    },
                                );
                                debug!(
                                    external_id = %item.external_id,
                                    size = item.total_size,
                                    "tracking freshly modified item for directory settle window"
                                );
                                false
                            }
                        }
                    }
                }
            };

            if ready && tx.send(item).await.is_err() {
                break;
            }
        }

        if self.settle_window.is_some() {
            let mut tracker = self
                .settle_tracker
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            tracker.retain(|id, _| seen_ids.contains(id));
        }

        Ok(())
    }
}

fn normalize_remote_path(path: &str) -> String {
    path.trim().trim_matches('/').to_string()
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn max_mtime(a: Option<DateTime<Utc>>, b: Option<DateTime<Utc>>) -> Option<DateTime<Utc>> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.max(y)),
        (Some(x), None) => Some(x),
        (None, Some(y)) => Some(y),
        (None, None) => None,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::RwLock;

    use chrono::TimeZone;
    use interseed_core::{BoxByteStream, ProbeReport, TransportCapabilities};

    use super::*;

    struct MockTransport {
        supports_listing: bool,
        dirs: RwLock<HashMap<String, Vec<RemoteEntry>>>,
    }

    impl MockTransport {
        fn new(supports_listing: bool) -> Self {
            Self {
                supports_listing,
                dirs: RwLock::new(HashMap::new()),
            }
        }

        fn set_dir(&self, path: &str, entries: Vec<RemoteEntry>) {
            self.dirs
                .write()
                .unwrap()
                .insert(normalize_remote_path(path), entries);
        }
    }

    #[async_trait]
    impl Transport for MockTransport {
        fn kind(&self) -> &'static str {
            "mock"
        }

        fn capabilities(&self) -> TransportCapabilities {
            TransportCapabilities {
                supports_range: true,
                supports_listing: self.supports_listing,
                supports_resume: true,
                max_recommended_streams: 4,
            }
        }

        async fn probe(&self, _sample_path: Option<&str>) -> TransferResult<ProbeReport> {
            unimplemented!()
        }

        async fn list_dir(&self, remote_path: &str) -> TransferResult<Vec<RemoteEntry>> {
            let key = normalize_remote_path(remote_path);
            Ok(self
                .dirs
                .read()
                .unwrap()
                .get(&key)
                .cloned()
                .unwrap_or_default())
        }

        async fn stat(&self, _remote_path: &str) -> TransferResult<RemoteEntry> {
            unimplemented!()
        }

        async fn fetch_range(
            &self,
            _remote_path: &str,
            _offset: u64,
            _length: u64,
        ) -> TransferResult<BoxByteStream> {
            unimplemented!()
        }
    }

    #[test]
    fn rejects_transport_without_listing_capability() {
        let transport = Arc::new(MockTransport::new(false));
        let err = DirectorySource::new(transport, "downloads", None)
            .err()
            .expect("should fail");
        assert!(matches!(err, TransferError::Protocol(_)));
    }

    #[tokio::test]
    async fn discovers_files_and_nested_directories_immediately_without_settle_window() {
        let transport = Arc::new(MockTransport::new(true));
        let t1 = Utc.with_ymd_and_hms(2026, 12, 1, 10, 0, 0).unwrap();
        let t2 = Utc.with_ymd_and_hms(2026, 12, 1, 11, 0, 0).unwrap();

        transport.set_dir(
            "downloads",
            vec![
                // Self entry (like WebDAV PROPFIND Depth:1) should be ignored
                RemoteEntry {
                    path: "downloads".into(),
                    is_dir: true,
                    size: 0,
                    modified_at: Some(t1),
                    etag: None,
                },
                RemoteEntry {
                    path: "downloads/Movie.mkv".into(),
                    is_dir: false,
                    size: 5000,
                    modified_at: Some(t1),
                    etag: Some("\"etag-movie\"".into()),
                },
                RemoteEntry {
                    path: "downloads/Show.S01".into(),
                    is_dir: true,
                    size: 0,
                    modified_at: Some(t1),
                    etag: None,
                },
            ],
        );
        transport.set_dir(
            "downloads/Show.S01",
            vec![
                RemoteEntry {
                    path: "downloads/Show.S01/ep01.mkv".into(),
                    is_dir: false,
                    size: 2000,
                    modified_at: Some(t1),
                    etag: None,
                },
                RemoteEntry {
                    path: "downloads/Show.S01/Subs".into(),
                    is_dir: true,
                    size: 0,
                    modified_at: Some(t1),
                    etag: None,
                },
            ],
        );
        transport.set_dir(
            "downloads/Show.S01/Subs",
            vec![RemoteEntry {
                path: "downloads/Show.S01/Subs/en.srt".into(),
                is_dir: false,
                size: 120,
                modified_at: Some(t2),
                etag: None,
            }],
        );

        let source = DirectorySource::new(transport, "/downloads/", None).unwrap();
        assert_eq!(source.kind(), "directory");

        let items = source.discover().await.unwrap();
        assert_eq!(items.len(), 2);

        assert_eq!(items[0].external_id, "downloads/Movie.mkv");
        assert_eq!(items[0].name, "Movie.mkv");
        assert_eq!(items[0].total_size, 5000);
        assert_eq!(items[0].files.len(), 1);
        assert_eq!(items[0].files[0].relative_path, "Movie.mkv");
        assert_eq!(items[0].files[0].etag.as_deref(), Some("\"etag-movie\""));

        assert_eq!(items[1].external_id, "downloads/Show.S01");
        assert_eq!(items[1].name, "Show.S01");
        assert_eq!(items[1].total_size, 2120);
        assert_eq!(items[1].metadata.remote_mtime, Some(t2));
        assert_eq!(items[1].files.len(), 2);
        assert_eq!(items[1].files[0].relative_path, "Subs/en.srt");
        assert_eq!(items[1].files[1].relative_path, "ep01.mkv");
    }

    #[tokio::test]
    async fn settle_window_holds_growing_items_until_stable() {
        let transport = Arc::new(MockTransport::new(true));
        let recent = Utc::now();

        transport.set_dir(
            "incoming",
            vec![RemoteEntry {
                path: "incoming/Growing.mkv".into(),
                is_dir: false,
                size: 1000,
                modified_at: Some(recent),
                etag: None,
            }],
        );

        let source = DirectorySource::new(
            transport.clone(),
            "incoming",
            Some(Duration::from_millis(60)),
        )
        .unwrap();

        // Poll 1: freshly modified -> held back
        let first = source.discover().await.unwrap();
        assert!(first.is_empty());

        // Size grows before window elapses -> timer resets
        tokio::time::sleep(Duration::from_millis(35)).await;
        let recent2 = Utc::now();
        transport.set_dir(
            "incoming",
            vec![RemoteEntry {
                path: "incoming/Growing.mkv".into(),
                is_dir: false,
                size: 2000,
                modified_at: Some(recent2),
                etag: None,
            }],
        );
        let second = source.discover().await.unwrap();
        assert!(second.is_empty());

        // Wait less than window -> still held back
        tokio::time::sleep(Duration::from_millis(30)).await;
        let third = source.discover().await.unwrap();
        assert!(third.is_empty());

        // Wait past window with no further changes -> now emitted!
        tokio::time::sleep(Duration::from_millis(40)).await;
        let fourth = source.discover().await.unwrap();
        assert_eq!(fourth.len(), 1);
        assert_eq!(fourth[0].external_id, "incoming/Growing.mkv");
        assert_eq!(fourth[0].total_size, 2000);
    }

    #[tokio::test]
    async fn settle_window_emits_already_old_items_immediately() {
        let transport = Arc::new(MockTransport::new(true));
        let old = Utc::now() - chrono::Duration::hours(2);

        transport.set_dir(
            "incoming",
            vec![RemoteEntry {
                path: "incoming/OldRelease.mkv".into(),
                is_dir: false,
                size: 5000,
                modified_at: Some(old),
                etag: None,
            }],
        );

        let source =
            DirectorySource::new(transport, "incoming", Some(Duration::from_secs(30))).unwrap();

        // Already older than 30s -> emitted on first scan!
        let items = source.discover().await.unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].external_id, "incoming/OldRelease.mkv");
    }
}
