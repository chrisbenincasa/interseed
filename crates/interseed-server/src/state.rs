use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use chrono::{DateTime, Utc};
use interseed_core::{
    BandwidthLimiter, ItemState, Profile, SchedulerStatus, Store, StreamBudget, TransferError,
    TransferResult, Transport,
};
use interseed_source::Source;
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, broadcast};

use crate::auth::AuthManager;
use crate::config::GlobalSettings;

pub const GLOBAL_SETTINGS_KEY: &str = "global_settings";

/// Live item summary pushed over SSE (`/api/v1/events`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveItemTelemetry {
    pub id: String,
    pub profile_id: String,
    pub name: String,
    pub state: ItemState,
    pub total_size: u64,
    pub bytes_downloaded: u64,
    pub priority: i32,
    pub error_message: Option<String>,
    pub updated_at: DateTime<Utc>,
}

/// Periodic or event-driven telemetry snapshot sent to SSE clients.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TelemetrySnapshot {
    pub timestamp: DateTime<Utc>,
    pub throughput_bytes_per_sec: u64,
    pub active_streams: usize,
    pub max_global_streams: usize,
    pub effective_bandwidth_limit_bytes_per_sec: u64,
    pub scheduler_status: SchedulerStatus,
    pub active_items: Vec<ActiveItemTelemetry>,
    pub queued_count: usize,
    pub failed_count: usize,
}

/// Real-time telemetry hub coordinating live throughput and SSE broadcasts.
pub struct TelemetryHub {
    throughput_bytes_per_sec: AtomicU64,
    alert_tx: broadcast::Sender<String>,
}

impl Default for TelemetryHub {
    fn default() -> Self {
        Self::new()
    }
}

impl TelemetryHub {
    pub fn new() -> Self {
        let (alert_tx, _) = broadcast::channel(128);
        Self {
            throughput_bytes_per_sec: AtomicU64::new(0),
            alert_tx,
        }
    }

    pub fn set_throughput(&self, bytes_per_sec: u64) {
        self.throughput_bytes_per_sec
            .store(bytes_per_sec, Ordering::Relaxed);
    }

    pub fn throughput_bytes_per_sec(&self) -> u64 {
        self.throughput_bytes_per_sec.load(Ordering::Relaxed)
    }

    pub fn emit_alert(&self, message: impl Into<String>) {
        let _ = self.alert_tx.send(message.into());
    }

    pub fn subscribe_alerts(&self) -> broadcast::Receiver<String> {
        self.alert_tx.subscribe()
    }
}

type CachedSource = (DateTime<Utc>, Arc<dyn Source>);

struct AppStateInner {
    store: Store,
    stream_budget: RwLock<Arc<StreamBudget>>,
    bandwidth_limiter: Arc<BandwidthLimiter>,
    scheduler_status: RwLock<SchedulerStatus>,
    global_settings: RwLock<GlobalSettings>,
    auth: Arc<AuthManager>,
    telemetry: Arc<TelemetryHub>,
    scan_trigger: Arc<Notify>,
    source_cache: RwLock<HashMap<String, CachedSource>>,
}

/// Shared application state injected into Axum routes and the background scheduler.
#[derive(Clone)]
pub struct AppState {
    inner: Arc<AppStateInner>,
}

impl AppState {
    /// Initialize [`AppState`] from an opened [`Store`], loading persisted settings,
    /// bandwidth schedules, and auth configuration.
    pub async fn init(store: Store) -> TransferResult<Self> {
        let global_settings = if let Some(raw) = store.get_setting(GLOBAL_SETTINGS_KEY).await? {
            serde_json::from_str::<GlobalSettings>(&raw).map_err(|e| {
                TransferError::Protocol(format!("invalid persisted global_settings: {e}"))
            })?
        } else {
            let defaults = GlobalSettings::default();
            let json = serde_json::to_string(&defaults)
                .map_err(|e| TransferError::Protocol(format!("serialize global_settings: {e}")))?;
            store.set_setting(GLOBAL_SETTINGS_KEY, &json).await?;
            defaults
        };

        let schedules = store.list_bandwidth_schedules().await?;
        let bandwidth_limiter = Arc::new(BandwidthLimiter::with_schedules(
            global_settings.default_bandwidth_limit_bytes_per_sec,
            schedules,
        ));
        let stream_budget = Arc::new(StreamBudget::new(global_settings.max_global_streams));
        let auth = Arc::new(AuthManager::load_or_init(&store).await?);

        Ok(Self {
            inner: Arc::new(AppStateInner {
                store,
                stream_budget: RwLock::new(stream_budget),
                bandwidth_limiter,
                scheduler_status: RwLock::new(SchedulerStatus::Running),
                global_settings: RwLock::new(global_settings),
                auth,
                telemetry: Arc::new(TelemetryHub::new()),
                scan_trigger: Arc::new(Notify::new()),
                source_cache: RwLock::new(HashMap::new()),
            }),
        })
    }

    /// Return a cached [`Source`] for `profile` (preserving stateful trackers like
    /// `DirectorySource`'s settle window across polls), rebuilding if the profile was updated.
    pub fn get_or_build_source(
        &self,
        profile: &Profile,
        transport: Arc<dyn Transport>,
    ) -> TransferResult<Arc<dyn Source>> {
        {
            let guard = self
                .inner
                .source_cache
                .read()
                .unwrap_or_else(|e| e.into_inner());
            if let Some((cached_updated_at, source)) = guard.get(&profile.id)
                && *cached_updated_at == profile.updated_at
            {
                return Ok(source.clone());
            }
        }

        let built = crate::config::build_source(profile, transport)?;
        let mut guard = self
            .inner
            .source_cache
            .write()
            .unwrap_or_else(|e| e.into_inner());
        guard.insert(profile.id.clone(), (profile.updated_at, built.clone()));
        Ok(built)
    }

    pub fn store(&self) -> &Store {
        &self.inner.store
    }

    pub fn stream_budget(&self) -> Arc<StreamBudget> {
        Arc::clone(
            &self
                .inner
                .stream_budget
                .read()
                .expect("stream_budget lock poisoned"),
        )
    }

    pub fn bandwidth_limiter(&self) -> Arc<BandwidthLimiter> {
        Arc::clone(&self.inner.bandwidth_limiter)
    }

    pub fn scheduler_status(&self) -> SchedulerStatus {
        *self
            .inner
            .scheduler_status
            .read()
            .expect("scheduler_status lock poisoned")
    }

    pub fn set_scheduler_status(&self, status: SchedulerStatus) {
        let mut guard = self
            .inner
            .scheduler_status
            .write()
            .expect("scheduler_status lock poisoned");
        *guard = status;
    }

    pub fn global_settings(&self) -> GlobalSettings {
        self.inner
            .global_settings
            .read()
            .expect("global_settings lock poisoned")
            .clone()
    }

    pub async fn update_global_settings(
        &self,
        settings: GlobalSettings,
    ) -> TransferResult<GlobalSettings> {
        let mut normalized = settings;
        normalized.max_global_streams = normalized.max_global_streams.clamp(1, 64);
        normalized.poll_interval_secs = normalized.poll_interval_secs.clamp(5, 86400);

        let json = serde_json::to_string(&normalized)
            .map_err(|e| TransferError::Protocol(format!("serialize global_settings: {e}")))?;
        self.inner
            .store
            .set_setting(GLOBAL_SETTINGS_KEY, &json)
            .await?;

        {
            let mut guard = self
                .inner
                .global_settings
                .write()
                .expect("global_settings lock poisoned");
            *guard = normalized.clone();
        }
        {
            let mut sb = self
                .inner
                .stream_budget
                .write()
                .expect("stream_budget lock poisoned");
            if sb.max_global_streams() != normalized.max_global_streams {
                *sb = Arc::new(StreamBudget::new(normalized.max_global_streams));
            }
        }
        self.inner
            .bandwidth_limiter
            .set_default_limit(normalized.default_bandwidth_limit_bytes_per_sec);

        Ok(normalized)
    }

    pub async fn reload_bandwidth_schedules(&self) -> TransferResult<()> {
        let schedules = self.inner.store.list_bandwidth_schedules().await?;
        self.inner.bandwidth_limiter.set_schedules(schedules);
        Ok(())
    }

    pub fn auth(&self) -> &Arc<AuthManager> {
        &self.inner.auth
    }

    pub fn telemetry(&self) -> &Arc<TelemetryHub> {
        &self.inner.telemetry
    }

    pub fn trigger_scheduler(&self) {
        self.inner.scan_trigger.notify_one();
    }

    pub fn scan_trigger(&self) -> Arc<Notify> {
        Arc::clone(&self.inner.scan_trigger)
    }

    /// Build a live telemetry snapshot from current in-memory metrics and SQLite state.
    pub async fn build_telemetry_snapshot(&self) -> TransferResult<TelemetrySnapshot> {
        let budget = self.stream_budget();
        let max_streams = budget.max_global_streams();
        let active_streams = max_streams.saturating_sub(budget.available_global_permits());
        let effective_limit = self.inner.bandwidth_limiter.effective_limit_at(Utc::now());

        let all_items = self.inner.store.list_items(None, None).await?;
        let mut active_items = Vec::new();
        let mut queued_count = 0usize;
        let mut failed_count = 0usize;

        for item in all_items {
            match item.state {
                ItemState::Downloading
                | ItemState::Verifying
                | ItemState::Extracting
                | ItemState::Committing
                | ItemState::Queued
                | ItemState::Paused => {
                    if item.state == ItemState::Queued {
                        queued_count += 1;
                    }
                    active_items.push(ActiveItemTelemetry {
                        id: item.id,
                        profile_id: item.profile_id,
                        name: item.name,
                        state: item.state,
                        total_size: item.total_size,
                        bytes_downloaded: item.bytes_downloaded,
                        priority: item.priority,
                        error_message: item.error_message,
                        updated_at: item.updated_at,
                    });
                }
                ItemState::Failed => {
                    failed_count += 1;
                }
                _ => {}
            }
        }

        Ok(TelemetrySnapshot {
            timestamp: Utc::now(),
            throughput_bytes_per_sec: self.inner.telemetry.throughput_bytes_per_sec(),
            active_streams,
            max_global_streams: max_streams,
            effective_bandwidth_limit_bytes_per_sec: effective_limit,
            scheduler_status: self.scheduler_status(),
            active_items,
            queued_count,
            failed_count,
        })
    }
}
