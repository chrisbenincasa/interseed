use std::path::{Path, PathBuf};
use std::sync::Arc;

use interseed_core::{
    BandwidthLimiter, ChunkLedger, ChunkRunner, ChunkRunnerConfig, EventLevel, FileTaskState, Item,
    ItemState, NewDiscoveredItem, NewFileTask, Profile, SchedulerStatus, Store, StreamBudget,
    TransferError, TransferResult, Transport,
};
use interseed_postproc::{
    AutoExtractConfig, AutoExtractor, Committer, DiskSpaceCheck, Verifier, VerifyOutcome,
    check_free_space, is_fuse_fs,
};
use interseed_source::{FileExcludeFilter, QueueRuleEngine, RuleAction, Source};
use tracing::{info, warn};

pub(crate) const DEFAULT_CHUNK_SIZE: u64 = 8 * 1024 * 1024;
pub(crate) const SMALL_FILE_THRESHOLD: u64 = 16 * 1024 * 1024;

/// Configuration for [`SyncPipeline`].
#[derive(Debug, Clone)]
pub struct PipelineConfig {
    /// Maximum verification mismatch retries per file before failing the item.
    pub max_verify_retries: u32,
    /// Base chunk runner configuration (chunk_size and max_streams may be overridden by Profile).
    pub chunk_runner: ChunkRunnerConfig,
}

impl Default for PipelineConfig {
    fn default() -> Self {
        Self {
            max_verify_retries: 2,
            chunk_runner: ChunkRunnerConfig::default(),
        }
    }
}

/// Summary returned by a single discovery + processing cycle.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PipelineRunSummary {
    pub discovered_new: usize,
    pub auto_queued: usize,
    pub ignored: usize,
    pub committed: usize,
    pub failed: usize,
    pub paused_low_disk: bool,
}

/// End-to-end MVP pipeline orchestrating discovery, rule evaluation, SQLite persistence,
/// chunked transfer, verification, staging auto-extraction, and atomic commit.
pub struct SyncPipeline {
    store: Store,
    source: Arc<dyn Source>,
    transport: Arc<dyn Transport>,
    verifier: Arc<dyn Verifier>,
    rules: QueueRuleEngine,
    stream_budget: Arc<StreamBudget>,
    bandwidth_limiter: Arc<BandwidthLimiter>,
    config: PipelineConfig,
}

impl SyncPipeline {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        store: Store,
        source: Arc<dyn Source>,
        transport: Arc<dyn Transport>,
        verifier: Arc<dyn Verifier>,
        rules: QueueRuleEngine,
        stream_budget: Arc<StreamBudget>,
        bandwidth_limiter: Arc<BandwidthLimiter>,
        config: PipelineConfig,
    ) -> Self {
        Self {
            store,
            source,
            transport,
            verifier,
            rules,
            stream_budget,
            bandwidth_limiter,
            config,
        }
    }

    /// Run one full discovery + rule-routing pass for `profile`, persisting each
    /// discovered item as soon as it arrives so the UI updates incrementally.
    pub async fn poll_and_route(&self, profile: &Profile) -> TransferResult<PipelineRunSummary> {
        let exclude_filter = FileExcludeFilter::new(&profile.file_excludes)?;
        let default_chunk_size = profile.chunk_size_bytes.unwrap_or(DEFAULT_CHUNK_SIZE);

        let (tx, mut rx) = tokio::sync::mpsc::channel(32);
        let source = self.source.clone();
        let producer = tokio::spawn(async move { source.discover_streaming(tx).await });

        let mut summary = PipelineRunSummary::default();

        while let Some(cand) = rx.recv().await {
            let filtered_files = exclude_filter.filter_files(&cand.files);
            let total_size: u64 = filtered_files.iter().map(|f| f.size).sum();

            let (item, inserted) = self
                .store
                .upsert_discovered_item(&NewDiscoveredItem {
                    profile_id: profile.id.clone(),
                    external_id: cand.external_id.clone(),
                    name: cand.name.clone(),
                    remote_root: cand.remote_root.clone(),
                    total_size,
                    metadata: cand.metadata.clone(),
                })
                .await?;

            if !inserted {
                // Already known (e.g. Committed, Ignored, or already Queued) — preserve state.
                continue;
            }
            summary.discovered_new += 1;

            let new_tasks: Vec<NewFileTask> = filtered_files
                .iter()
                .map(|f| {
                    let chunk_size = if f.size <= SMALL_FILE_THRESHOLD {
                        f.size.max(1)
                    } else {
                        default_chunk_size
                    };
                    NewFileTask {
                        relative_path: f.relative_path.clone(),
                        remote_path: f.remote_path.clone(),
                        size: f.size,
                        remote_mtime: f.modified_at,
                        remote_etag: f.etag.clone(),
                        chunk_size,
                    }
                })
                .collect();
            self.store.create_file_tasks(&item.id, &new_tasks).await?;

            let eval = self.rules.evaluate(&cand);
            match eval.action {
                RuleAction::AutoQueue {
                    priority,
                    destination_override,
                    auto_extract,
                } => {
                    self.store
                        .update_item_queue_options(
                            &item.id,
                            priority,
                            destination_override.as_deref(),
                            auto_extract,
                        )
                        .await?;
                    self.store
                        .transition_item_state(&item.id, ItemState::Queued, None)
                        .await?;
                    summary.auto_queued += 1;
                }
                RuleAction::Ignore => {
                    self.store
                        .transition_item_state(&item.id, ItemState::Ignored, None)
                        .await?;
                    summary.ignored += 1;
                }
                RuleAction::Manual => {}
            }
        }

        match producer.await {
            Ok(Ok(())) => Ok(summary),
            Ok(Err(err)) => Err(err),
            Err(join_err) => Err(TransferError::Protocol(format!(
                "discovery task failed: {join_err}"
            ))),
        }
    }

    /// Process all currently `Queued` items for `profile` sequentially.
    pub async fn process_queued(
        &self,
        profile: &Profile,
    ) -> TransferResult<(PipelineRunSummary, SchedulerStatus)> {
        let mut summary = PipelineRunSummary::default();

        // FUSE staging guard (ADR-0003).
        if profile.staging_dir.exists()
            && let Ok(true) = is_fuse_fs(&profile.staging_dir)
        {
            warn!(
                staging_dir = %profile.staging_dir.display(),
                "staging_dir is on a FUSE filesystem (e.g. mergerfs); native disk staging is strongly recommended"
            );
            let _ = self
                .store
                .record_event(
                    Some(&profile.id),
                    None,
                    None,
                    EventLevel::Warn,
                    "fuse_staging_warning",
                    "staging_dir sits on a FUSE mount",
                    None,
                )
                .await;
        }

        let queued = self
            .store
            .list_items(Some(&profile.id), Some(ItemState::Queued))
            .await?;

        for item in queued {
            // Disk-space pre-flight check before starting item download.
            std::fs::create_dir_all(&profile.staging_dir).map_err(|e| {
                TransferError::LocalIo(format!(
                    "failed to create staging_dir {}: {e}",
                    profile.staging_dir.display()
                ))
            })?;
            match check_free_space(
                &profile.staging_dir,
                item.total_size,
                profile.min_free_space_bytes,
            )? {
                DiskSpaceCheck::Sufficient { .. } => {}
                DiskSpaceCheck::Insufficient {
                    required_bytes,
                    available_bytes,
                    buffer_bytes,
                } => {
                    warn!(
                        item_id = %item.id,
                        required_bytes,
                        available_bytes,
                        buffer_bytes,
                        "insufficient staging disk space; entering PausedLowDisk"
                    );
                    summary.paused_low_disk = true;
                    return Ok((
                        summary,
                        SchedulerStatus::PausedLowDisk {
                            required_bytes,
                            available_bytes,
                            buffer_bytes,
                        },
                    ));
                }
            }

            match self.process_single_item(profile, &item).await {
                Ok(()) => summary.committed += 1,
                Err(err) => {
                    warn!(item_id = %item.id, error = %err, "item processing failed");
                    let _ = self
                        .store
                        .transition_item_state(&item.id, ItemState::Failed, Some(&err.to_string()))
                        .await;
                    summary.failed += 1;
                }
            }
        }

        Ok((summary, SchedulerStatus::Running))
    }

    /// Run one full poll + process cycle.
    pub async fn run_once(
        &self,
        profile: &Profile,
    ) -> TransferResult<(PipelineRunSummary, SchedulerStatus)> {
        let mut summary = self.poll_and_route(profile).await?;
        let (proc_summary, status) = self.process_queued(profile).await?;
        summary.committed = proc_summary.committed;
        summary.failed = proc_summary.failed;
        summary.paused_low_disk = proc_summary.paused_low_disk;
        Ok((summary, status))
    }

    async fn process_single_item(&self, profile: &Profile, item: &Item) -> TransferResult<()> {
        let item_stage_dir = profile.staging_dir.join(&item.id);
        let item_payload_root = item_stage_dir.join(&item.name);
        std::fs::create_dir_all(&item_stage_dir).map_err(|e| {
            TransferError::LocalIo(format!(
                "failed to create item staging dir {}: {e}",
                item_stage_dir.display()
            ))
        })?;

        let mut tasks = self.store.list_file_tasks(&item.id).await?;
        if tasks.is_empty() {
            // Re-populate tasks if this item was force-resynced.
            let discovered = self.source.discover().await?;
            if let Some(cand) = discovered
                .into_iter()
                .find(|d| d.external_id == item.external_id)
            {
                let exclude_filter = FileExcludeFilter::new(&profile.file_excludes)?;
                let filtered = exclude_filter.filter_files(&cand.files);
                let default_chunk_size = profile.chunk_size_bytes.unwrap_or(DEFAULT_CHUNK_SIZE);
                let new_tasks: Vec<NewFileTask> = filtered
                    .iter()
                    .map(|f| NewFileTask {
                        relative_path: f.relative_path.clone(),
                        remote_path: f.remote_path.clone(),
                        size: f.size,
                        remote_mtime: f.modified_at,
                        remote_etag: f.etag.clone(),
                        chunk_size: if f.size <= SMALL_FILE_THRESHOLD {
                            f.size.max(1)
                        } else {
                            default_chunk_size
                        },
                    })
                    .collect();
                tasks = self.store.create_file_tasks(&item.id, &new_tasks).await?;
            }
        }

        if tasks.is_empty() {
            return Err(TransferError::Protocol(format!(
                "item {} has no file tasks to download",
                item.id
            )));
        }

        let is_single_file = tasks.len() == 1 && tasks[0].relative_path == item.name;

        // 1. Downloading
        self.store
            .transition_item_state(&item.id, ItemState::Downloading, None)
            .await?;

        let mut runner_cfg = self.config.chunk_runner.clone();
        if let Some(max_s) = profile.max_streams_per_file {
            runner_cfg.max_streams = max_s as usize;
        }
        let runner = ChunkRunner::new(runner_cfg)
            .with_stream_budget(Arc::clone(&self.stream_budget))
            .with_bandwidth_limiter(Arc::clone(&self.bandwidth_limiter));

        let mut cumulative_bytes = 0u64;

        for task in &tasks {
            let final_staged_path = if is_single_file {
                item_payload_root.clone()
            } else {
                item_payload_root.join(&task.relative_path)
            };
            let part_path = part_file_path(&final_staged_path);

            let mut attempt = 0u32;
            loop {
                self.store
                    .update_file_task_state(&task.id, FileTaskState::Downloading, None)
                    .await?;

                let ledger = self
                    .store
                    .chunk_ledger(&task.id, task.size, task.chunk_size)
                    .await?;
                let stats = runner
                    .download_file(
                        Arc::clone(&self.transport),
                        &task.remote_path,
                        task.size,
                        &part_path,
                        Arc::new(ledger) as Arc<dyn ChunkLedger>,
                    )
                    .await?;

                // Rename .interseed.part -> staged file path before verification.
                std::fs::rename(&part_path, &final_staged_path).map_err(|e| {
                    TransferError::LocalIo(format!(
                        "failed to finalize staged part file {} -> {}: {e}",
                        part_path.display(),
                        final_staged_path.display()
                    ))
                })?;

                self.store
                    .update_file_task_state(&task.id, FileTaskState::Downloaded, None)
                    .await?;

                // 2. Verifying
                self.store
                    .transition_item_state(&item.id, ItemState::Verifying, None)
                    .await?;
                self.store
                    .update_file_task_state(&task.id, FileTaskState::Verifying, None)
                    .await?;

                match self.verifier.verify(task, &final_staged_path).await? {
                    VerifyOutcome::Passed { algorithm, digest } => {
                        self.store
                            .set_file_task_hashes(
                                &task.id,
                                &algorithm,
                                digest.as_deref(),
                                digest.as_deref(),
                            )
                            .await?;
                        self.store
                            .update_file_task_state(&task.id, FileTaskState::Verified, None)
                            .await?;
                        cumulative_bytes += stats.total_size;
                        self.store
                            .update_item_progress(&item.id, cumulative_bytes)
                            .await?;
                        break;
                    }
                    VerifyOutcome::Skipped { .. } => {
                        self.store
                            .update_file_task_state(&task.id, FileTaskState::Verified, None)
                            .await?;
                        cumulative_bytes += stats.total_size;
                        self.store
                            .update_item_progress(&item.id, cumulative_bytes)
                            .await?;
                        break;
                    }
                    VerifyOutcome::Failed { reason, retryable } => {
                        attempt += 1;
                        let _ = std::fs::remove_file(&final_staged_path);
                        let _ = std::fs::remove_file(&part_path);
                        if retryable && attempt <= self.config.max_verify_retries {
                            warn!(
                                file_task_id = %task.id,
                                attempt,
                                reason = %reason,
                                "verification failed; resetting chunks and retrying"
                            );
                            self.store.reset_file_task_for_retry(&task.id).await?;
                            self.store
                                .transition_item_state(&item.id, ItemState::Downloading, None)
                                .await?;
                            continue;
                        }
                        self.store
                            .update_file_task_state(&task.id, FileTaskState::Failed, Some(&reason))
                            .await?;
                        return Err(TransferError::Protocol(format!(
                            "verification failed for {}: {reason}",
                            task.relative_path
                        )));
                    }
                }
            }
        }

        // 3. Extracting (optional, staging-first)
        let should_extract = item.auto_extract_override.unwrap_or(profile.auto_extract);
        if should_extract && item_payload_root.is_dir() {
            self.store
                .transition_item_state(&item.id, ItemState::Extracting, None)
                .await?;
            let extractor = AutoExtractor::new(AutoExtractConfig {
                retention: profile.archive_policy,
                min_free_space_bytes: profile.min_free_space_bytes,
                ..AutoExtractConfig::default()
            });
            let report = extractor.extract_staging_tree(&item_payload_root).await?;
            if report.archives_extracted > 0 {
                info!(
                    item_id = %item.id,
                    archives = report.archives_extracted,
                    files = report.files_extracted,
                    discarded = report.archives_discarded,
                    "extracted archives in staging"
                );
            }
        }

        // 4. Committing (atomic same-FS or cross-FS sequential copy + rename)
        self.store
            .transition_item_state(&item.id, ItemState::Committing, None)
            .await?;

        let dest_root = item
            .destination_override
            .as_deref()
            .unwrap_or(profile.destination_dir.as_path());
        let relative_target = Path::new(&item.name);

        let committer = Committer::new();
        let outcome = committer
            .commit_item(&item.id, &item_payload_root, dest_root, relative_target)
            .await?;
        // Best-effort cleanup of empty per-item staging dir.
        let _ = std::fs::remove_dir_all(&item_stage_dir);

        // 5. Committed + post-commit source callback
        let committed_item = self
            .store
            .transition_item_state(&item.id, ItemState::Committed, None)
            .await?;
        info!(
            item_id = %committed_item.id,
            final_path = %outcome.final_path.display(),
            mode = ?outcome.mode,
            "item committed atomically"
        );

        if let Err(err) = self.source.on_committed(&committed_item).await {
            warn!(
                item_id = %committed_item.id,
                error = %err,
                "source on_committed callback failed (item remains Committed)"
            );
        }

        Ok(())
    }
}

fn part_file_path(final_path: &Path) -> PathBuf {
    let mut os = final_path.as_os_str().to_os_string();
    os.push(".interseed.part");
    PathBuf::from(os)
}
