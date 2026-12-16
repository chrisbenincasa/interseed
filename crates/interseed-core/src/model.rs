use std::path::PathBuf;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::error::{TransferError, TransferResult};

/// Archive retention policy after staging extraction (ADR-0005).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchiveRetentionPolicy {
    /// Default: commit both extracted media and original archive volumes.
    #[default]
    KeepArchives,
    /// Optional: remove archive volumes in staging before commit.
    DiscardArchives,
}

impl ArchiveRetentionPolicy {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::KeepArchives => "keep_archives",
            Self::DiscardArchives => "discard_archives",
        }
    }

    pub fn parse(s: &str) -> TransferResult<Self> {
        match s {
            "keep_archives" => Ok(Self::KeepArchives),
            "discard_archives" => Ok(Self::DiscardArchives),
            other => Err(TransferError::Protocol(format!(
                "unknown archive retention policy: {other}"
            ))),
        }
    }
}

/// Lifecycle state of an [`Item`] (CONTEXT.md & design.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemState {
    Discovered,
    Ignored,
    Queued,
    Downloading,
    Verifying,
    Extracting,
    Committing,
    Committed,
    Paused,
    Failed,
}

impl ItemState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Discovered => "discovered",
            Self::Ignored => "ignored",
            Self::Queued => "queued",
            Self::Downloading => "downloading",
            Self::Verifying => "verifying",
            Self::Extracting => "extracting",
            Self::Committing => "committing",
            Self::Committed => "committed",
            Self::Paused => "paused",
            Self::Failed => "failed",
        }
    }

    pub fn parse(s: &str) -> TransferResult<Self> {
        match s {
            "discovered" => Ok(Self::Discovered),
            "ignored" => Ok(Self::Ignored),
            "queued" => Ok(Self::Queued),
            "downloading" => Ok(Self::Downloading),
            "verifying" => Ok(Self::Verifying),
            "extracting" => Ok(Self::Extracting),
            "committing" => Ok(Self::Committing),
            "committed" => Ok(Self::Committed),
            "paused" => Ok(Self::Paused),
            "failed" => Ok(Self::Failed),
            other => Err(TransferError::Protocol(format!(
                "unknown item state: {other}"
            ))),
        }
    }

    /// Returns whether transitioning from `self` to `next` is permitted by the
    /// Item Lifecycle State Machine (CONTEXT.md + ADR-0005 recovery actions).
    pub fn can_transition_to(self, next: Self) -> bool {
        if self == next {
            return true;
        }
        match (self, next) {
            // Discovery & rule routing
            (Self::Discovered, Self::Queued | Self::Ignored | Self::Failed) => true,
            // Manual override of an ignored item
            (Self::Ignored, Self::Queued | Self::Discovered) => true,
            // Active queue & transfer pipeline
            (Self::Queued, Self::Downloading | Self::Paused | Self::Ignored | Self::Failed) => true,
            (Self::Downloading, Self::Verifying | Self::Paused | Self::Queued | Self::Failed) => {
                true
            }
            // Verification can succeed -> Extracting/Committing, or mismatch -> Queued/Downloading retry
            (
                Self::Verifying,
                Self::Extracting
                | Self::Committing
                | Self::Queued
                | Self::Downloading
                | Self::Paused
                | Self::Failed,
            ) => true,
            (Self::Extracting, Self::Committing | Self::Paused | Self::Failed) => true,
            (Self::Committing, Self::Committed | Self::Failed) => true,
            // Resume from pause
            (Self::Paused, Self::Queued | Self::Downloading | Self::Ignored | Self::Failed) => true,
            // Retry / recovery from failure (including Retry Extract & Commit As-Is per ADR-0005)
            (
                Self::Failed,
                Self::Queued | Self::Extracting | Self::Committing | Self::Ignored,
            ) => true,
            // Force Re-sync from Committed is handled explicitly via Store::force_resync_item
            // (which transitions Committed -> Queued after clearing file tasks & chunks).
            (Self::Committed, Self::Queued) => true,
            _ => false,
        }
    }

    /// Validate a state transition, returning an error on illegal edges.
    pub fn validate_transition(self, next: Self) -> TransferResult<()> {
        if self.can_transition_to(next) {
            Ok(())
        } else {
            Err(TransferError::Protocol(format!(
                "invalid item state transition: {} -> {}",
                self.as_str(),
                next.as_str()
            )))
        }
    }
}

/// Lifecycle state of an individual [`FileTask`] belonging to an [`Item`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileTaskState {
    Pending,
    Downloading,
    Downloaded,
    Verifying,
    Verified,
    Failed,
}

impl FileTaskState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Downloading => "downloading",
            Self::Downloaded => "downloaded",
            Self::Verifying => "verifying",
            Self::Verified => "verified",
            Self::Failed => "failed",
        }
    }

    pub fn parse(s: &str) -> TransferResult<Self> {
        match s {
            "pending" => Ok(Self::Pending),
            "downloading" => Ok(Self::Downloading),
            "downloaded" => Ok(Self::Downloaded),
            "verifying" => Ok(Self::Verifying),
            "verified" => Ok(Self::Verified),
            "failed" => Ok(Self::Failed),
            other => Err(TransferError::Protocol(format!(
                "unknown file task state: {other}"
            ))),
        }
    }
}

/// Action taken when a [`QueueRuleRecord`] matches a discovered item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueueRuleActionKind {
    AutoQueue,
    Ignore,
    Manual,
}

impl QueueRuleActionKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::AutoQueue => "auto_queue",
            Self::Ignore => "ignore",
            Self::Manual => "manual",
        }
    }

    pub fn parse(s: &str) -> TransferResult<Self> {
        match s {
            "auto_queue" => Ok(Self::AutoQueue),
            "ignore" => Ok(Self::Ignore),
            "manual" => Ok(Self::Manual),
            other => Err(TransferError::Protocol(format!(
                "unknown queue rule action: {other}"
            ))),
        }
    }
}

/// A configured sync pipeline binding a Source, Transport, Verifier, Staging, and Destination.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub source_config_json: String,
    pub transport_config_json: String,
    pub verifier_config_json: String,
    pub staging_dir: PathBuf,
    pub destination_dir: PathBuf,
    pub archive_policy: ArchiveRetentionPolicy,
    pub auto_extract: bool,
    pub file_excludes: Vec<String>,
    pub max_streams_per_file: Option<u32>,
    pub chunk_size_bytes: Option<u64>,
    pub min_free_space_bytes: u64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Persisted auto-queue rule row associated with a [`Profile`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueRuleRecord {
    pub id: String,
    pub profile_id: String,
    pub position: i32,
    pub name: String,
    pub matchers_json: String,
    pub action: QueueRuleActionKind,
    pub priority: i32,
    pub destination_override: Option<PathBuf>,
    pub auto_extract: Option<bool>,
    pub enabled: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Optional source metadata attached to a discovered [`Item`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemMetadata {
    pub category: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub tracker: Option<String>,
    pub remote_mtime: Option<DateTime<Utc>>,
    pub save_path: Option<String>,
}

/// A logical release unit synchronized by `interseed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    pub profile_id: String,
    pub external_id: String,
    pub name: String,
    pub remote_root: String,
    pub state: ItemState,
    pub priority: i32,
    pub total_size: u64,
    pub bytes_downloaded: u64,
    pub destination_override: Option<PathBuf>,
    pub auto_extract_override: Option<bool>,
    pub error_message: Option<String>,
    pub metadata: ItemMetadata,
    pub discovered_at: DateTime<Utc>,
    pub queued_at: Option<DateTime<Utc>>,
    pub committed_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
}

/// Input payload used when a `Source` reports a candidate item to the `Store`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewDiscoveredItem {
    pub profile_id: String,
    pub external_id: String,
    pub name: String,
    pub remote_root: String,
    pub total_size: u64,
    pub metadata: ItemMetadata,
}

/// An individual remote file belonging to an [`Item`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileTask {
    pub id: String,
    pub item_id: String,
    pub relative_path: String,
    pub remote_path: String,
    pub size: u64,
    pub remote_mtime: Option<DateTime<Utc>>,
    pub remote_etag: Option<String>,
    pub chunk_size: u64,
    pub state: FileTaskState,
    pub local_hash: Option<String>,
    pub remote_hash: Option<String>,
    pub hash_algorithm: Option<String>,
    pub verify_attempts: u32,
    pub error_message: Option<String>,
    pub verified_at: Option<DateTime<Utc>>,
}

/// Input payload for creating a [`FileTask`] in the `Store`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewFileTask {
    pub relative_path: String,
    pub remote_path: String,
    pub size: u64,
    pub remote_mtime: Option<DateTime<Utc>>,
    pub remote_etag: Option<String>,
    pub chunk_size: u64,
}

/// Time-of-day bandwidth rate-limit rule.
///
/// `days_of_week_mask` uses bit 0 = Monday .. bit 6 = Sunday (`0x7F` = every day).
/// `start_minute` / `end_minute` are minutes since midnight UTC/local (`0..=1440`).
/// `max_bytes_per_sec == 0` means unlimited.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BandwidthSchedule {
    pub id: String,
    pub name: String,
    pub days_of_week_mask: u8,
    pub start_minute: u16,
    pub end_minute: u16,
    pub max_bytes_per_sec: u64,
    pub enabled: bool,
}

/// Severity level for persisted [`TransferEvent`] audit log entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventLevel {
    Info,
    Warn,
    Error,
}

impl EventLevel {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }

    pub fn parse(s: &str) -> TransferResult<Self> {
        match s {
            "info" => Ok(Self::Info),
            "warn" => Ok(Self::Warn),
            "error" => Ok(Self::Error),
            other => Err(TransferError::Protocol(format!(
                "unknown event level: {other}"
            ))),
        }
    }
}

/// Persisted audit log entry in `transfer_events`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferEvent {
    pub id: i64,
    pub profile_id: Option<String>,
    pub item_id: Option<String>,
    pub file_task_id: Option<String>,
    pub level: EventLevel,
    pub event_type: String,
    pub message: String,
    pub details_json: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_item_state_machine_transitions() {
        assert!(ItemState::Discovered.can_transition_to(ItemState::Queued));
        assert!(ItemState::Discovered.can_transition_to(ItemState::Ignored));
        assert!(ItemState::Queued.can_transition_to(ItemState::Downloading));
        assert!(ItemState::Downloading.can_transition_to(ItemState::Verifying));
        assert!(ItemState::Verifying.can_transition_to(ItemState::Extracting));
        assert!(ItemState::Verifying.can_transition_to(ItemState::Committing));
        assert!(ItemState::Extracting.can_transition_to(ItemState::Committing));
        assert!(ItemState::Committing.can_transition_to(ItemState::Committed));

        // Recovery actions from ADR-0005
        assert!(ItemState::Failed.can_transition_to(ItemState::Extracting));
        assert!(ItemState::Failed.can_transition_to(ItemState::Committing));
        assert!(ItemState::Failed.can_transition_to(ItemState::Queued));

        // Illegal shortcuts must be rejected
        assert!(!ItemState::Discovered.can_transition_to(ItemState::Committed));
        assert!(!ItemState::Downloading.can_transition_to(ItemState::Committed));
        assert!(!ItemState::Queued.can_transition_to(ItemState::Verifying));
        assert!(
            ItemState::Discovered
                .validate_transition(ItemState::Committed)
                .is_err()
        );
    }
}
