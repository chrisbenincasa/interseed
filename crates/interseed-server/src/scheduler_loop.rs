use std::path::Path;
use std::time::Duration;

use interseed_core::{
    EventLevel, Item, ItemState, Profile, SchedulerStatus, Store, TransferError, TransferResult,
};
use interseed_postproc::{AutoExtractConfig, AutoExtractor, Committer};
use interseed_source::QueueRuleEngine;
use tokio::sync::watch;
use tracing::{debug, info, warn};

use crate::config::{build_source, build_transport, build_verifier};
use crate::pipeline::{PipelineConfig, PipelineRunSummary, SyncPipeline};
use crate::state::AppState;

/// Perform startup crash / VPN-drop recovery before starting the background loop.
pub async fn run_startup_recovery(store: &Store) -> TransferResult<()> {
    let reset_chunks = store.reset_all_in_flight_chunks().await?;
    let reset_items = store.reset_in_flight_items_on_startup().await?;
    if reset_chunks > 0 || reset_items > 0 {
        info!(
            reset_chunks,
            reset_items,
            "startup recovery normalized interrupted transfers back to pending/queued"
        );
        let _ = store
            .record_event(
                None,
                None,
                None,
                EventLevel::Info,
                "startup_recovery",
                &format!(
                    "Reset {reset_chunks} in-flight chunks and {reset_items} interrupted items"
                ),
                None,
            )
            .await;
    }
    Ok(())
}

/// Build a [`SyncPipeline`] for a specific [`Profile`] using current rules and global budgets.
pub async fn build_pipeline_for_profile(
    state: &AppState,
    profile: &Profile,
) -> TransferResult<SyncPipeline> {
    let transport = build_transport(profile)?;
    let source = build_source(profile, transport.clone())?;
    let verifier = build_verifier(profile)?;
    let rule_records = state.store().list_queue_rules(&profile.id).await?;
    let default_action = state.global_settings().default_rule_action;
    let rules = QueueRuleEngine::from_records(&rule_records, default_action)?;

    Ok(SyncPipeline::new(
        state.store().clone(),
        source,
        transport,
        verifier,
        rules,
        state.stream_budget(),
        state.bandwidth_limiter(),
        PipelineConfig::default(),
    ))
}

/// Run an immediate discovery + rule-routing scan for one profile.
pub async fn run_profile_scan(
    state: &AppState,
    profile: &Profile,
) -> TransferResult<PipelineRunSummary> {
    let pipeline = build_pipeline_for_profile(state, profile).await?;
    let summary = pipeline.poll_and_route(profile).await?;
    if summary.auto_queued > 0 {
        state.trigger_scheduler();
    }
    Ok(summary)
}

/// Spawn the background scheduler/poller loop driving all enabled profiles.
pub fn spawn_scheduler_loop(
    state: AppState,
    mut shutdown_rx: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let trigger = state.scan_trigger();
        info!("background scheduler loop started");

        loop {
            if *shutdown_rx.borrow() {
                break;
            }

            if state.scheduler_status() != SchedulerStatus::PausedManual {
                run_scheduler_cycle(&state).await;
            }

            let poll_secs = state.global_settings().poll_interval_secs.max(5);
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                () = trigger.notified() => {
                    debug!("scheduler woken by manual trigger");
                }
                () = tokio::time::sleep(Duration::from_secs(poll_secs)) => {}
            }
        }

        info!("background scheduler loop stopped cleanly");
    })
}

async fn run_scheduler_cycle(state: &AppState) {
    let profiles = match state.store().list_profiles().await {
        Ok(p) => p,
        Err(err) => {
            warn!(error = %err, "failed to load profiles in scheduler loop");
            return;
        }
    };

    let mut any_low_disk: Option<SchedulerStatus> = None;

    for profile in profiles.into_iter().filter(|p| p.enabled) {
        if state.scheduler_status() == SchedulerStatus::PausedManual {
            break;
        }

        let pipeline = match build_pipeline_for_profile(state, &profile).await {
            Ok(p) => p,
            Err(err) => {
                warn!(
                    profile_id = %profile.id,
                    profile_name = %profile.name,
                    error = %err,
                    "failed to initialize profile pipeline"
                );
                let _ = state
                    .store()
                    .record_event(
                        Some(&profile.id),
                        None,
                        None,
                        EventLevel::Error,
                        "profile_init_error",
                        &err.to_string(),
                        None,
                    )
                    .await;
                continue;
            }
        };

        if let Err(err) = pipeline.poll_and_route(&profile).await {
            warn!(
                profile_id = %profile.id,
                profile_name = %profile.name,
                error = %err,
                "profile discovery poll failed"
            );
            let _ = state
                .store()
                .record_event(
                    Some(&profile.id),
                    None,
                    None,
                    EventLevel::Warn,
                    "profile_poll_error",
                    &err.to_string(),
                    None,
                )
                .await;
        }

        match pipeline.process_queued(&profile).await {
            Ok((summary, status)) => {
                if summary.committed > 0 || summary.failed > 0 {
                    info!(
                        profile = %profile.name,
                        committed = summary.committed,
                        failed = summary.failed,
                        "profile processing pass finished"
                    );
                }
                if let SchedulerStatus::PausedLowDisk { .. } = status {
                    any_low_disk = Some(status);
                    state
                        .telemetry()
                        .emit_alert(format!("Low disk space on staging for {}", profile.name));
                }
            }
            Err(err) => {
                warn!(
                    profile_id = %profile.id,
                    profile_name = %profile.name,
                    error = %err,
                    "profile queue processing failed"
                );
            }
        }
    }

    if state.scheduler_status() != SchedulerStatus::PausedManual {
        if let Some(low_disk) = any_low_disk {
            state.set_scheduler_status(low_disk);
        } else {
            state.set_scheduler_status(SchedulerStatus::Running);
        }
    }
}

/// ADR-0005 recovery action: retry extraction on a `Failed` item whose files remain in staging,
/// then atomically commit to destination.
pub async fn retry_extract_item(
    store: &Store,
    profile: &Profile,
    item: &Item,
) -> TransferResult<Item> {
    let item_stage_dir = profile.staging_dir.join(&item.id);
    let item_payload_root = item_stage_dir.join(&item.name);
    if !item_payload_root.exists() {
        return Err(TransferError::NotFound(format!(
            "staged files not found at {} (use Force Re-sync instead)",
            item_payload_root.display()
        )));
    }

    store
        .transition_item_state(&item.id, ItemState::Extracting, None)
        .await?;

    let extractor = AutoExtractor::new(AutoExtractConfig {
        retention: profile.archive_policy,
        min_free_space_bytes: profile.min_free_space_bytes,
        ..AutoExtractConfig::default()
    });
    if item_payload_root.is_dir()
        && let Err(err) = extractor.extract_staging_tree(&item_payload_root).await
    {
        let _ = store
            .transition_item_state(&item.id, ItemState::Failed, Some(&err.to_string()))
            .await;
        return Err(err);
    }

    commit_staged_payload(store, profile, item, &item_stage_dir, &item_payload_root).await
}

/// ADR-0005 recovery action: skip extraction and atomically commit a `Failed` item's staged
/// payload as-is into `destination_dir`.
pub async fn commit_item_as_is(
    store: &Store,
    profile: &Profile,
    item: &Item,
) -> TransferResult<Item> {
    let item_stage_dir = profile.staging_dir.join(&item.id);
    let item_payload_root = item_stage_dir.join(&item.name);
    if !item_payload_root.exists() {
        return Err(TransferError::NotFound(format!(
            "staged files not found at {} (use Force Re-sync instead)",
            item_payload_root.display()
        )));
    }

    commit_staged_payload(store, profile, item, &item_stage_dir, &item_payload_root).await
}

async fn commit_staged_payload(
    store: &Store,
    profile: &Profile,
    item: &Item,
    item_stage_dir: &Path,
    item_payload_root: &Path,
) -> TransferResult<Item> {
    store
        .transition_item_state(&item.id, ItemState::Committing, None)
        .await?;

    let dest_root = item
        .destination_override
        .as_deref()
        .unwrap_or(profile.destination_dir.as_path());
    let relative_target = Path::new(&item.name);

    let committer = Committer::new();
    if let Err(err) = committer
        .commit_item(&item.id, item_payload_root, dest_root, relative_target)
        .await
    {
        let _ = store
            .transition_item_state(&item.id, ItemState::Failed, Some(&err.to_string()))
            .await;
        return Err(err);
    }

    let _ = std::fs::remove_dir_all(item_stage_dir);
    store
        .transition_item_state(&item.id, ItemState::Committed, None)
        .await
}
