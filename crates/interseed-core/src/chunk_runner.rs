use std::fs::{File, OpenOptions};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use tokio::task::JoinSet;
use tracing::{debug, warn};

use crate::error::{TransferError, TransferResult};
use crate::scheduler::{BandwidthLimiter, FileStreamBudget, StreamBudget};
use crate::transport::Transport;

/// Lifecycle state of an individual byte-range chunk (ADR-0003).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChunkState {
    Pending,
    InFlight,
    Written,
    Failed,
}

impl ChunkState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InFlight => "in_flight",
            Self::Written => "written",
            Self::Failed => "failed",
        }
    }

    pub fn parse(s: &str) -> TransferResult<Self> {
        match s {
            "pending" => Ok(Self::Pending),
            "in_flight" => Ok(Self::InFlight),
            "written" => Ok(Self::Written),
            "failed" => Ok(Self::Failed),
            other => Err(TransferError::Protocol(format!(
                "unknown chunk state: {other}"
            ))),
        }
    }
}

/// Persistent ledger entry for a single fixed-size byte range.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkRecord {
    pub index: u32,
    pub offset: u64,
    pub length: u64,
    pub state: ChunkState,
    pub attempts: u32,
    pub last_error: Option<String>,
}

/// Build the initial chunk plan for a file of `total_size` bytes.
pub fn plan_chunks(total_size: u64, chunk_size: u64) -> TransferResult<Vec<ChunkRecord>> {
    if chunk_size == 0 {
        return Err(TransferError::Protocol("chunk_size must be > 0".into()));
    }
    if total_size == 0 {
        return Ok(Vec::new());
    }

    let mut chunks = Vec::new();
    let mut offset = 0u64;
    let mut index = 0u32;
    while offset < total_size {
        let length = (total_size - offset).min(chunk_size);
        chunks.push(ChunkRecord {
            index,
            offset,
            length,
            state: ChunkState::Pending,
            attempts: 0,
            last_error: None,
        });
        offset += length;
        index = index
            .checked_add(1)
            .ok_or_else(|| TransferError::Protocol("chunk count overflowed u32".into()))?;
    }
    Ok(chunks)
}

/// Ledger abstraction tracking chunk completion state.
///
/// Phase 0 provides [`MemoryChunkLedger`] and [`FileChunkLedger`]; Phase 1 adds
/// a SQLite-backed implementation behind the same semantics.
#[async_trait]
pub trait ChunkLedger: Send + Sync {
    /// Return a snapshot of all chunks.
    async fn chunks(&self) -> TransferResult<Vec<ChunkRecord>>;

    /// Reset any `InFlight` chunks back to `Pending` (crash / VPN-drop resume).
    async fn reset_in_flight(&self) -> TransferResult<usize>;

    /// Transition a chunk to `InFlight`, incrementing its attempt counter.
    async fn mark_in_flight(&self, index: u32) -> TransferResult<u32>;

    /// Transition a chunk to `Written` after exact expected bytes are flushed to disk.
    async fn mark_written(&self, index: u32) -> TransferResult<()>;

    /// Record a failed attempt; transitions to `Failed` when `permanent_or_exhausted` is true,
    /// otherwise returns to `Pending` for retry.
    async fn mark_failed(
        &self,
        index: u32,
        error: String,
        permanent_or_exhausted: bool,
    ) -> TransferResult<()>;

    /// Returns true if and only if every chunk in the ledger is [`ChunkState::Written`].
    async fn is_complete(&self) -> TransferResult<bool> {
        Ok(self
            .chunks()
            .await?
            .iter()
            .all(|c| c.state == ChunkState::Written))
    }
}

/// In-memory [`ChunkLedger`] suitable for benchmarks and unit tests.
#[derive(Debug)]
pub struct MemoryChunkLedger {
    chunks: Mutex<Vec<ChunkRecord>>,
}

impl MemoryChunkLedger {
    pub fn new(total_size: u64, chunk_size: u64) -> TransferResult<Self> {
        Ok(Self {
            chunks: Mutex::new(plan_chunks(total_size, chunk_size)?),
        })
    }

    pub fn from_records(records: Vec<ChunkRecord>) -> Self {
        Self {
            chunks: Mutex::new(records),
        }
    }
}

#[async_trait]
impl ChunkLedger for MemoryChunkLedger {
    async fn chunks(&self) -> TransferResult<Vec<ChunkRecord>> {
        let guard = self
            .chunks
            .lock()
            .map_err(|_| TransferError::LocalIo("memory ledger mutex poisoned".into()))?;
        Ok(guard.clone())
    }

    async fn reset_in_flight(&self) -> TransferResult<usize> {
        let mut guard = self
            .chunks
            .lock()
            .map_err(|_| TransferError::LocalIo("memory ledger mutex poisoned".into()))?;
        let mut count = 0;
        for chunk in guard.iter_mut() {
            if chunk.state == ChunkState::InFlight {
                chunk.state = ChunkState::Pending;
                count += 1;
            }
        }
        Ok(count)
    }

    async fn mark_in_flight(&self, index: u32) -> TransferResult<u32> {
        let mut guard = self
            .chunks
            .lock()
            .map_err(|_| TransferError::LocalIo("memory ledger mutex poisoned".into()))?;
        let chunk = guard
            .get_mut(index as usize)
            .ok_or_else(|| TransferError::Protocol(format!("invalid chunk index {index}")))?;
        chunk.state = ChunkState::InFlight;
        chunk.attempts += 1;
        Ok(chunk.attempts)
    }

    async fn mark_written(&self, index: u32) -> TransferResult<()> {
        let mut guard = self
            .chunks
            .lock()
            .map_err(|_| TransferError::LocalIo("memory ledger mutex poisoned".into()))?;
        let chunk = guard
            .get_mut(index as usize)
            .ok_or_else(|| TransferError::Protocol(format!("invalid chunk index {index}")))?;
        chunk.state = ChunkState::Written;
        chunk.last_error = None;
        Ok(())
    }

    async fn mark_failed(
        &self,
        index: u32,
        error: String,
        permanent_or_exhausted: bool,
    ) -> TransferResult<()> {
        let mut guard = self
            .chunks
            .lock()
            .map_err(|_| TransferError::LocalIo("memory ledger mutex poisoned".into()))?;
        let chunk = guard
            .get_mut(index as usize)
            .ok_or_else(|| TransferError::Protocol(format!("invalid chunk index {index}")))?;
        chunk.state = if permanent_or_exhausted {
            ChunkState::Failed
        } else {
            ChunkState::Pending
        };
        chunk.last_error = Some(error);
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FileLedgerSnapshot {
    total_size: u64,
    chunk_size: u64,
    chunks: Vec<ChunkRecord>,
}

/// JSON-file-backed [`ChunkLedger`] using atomic temp-file + rename persistence.
///
/// Enables real crash/resume verification in Phase 0 before SQLite arrives in Phase 1.
#[derive(Debug)]
pub struct FileChunkLedger {
    path: PathBuf,
    state: Mutex<FileLedgerSnapshot>,
}

impl FileChunkLedger {
    /// Open an existing ledger file if present and matching `(total_size, chunk_size)`,
    /// otherwise initialize a fresh ledger file.
    pub fn open_or_create(
        path: impl Into<PathBuf>,
        total_size: u64,
        chunk_size: u64,
    ) -> TransferResult<Self> {
        let path = path.into();
        if path.exists() {
            let raw = std::fs::read_to_string(&path).map_err(|e| {
                TransferError::LocalIo(format!("failed to read ledger {}: {e}", path.display()))
            })?;
            let snapshot: FileLedgerSnapshot = serde_json::from_str(&raw).map_err(|e| {
                TransferError::LocalIo(format!("corrupt ledger {}: {e}", path.display()))
            })?;
            if snapshot.total_size == total_size && snapshot.chunk_size == chunk_size {
                return Ok(Self {
                    path,
                    state: Mutex::new(snapshot),
                });
            }
        }

        let snapshot = FileLedgerSnapshot {
            total_size,
            chunk_size,
            chunks: plan_chunks(total_size, chunk_size)?,
        };
        let ledger = Self {
            path,
            state: Mutex::new(snapshot),
        };
        ledger.persist()?;
        Ok(ledger)
    }

    fn persist_snapshot(path: &Path, snapshot: &FileLedgerSnapshot) -> TransferResult<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                TransferError::LocalIo(format!(
                    "failed to create ledger dir {}: {e}",
                    parent.display()
                ))
            })?;
        }
        let tmp_path = path.with_extension("ledger.tmp");
        let serialized = serde_json::to_vec_pretty(snapshot)
            .map_err(|e| TransferError::LocalIo(format!("ledger serialize error: {e}")))?;
        std::fs::write(&tmp_path, serialized).map_err(|e| {
            TransferError::LocalIo(format!(
                "failed to write temp ledger {}: {e}",
                tmp_path.display()
            ))
        })?;
        std::fs::rename(&tmp_path, path).map_err(|e| {
            TransferError::LocalIo(format!(
                "failed to commit ledger {}: {e}",
                path.display()
            ))
        })?;
        Ok(())
    }

    fn persist(&self) -> TransferResult<()> {
        let guard = self
            .state
            .lock()
            .map_err(|_| TransferError::LocalIo("file ledger mutex poisoned".into()))?;
        Self::persist_snapshot(&self.path, &guard)
    }
}

#[async_trait]
impl ChunkLedger for FileChunkLedger {
    async fn chunks(&self) -> TransferResult<Vec<ChunkRecord>> {
        let guard = self
            .state
            .lock()
            .map_err(|_| TransferError::LocalIo("file ledger mutex poisoned".into()))?;
        Ok(guard.chunks.clone())
    }

    async fn reset_in_flight(&self) -> TransferResult<usize> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| TransferError::LocalIo("file ledger mutex poisoned".into()))?;
        let mut count = 0;
        for chunk in guard.chunks.iter_mut() {
            if chunk.state == ChunkState::InFlight || chunk.state == ChunkState::Failed {
                chunk.state = ChunkState::Pending;
                count += 1;
            }
        }
        if count > 0 {
            Self::persist_snapshot(&self.path, &guard)?;
        }
        Ok(count)
    }

    async fn mark_in_flight(&self, index: u32) -> TransferResult<u32> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| TransferError::LocalIo("file ledger mutex poisoned".into()))?;
        let chunk = guard
            .chunks
            .get_mut(index as usize)
            .ok_or_else(|| TransferError::Protocol(format!("invalid chunk index {index}")))?;
        chunk.state = ChunkState::InFlight;
        chunk.attempts += 1;
        let attempts = chunk.attempts;
        Self::persist_snapshot(&self.path, &guard)?;
        Ok(attempts)
    }

    async fn mark_written(&self, index: u32) -> TransferResult<()> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| TransferError::LocalIo("file ledger mutex poisoned".into()))?;
        let chunk = guard
            .chunks
            .get_mut(index as usize)
            .ok_or_else(|| TransferError::Protocol(format!("invalid chunk index {index}")))?;
        chunk.state = ChunkState::Written;
        chunk.last_error = None;
        Self::persist_snapshot(&self.path, &guard)?;
        Ok(())
    }

    async fn mark_failed(
        &self,
        index: u32,
        error: String,
        permanent_or_exhausted: bool,
    ) -> TransferResult<()> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| TransferError::LocalIo("file ledger mutex poisoned".into()))?;
        let chunk = guard
            .chunks
            .get_mut(index as usize)
            .ok_or_else(|| TransferError::Protocol(format!("invalid chunk index {index}")))?;
        chunk.state = if permanent_or_exhausted {
            ChunkState::Failed
        } else {
            ChunkState::Pending
        };
        chunk.last_error = Some(error);
        Self::persist_snapshot(&self.path, &guard)?;
        Ok(())
    }
}

/// Configuration for [`ChunkRunner`].
#[derive(Debug, Clone)]
pub struct ChunkRunnerConfig {
    /// Fixed chunk size in bytes (default: 8 MiB per ADR-0003).
    pub chunk_size: u64,
    /// Hard concurrency ceiling across chunks of this file.
    pub max_streams: usize,
    /// RAM write-coalescing buffer threshold per worker (default: 4 MiB).
    pub write_coalesce_bytes: usize,
    /// Maximum retries per chunk on transient errors.
    pub max_chunk_retries: u32,
    /// Initial backoff delay on transient chunk errors (ADR-0002: 5s in prod).
    pub base_backoff: Duration,
    /// Maximum capped backoff delay (ADR-0002: 60s in prod).
    pub max_backoff: Duration,
}

impl Default for ChunkRunnerConfig {
    fn default() -> Self {
        Self {
            chunk_size: 8 * 1024 * 1024,
            max_streams: 6,
            write_coalesce_bytes: 4 * 1024 * 1024,
            max_chunk_retries: 5,
            base_backoff: Duration::from_secs(5),
            max_backoff: Duration::from_secs(60),
        }
    }
}

/// Summary metrics returned after a [`ChunkRunner`] transfer completes.
#[derive(Debug, Clone)]
pub struct TransferStats {
    pub total_size: u64,
    pub bytes_downloaded: u64,
    pub total_chunks: usize,
    pub chunks_fetched: usize,
    pub chunks_skipped_already_written: usize,
    pub retries: u32,
    pub elapsed: Duration,
}

impl TransferStats {
    /// Effective throughput in MiB/s over the entire file size.
    pub fn throughput_mib_s(&self) -> f64 {
        let secs = self.elapsed.as_secs_f64();
        if secs <= 0.0 {
            return 0.0;
        }
        (self.bytes_downloaded as f64 / (1024.0 * 1024.0)) / secs
    }
}

/// Parallel chunk downloader with RAM write coalescing, positioned `pwrite`,
/// ledger tracking, and transient-error retry with capped exponential backoff.
pub struct ChunkRunner {
    config: ChunkRunnerConfig,
    stream_budget: Option<Arc<StreamBudget>>,
    bandwidth_limiter: Option<Arc<BandwidthLimiter>>,
}

impl ChunkRunner {
    pub fn new(config: ChunkRunnerConfig) -> Self {
        Self {
            config,
            stream_budget: None,
            bandwidth_limiter: None,
        }
    }

    /// Attach a shared two-level [`StreamBudget`] enforcing a global stream ceiling
    /// in addition to `config.max_streams`.
    pub fn with_stream_budget(mut self, stream_budget: Arc<StreamBudget>) -> Self {
        self.stream_budget = Some(stream_budget);
        self
    }

    /// Attach a shared [`BandwidthLimiter`] applied as chunk bytes arrive.
    pub fn with_bandwidth_limiter(mut self, bandwidth_limiter: Arc<BandwidthLimiter>) -> Self {
        self.bandwidth_limiter = Some(bandwidth_limiter);
        self
    }

    /// Download `remote_path` (with known `total_size`) into `local_part_path`,
    /// tracking every chunk in `ledger`.
    pub async fn download_file(
        &self,
        transport: Arc<dyn Transport>,
        remote_path: &str,
        total_size: u64,
        local_part_path: &Path,
        ledger: Arc<dyn ChunkLedger>,
    ) -> TransferResult<TransferStats> {
        let started = Instant::now();

        if let Some(parent) = local_part_path.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(|e| {
                TransferError::LocalIo(format!(
                    "failed to create staging directory {}: {e}",
                    parent.display()
                ))
            })?;
        }

        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .read(true)
            .truncate(false)
            .open(local_part_path)
            .map_err(|e| {
                TransferError::LocalIo(format!(
                    "failed to open part file {}: {e}",
                    local_part_path.display()
                ))
            })?;

        if total_size == 0 {
            file.set_len(0).map_err(|e| {
                TransferError::LocalIo(format!(
                    "failed to truncate empty file {}: {e}",
                    local_part_path.display()
                ))
            })?;
            file.sync_all().map_err(|e| {
                TransferError::LocalIo(format!(
                    "failed to fsync empty file {}: {e}",
                    local_part_path.display()
                ))
            })?;
            return Ok(TransferStats {
                total_size: 0,
                bytes_downloaded: 0,
                total_chunks: 0,
                chunks_fetched: 0,
                chunks_skipped_already_written: 0,
                retries: 0,
                elapsed: started.elapsed(),
            });
        }

        let file = Arc::new(file);

        // Crash / VPN-drop resume: reset any stale InFlight chunks to Pending.
        let reset_count = ledger.reset_in_flight().await?;
        if reset_count > 0 {
            debug!(reset_count, "reset stale in-flight chunks to pending");
        }

        let all_chunks = ledger.chunks().await?;
        let total_chunks = all_chunks.len();
        let mut pending_chunks = Vec::new();
        let mut skipped = 0usize;

        for chunk in all_chunks {
            if chunk.state == ChunkState::Written {
                skipped += 1;
            } else {
                pending_chunks.push(chunk);
            }
        }

        let max_streams = self.config.max_streams.max(1);
        let global_budget = self
            .stream_budget
            .clone()
            .unwrap_or_else(|| Arc::new(StreamBudget::new(max_streams)));
        let file_budget = Arc::new(global_budget.for_file(max_streams));
        let mut join_set: JoinSet<TransferResult<(u64, u32)>> = JoinSet::new();

        for chunk in pending_chunks {
            let transport = Arc::clone(&transport);
            let ledger = Arc::clone(&ledger);
            let file = Arc::clone(&file);
            let file_budget = Arc::clone(&file_budget);
            let bandwidth_limiter = self.bandwidth_limiter.clone();
            let remote_path = remote_path.to_string();
            let config = self.config.clone();

            join_set.spawn(async move {
                fetch_and_write_chunk(
                    transport,
                    ledger,
                    file,
                    file_budget,
                    bandwidth_limiter,
                    &remote_path,
                    chunk,
                    &config,
                )
                .await
            });
        }

        let mut bytes_downloaded = 0u64;
        let mut chunks_fetched = 0usize;
        let mut total_retries = 0u32;

        while let Some(res) = join_set.join_next().await {
            match res {
                Ok(Ok((written, retries))) => {
                    bytes_downloaded += written;
                    chunks_fetched += 1;
                    total_retries += retries;
                }
                Ok(Err(err)) => {
                    join_set.abort_all();
                    return Err(err);
                }
                Err(join_err) => {
                    join_set.abort_all();
                    return Err(TransferError::LocalIo(format!(
                        "chunk worker panicked or cancelled: {join_err}"
                    )));
                }
            }
        }

        // Verify ledger completeness AND exact file size before returning success.
        if !ledger.is_complete().await? {
            return Err(TransferError::Protocol(
                "chunk runner finished with incomplete chunk ledger".into(),
            ));
        }

        let file_for_sync = Arc::clone(&file);
        let actual_len = tokio::task::spawn_blocking(move || -> TransferResult<u64> {
            file_for_sync.sync_all().map_err(|e| {
                TransferError::LocalIo(format!("failed to fsync part file: {e}"))
            })?;
            let meta = file_for_sync.metadata().map_err(|e| {
                TransferError::LocalIo(format!("failed to stat part file: {e}"))
            })?;
            Ok(meta.len())
        })
        .await
        .map_err(|e| TransferError::LocalIo(format!("sync task join error: {e}")))??;

        if actual_len != total_size {
            return Err(TransferError::TruncatedStream {
                expected: total_size,
                actual: actual_len,
            });
        }

        Ok(TransferStats {
            total_size,
            bytes_downloaded,
            total_chunks,
            chunks_fetched,
            chunks_skipped_already_written: skipped,
            retries: total_retries,
            elapsed: started.elapsed(),
        })
    }
}

#[allow(clippy::too_many_arguments)]
async fn fetch_and_write_chunk(
    transport: Arc<dyn Transport>,
    ledger: Arc<dyn ChunkLedger>,
    file: Arc<File>,
    file_budget: Arc<FileStreamBudget>,
    bandwidth_limiter: Option<Arc<BandwidthLimiter>>,
    remote_path: &str,
    chunk: ChunkRecord,
    config: &ChunkRunnerConfig,
) -> TransferResult<(u64, u32)> {
    let mut retries_used = 0u32;

    loop {
        let permit = file_budget.acquire().await?;

        let attempt = ledger.mark_in_flight(chunk.index).await?;
        let result = stream_chunk_with_coalescing(
            transport.as_ref(),
            Arc::clone(&file),
            bandwidth_limiter.as_deref(),
            remote_path,
            chunk.offset,
            chunk.length,
            config.write_coalesce_bytes,
        )
        .await;

        // Release concurrency slot before any backoff sleep.
        drop(permit);

        match result {
            Ok(()) => {
                ledger.mark_written(chunk.index).await?;
                return Ok((chunk.length, retries_used));
            }
            Err(err) => {
                let can_retry = err.is_transient() && retries_used < config.max_chunk_retries;
                ledger
                    .mark_failed(chunk.index, err.to_string(), !can_retry)
                    .await?;

                if !can_retry {
                    return Err(err);
                }

                retries_used += 1;
                let backoff = compute_backoff(
                    attempt,
                    config.base_backoff,
                    config.max_backoff,
                    err.retry_after(),
                );
                warn!(
                    chunk_index = chunk.index,
                    offset = chunk.offset,
                    attempt,
                    retry_in_ms = backoff.as_millis() as u64,
                    error = %err,
                    "transient chunk error; backing off before retry"
                );
                tokio::time::sleep(backoff).await;
            }
        }
    }
}

fn compute_backoff(
    attempt: u32,
    base: Duration,
    max: Duration,
    retry_after: Option<Duration>,
) -> Duration {
    if let Some(hint) = retry_after {
        return hint.min(max);
    }
    let exp = attempt.saturating_sub(1).min(10);
    let factor = 1u32.checked_shl(exp).unwrap_or(u32::MAX);
    base.saturating_mul(factor).min(max)
}

async fn stream_chunk_with_coalescing(
    transport: &dyn Transport,
    file: Arc<File>,
    bandwidth_limiter: Option<&BandwidthLimiter>,
    remote_path: &str,
    offset: u64,
    expected_len: u64,
    write_coalesce_bytes: usize,
) -> TransferResult<()> {
    let mut stream = transport.fetch_range(remote_path, offset, expected_len).await?;

    let flush_threshold = write_coalesce_bytes
        .max(64 * 1024)
        .min(expected_len.min(usize::MAX as u64) as usize);
    let mut buf = Vec::with_capacity(flush_threshold);
    let mut received: u64 = 0;
    let mut write_offset = offset;

    while let Some(item) = stream.next().await {
        let bytes = item?;
        if bytes.is_empty() {
            continue;
        }
        if let Some(limiter) = bandwidth_limiter {
            limiter.acquire(bytes.len()).await;
        }
        received = received.saturating_add(bytes.len() as u64);
        if received > expected_len {
            return Err(TransferError::Protocol(format!(
                "transport returned more bytes than requested for range [{offset}, +{}): got {received}",
                expected_len
            )));
        }

        buf.extend_from_slice(&bytes);
        if buf.len() >= flush_threshold {
            let to_write = std::mem::replace(&mut buf, Vec::with_capacity(flush_threshold));
            let write_len = to_write.len() as u64;
            let file_clone = Arc::clone(&file);
            let pos = write_offset;
            tokio::task::spawn_blocking(move || {
                file_clone.write_all_at(&to_write, pos).map_err(|e| {
                    TransferError::LocalIo(format!("pwrite failed at offset {pos}: {e}"))
                })
            })
            .await
            .map_err(|e| TransferError::LocalIo(format!("pwrite task join error: {e}")))??;
            write_offset += write_len;
        }
    }

    if received != expected_len {
        return Err(TransferError::TruncatedStream {
            expected: expected_len,
            actual: received,
        });
    }

    if !buf.is_empty() {
        let file_clone = Arc::clone(&file);
        let pos = write_offset;
        tokio::task::spawn_blocking(move || {
            file_clone.write_all_at(&buf, pos).map_err(|e| {
                TransferError::LocalIo(format!("pwrite failed at offset {pos}: {e}"))
            })
        })
        .await
        .map_err(|e| TransferError::LocalIo(format!("pwrite task join error: {e}")))??;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn plans_exact_non_overlapping_chunks() {
        let chunks = plan_chunks(25, 10).unwrap();
        assert_eq!(chunks.len(), 3);
        assert_eq!((chunks[0].offset, chunks[0].length), (0, 10));
        assert_eq!((chunks[1].offset, chunks[1].length), (10, 10));
        assert_eq!((chunks[2].offset, chunks[2].length), (20, 5));
        assert!(plan_chunks(0, 10).unwrap().is_empty());
        assert!(plan_chunks(10, 0).is_err());
    }

    #[tokio::test]
    async fn file_ledger_persists_and_resets_in_flight_on_reopen() {
        let dir = tempdir().unwrap();
        let ledger_path = dir.path().join("test.ledger.json");

        {
            let ledger = FileChunkLedger::open_or_create(&ledger_path, 30, 10).unwrap();
            ledger.mark_in_flight(0).await.unwrap();
            ledger.mark_written(0).await.unwrap();
            ledger.mark_in_flight(1).await.unwrap();
        }

        let reopened = FileChunkLedger::open_or_create(&ledger_path, 30, 10).unwrap();
        let reset = reopened.reset_in_flight().await.unwrap();
        assert_eq!(reset, 1);

        let chunks = reopened.chunks().await.unwrap();
        assert_eq!(chunks[0].state, ChunkState::Written);
        assert_eq!(chunks[1].state, ChunkState::Pending);
        assert_eq!(chunks[2].state, ChunkState::Pending);
    }
}
