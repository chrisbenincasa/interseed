//! Core domain models, traits, error taxonomy, hashing, and chunk runner for `interseed`.

pub mod chunk_runner;
pub mod crypto;
pub mod db;
pub mod error;
pub mod hash;
pub mod model;
pub mod scheduler;
pub mod transport;

pub use chunk_runner::{
    ChunkLedger, ChunkRecord, ChunkRunner, ChunkRunnerConfig, ChunkState, FileChunkLedger,
    MemoryChunkLedger, TransferStats, plan_chunks,
};
pub use crypto::SecretBox;
pub use db::{SqliteChunkLedger, Store};
pub use error::{ErrorClass, TransferError, TransferResult};
pub use hash::{HashAlgorithm, hash_bytes, hash_file_sequential};
pub use model::{
    ArchiveRetentionPolicy, BandwidthSchedule, EventLevel, FileTask, FileTaskState, Item,
    ItemMetadata, ItemState, NewDiscoveredItem, NewFileTask, Profile, QueueRuleActionKind,
    QueueRuleRecord, TransferEvent,
};
pub use scheduler::{
    AdaptiveBackoff, BackoffDecision, BandwidthLimiter, DEFAULT_MAX_GLOBAL_STREAMS,
    DEFAULT_MAX_STREAMS_PER_FILE, FileStreamBudget, SchedulerStatus, StreamBudget, StreamPermit,
    schedule_matches,
};
pub use transport::{BoxByteStream, ProbeReport, RemoteEntry, Transport, TransportCapabilities};
