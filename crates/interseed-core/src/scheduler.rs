use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Datelike, Timelike, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore};

use crate::error::{TransferError, TransferResult};
use crate::model::BandwidthSchedule;

/// Default hard ceiling on concurrent HTTP/SFTP range streams across all profiles and files.
pub const DEFAULT_MAX_GLOBAL_STREAMS: usize = 8;

/// Default hard ceiling on concurrent range streams for a single file.
pub const DEFAULT_MAX_STREAMS_PER_FILE: usize = 6;

/// Default burst window used by [`BandwidthLimiter`] token buckets (250 ms).
const DEFAULT_BURST_WINDOW: Duration = Duration::from_millis(250);

/// Global scheduler runtime status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SchedulerStatus {
    #[default]
    Running,
    PausedManual,
    PausedLowDisk {
        required_bytes: u64,
        available_bytes: u64,
        buffer_bytes: u64,
    },
}

impl SchedulerStatus {
    pub fn is_running(&self) -> bool {
        matches!(self, Self::Running)
    }

    pub fn is_paused(&self) -> bool {
        !self.is_running()
    }
}

/// RAII guard holding both a per-file stream permit and a global stream permit.
///
/// Both permits are released automatically when this guard is dropped.
#[derive(Debug)]
pub struct StreamPermit {
    _global: OwnedSemaphorePermit,
    _file: OwnedSemaphorePermit,
}

/// Global concurrency budget enforcing a hard ceiling on total active streams
/// across all profiles and files.
#[derive(Debug)]
pub struct StreamBudget {
    max_global_streams: usize,
    global: Arc<Semaphore>,
}

impl Default for StreamBudget {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_GLOBAL_STREAMS)
    }
}

impl StreamBudget {
    /// Create a global stream budget with at least 1 permit.
    pub fn new(max_global_streams: usize) -> Self {
        let max_global_streams = max_global_streams.max(1);
        Self {
            max_global_streams,
            global: Arc::new(Semaphore::new(max_global_streams)),
        }
    }

    /// Configured global stream ceiling.
    pub fn max_global_streams(&self) -> usize {
        self.max_global_streams
    }

    /// Number of currently unallocated global stream permits.
    pub fn available_global_permits(&self) -> usize {
        self.global.available_permits()
    }

    /// Derive a per-file stream budget bound to this global ceiling.
    pub fn for_file(self: &Arc<Self>, max_streams_per_file: usize) -> FileStreamBudget {
        FileStreamBudget::new(Arc::clone(self), max_streams_per_file)
    }
}

/// Per-file concurrency budget paired with a shared [`StreamBudget`].
///
/// Permits are always acquired in a strict, deadlock-free order:
/// 1. Per-file semaphore permit
/// 2. Global semaphore permit
///
/// Acquiring the per-file permit first prevents a single file with many pending
/// chunks from occupying global permits while waiting on its own per-file cap.
#[derive(Debug, Clone)]
pub struct FileStreamBudget {
    global: Arc<StreamBudget>,
    max_streams_per_file: usize,
    per_file: Arc<Semaphore>,
}

impl FileStreamBudget {
    /// Create a per-file budget backed by `global`, capped at `max_streams_per_file` (at least 1).
    pub fn new(global: Arc<StreamBudget>, max_streams_per_file: usize) -> Self {
        let max_streams_per_file = max_streams_per_file.max(1);
        Self {
            global,
            max_streams_per_file,
            per_file: Arc::new(Semaphore::new(max_streams_per_file)),
        }
    }

    /// Create a per-file budget with [`DEFAULT_MAX_STREAMS_PER_FILE`].
    pub fn with_default_limit(global: Arc<StreamBudget>) -> Self {
        Self::new(global, DEFAULT_MAX_STREAMS_PER_FILE)
    }

    /// Configured per-file stream ceiling.
    pub fn max_streams_per_file(&self) -> usize {
        self.max_streams_per_file
    }

    /// Number of currently available permits for this file.
    pub fn available_file_permits(&self) -> usize {
        self.per_file.available_permits()
    }

    /// Number of currently available global permits.
    pub fn available_global_permits(&self) -> usize {
        self.global.available_global_permits()
    }

    /// Acquire both a per-file permit and a global permit in deadlock-free order.
    pub async fn acquire(&self) -> TransferResult<StreamPermit> {
        let file_permit = Arc::clone(&self.per_file)
            .acquire_owned()
            .await
            .map_err(|_| TransferError::LocalIo("per-file stream semaphore closed".into()))?;

        let global_permit = Arc::clone(&self.global.global)
            .acquire_owned()
            .await
            .map_err(|_| TransferError::LocalIo("global stream semaphore closed".into()))?;

        Ok(StreamPermit {
            _global: global_permit,
            _file: file_permit,
        })
    }
}

#[derive(Debug)]
struct LimiterState {
    default_limit_bytes_per_sec: u64,
    schedules: Vec<BandwidthSchedule>,
    burst_window: Duration,
    tokens: f64,
    last_refill: Instant,
}

impl LimiterState {
    fn effective_limit_at(&self, at: DateTime<Utc>) -> u64 {
        let mut matched_any = false;
        let mut tightest_nonzero: Option<u64> = None;

        for schedule in &self.schedules {
            if schedule_matches(schedule, at) {
                matched_any = true;
                if schedule.max_bytes_per_sec > 0 {
                    tightest_nonzero = Some(match tightest_nonzero {
                        Some(current) => current.min(schedule.max_bytes_per_sec),
                        None => schedule.max_bytes_per_sec,
                    });
                }
            }
        }

        if !matched_any {
            self.default_limit_bytes_per_sec
        } else {
            tightest_nonzero.unwrap_or(0)
        }
    }

    fn burst_for_rate(&self, rate_bytes_per_sec: u64) -> f64 {
        (rate_bytes_per_sec as f64 * self.burst_window.as_secs_f64()).max(1.0)
    }
}

/// Async token-bucket bandwidth limiter with dynamic time-of-day schedules.
///
/// A rate of `0` bytes/sec means unlimited.
#[derive(Debug)]
pub struct BandwidthLimiter {
    state: Mutex<LimiterState>,
    notify: Notify,
}

impl Default for BandwidthLimiter {
    fn default() -> Self {
        Self::new(0)
    }
}

impl BandwidthLimiter {
    /// Create a bandwidth limiter with a default limit in bytes/sec (`0` = unlimited).
    pub fn new(default_limit_bytes_per_sec: u64) -> Self {
        Self {
            state: Mutex::new(LimiterState {
                default_limit_bytes_per_sec,
                schedules: Vec::new(),
                burst_window: DEFAULT_BURST_WINDOW,
                tokens: 0.0,
                last_refill: Instant::now(),
            }),
            notify: Notify::new(),
        }
    }

    /// Create a bandwidth limiter with both a default limit and initial schedules.
    pub fn with_schedules(
        default_limit_bytes_per_sec: u64,
        schedules: Vec<BandwidthSchedule>,
    ) -> Self {
        let limiter = Self::new(default_limit_bytes_per_sec);
        limiter.set_schedules(schedules);
        limiter
    }

    /// Dynamically update the fallback bandwidth limit (`0` = unlimited).
    pub fn set_default_limit(&self, bytes_per_sec: u64) {
        if let Ok(mut guard) = self.state.lock() {
            guard.default_limit_bytes_per_sec = bytes_per_sec;
            if bytes_per_sec > 0 {
                let burst = guard.burst_for_rate(bytes_per_sec);
                guard.tokens = guard.tokens.min(burst);
            }
        }
        self.notify.notify_waiters();
    }

    /// Dynamically replace active time-of-day [`BandwidthSchedule`] entries.
    pub fn set_schedules(&self, schedules: Vec<BandwidthSchedule>) {
        if let Ok(mut guard) = self.state.lock() {
            guard.schedules = schedules;
        }
        self.notify.notify_waiters();
    }

    /// Evaluate the effective rate limit (bytes/sec, `0` = unlimited) at `at`.
    pub fn effective_limit_at(&self, at: DateTime<Utc>) -> u64 {
        match self.state.lock() {
            Ok(guard) => guard.effective_limit_at(at),
            Err(_) => 0,
        }
    }

    /// Return the configured fallback default limit (`0` = unlimited).
    pub fn default_limit(&self) -> u64 {
        match self.state.lock() {
            Ok(guard) => guard.default_limit_bytes_per_sec,
            Err(_) => 0,
        }
    }

    /// Return the active matching [`BandwidthSchedule`] at `at` (choosing the tightest
    /// non-zero schedule if multiple overlap), if any.
    pub fn active_schedule_at(&self, at: DateTime<Utc>) -> Option<BandwidthSchedule> {
        let guard = self.state.lock().ok()?;
        let mut matched: Option<BandwidthSchedule> = None;
        for schedule in &guard.schedules {
            if schedule_matches(schedule, at) {
                matched = match matched {
                    None => Some(schedule.clone()),
                    Some(cur) => {
                        if schedule.max_bytes_per_sec > 0
                            && (cur.max_bytes_per_sec == 0
                                || schedule.max_bytes_per_sec < cur.max_bytes_per_sec)
                        {
                            Some(schedule.clone())
                        } else {
                            Some(cur)
                        }
                    }
                };
            }
        }
        matched
    }

    /// Wait until `bytes` of bandwidth budget are available.
    ///
    /// Large requests (`bytes > burst`) are automatically chunked so callers
    /// never deadlock regardless of the configured rate or burst size.
    pub async fn acquire(&self, bytes: usize) {
        if bytes == 0 {
            return;
        }

        let mut remaining = bytes;
        while remaining > 0 {
            let sleep_dur = {
                let mut guard = match self.state.lock() {
                    Ok(g) => g,
                    Err(_) => return,
                };

                let rate = guard.effective_limit_at(Utc::now());
                if rate == 0 {
                    return;
                }

                let now = Instant::now();
                let elapsed = now.saturating_duration_since(guard.last_refill);
                let burst = guard.burst_for_rate(rate);
                guard.tokens = (guard.tokens + elapsed.as_secs_f64() * rate as f64).min(burst);
                guard.last_refill = now;

                let max_step = (burst.floor().max(1.0) as u64).min(usize::MAX as u64) as usize;
                let want = remaining.min(max_step);

                if guard.tokens >= want as f64 {
                    guard.tokens -= want as f64;
                    remaining -= want;
                    None
                } else {
                    if guard.tokens >= 1.0 {
                        let avail = ((guard.tokens.floor() as u64).min(usize::MAX as u64) as usize)
                            .min(remaining);
                        guard.tokens -= avail as f64;
                        remaining -= avail;
                        if remaining == 0 {
                            return;
                        }
                    }

                    let next_want = remaining.min(max_step);
                    let deficit = (next_want as f64 - guard.tokens).max(0.0);
                    let wait_secs = deficit / rate as f64;
                    Some(Duration::from_secs_f64(wait_secs).max(Duration::from_millis(1)))
                }
            };

            if let Some(dur) = sleep_dur {
                tokio::select! {
                    () = tokio::time::sleep(dur) => {}
                    () = self.notify.notified() => {}
                }
            }
        }
    }
}

/// Evaluate whether `schedule` is active at `at` (UTC).
///
/// - `days_of_week_mask` uses bit 0 = Monday .. bit 6 = Sunday (`0x7F` = every day).
/// - `start_minute` / `end_minute` are minutes since midnight (`0..=1440`).
/// - When `start_minute > end_minute`, the window wraps overnight (e.g. `22:00..06:00`),
///   matching `minute >= start_minute` on masked days and `minute < end_minute` on the
///   following day.
pub fn schedule_matches(schedule: &BandwidthSchedule, at: DateTime<Utc>) -> bool {
    if !schedule.enabled || schedule.days_of_week_mask == 0 {
        return false;
    }

    let start = schedule.start_minute.min(1440);
    let end = schedule.end_minute.min(1440);
    if start == end {
        return false;
    }

    let today_bit = at.weekday().num_days_from_monday() as u8; // 0 = Mon .. 6 = Sun
    let minute = (at.hour() * 60 + at.minute()) as u16;

    if start < end {
        let day_active = (schedule.days_of_week_mask & (1u8 << today_bit)) != 0;
        day_active && minute >= start && minute < end
    } else {
        // Overnight wrap-around window: [start, 1440) on today OR [0, end) when yesterday matched.
        let today_active = (schedule.days_of_week_mask & (1u8 << today_bit)) != 0;
        let prev_day_bit = (today_bit + 6) % 7;
        let yesterday_active = (schedule.days_of_week_mask & (1u8 << prev_day_bit)) != 0;
        (today_active && minute >= start) || (yesterday_active && minute < end)
    }
}

/// Result of recording a transient error in [`AdaptiveBackoff`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackoffDecision {
    pub delay: Duration,
    pub recommended_streams: usize,
    pub streak: u32,
}

/// Tracks transient error streaks (honoring `Retry-After` on `429`/`503`),
/// computes capped exponential backoff, and recommends stream step-down
/// with additive recovery on success.
#[derive(Debug, Clone)]
pub struct AdaptiveBackoff {
    base_backoff: Duration,
    max_backoff: Duration,
    min_streams: usize,
    max_streams: usize,
    current_streams: usize,
    error_streak: u32,
}

impl Default for AdaptiveBackoff {
    fn default() -> Self {
        Self::new(
            Duration::from_secs(5),
            Duration::from_secs(60),
            DEFAULT_MAX_STREAMS_PER_FILE,
        )
    }
}

impl AdaptiveBackoff {
    /// Create a new adaptive backoff tracker.
    pub fn new(base_backoff: Duration, max_backoff: Duration, max_streams: usize) -> Self {
        let max_streams = max_streams.max(1);
        let max_backoff = max_backoff.max(base_backoff);
        Self {
            base_backoff,
            max_backoff,
            min_streams: 1,
            max_streams,
            current_streams: max_streams,
            error_streak: 0,
        }
    }

    /// Current consecutive transient error streak.
    pub fn streak(&self) -> u32 {
        self.error_streak
    }

    /// Current recommended concurrent stream count.
    pub fn recommended_streams(&self) -> usize {
        self.current_streams
    }

    /// Reset error streak and restore recommended streams to `max_streams`.
    pub fn reset(&mut self) {
        self.error_streak = 0;
        self.current_streams = self.max_streams;
    }

    /// Record a successful operation: clears the error streak and gradually
    /// steps recommended streams back up toward `max_streams`.
    pub fn record_success(&mut self) {
        self.error_streak = 0;
        if self.current_streams < self.max_streams {
            self.current_streams += 1;
        }
    }

    /// Record a transient error with an optional server `Retry-After` hint,
    /// returning the capped delay and stepped-down stream recommendation.
    pub fn record_transient_error(&mut self, retry_after: Option<Duration>) -> BackoffDecision {
        self.error_streak = self.error_streak.saturating_add(1);
        self.current_streams = (self.current_streams / 2).max(self.min_streams);

        let delay = if let Some(hint) = retry_after {
            hint.min(self.max_backoff)
        } else {
            let exp = self.error_streak.saturating_sub(1).min(10);
            let factor = 1u32.checked_shl(exp).unwrap_or(u32::MAX);
            self.base_backoff
                .saturating_mul(factor)
                .min(self.max_backoff)
        };

        BackoffDecision {
            delay,
            recommended_streams: self.current_streams,
            streak: self.error_streak,
        }
    }

    /// Record a [`TransferError`], extracting any embedded `Retry-After` hint
    /// (with an optional override for `503 Service Unavailable` headers).
    pub fn record_error(
        &mut self,
        err: &TransferError,
        retry_after_override: Option<Duration>,
    ) -> BackoffDecision {
        let hint = retry_after_override.or_else(|| err.retry_after());
        self.record_transient_error(hint)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use chrono::TimeZone;

    use super::*;

    fn utc(year: i32, month: u32, day: u32, hour: u32, min: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(year, month, day, hour, min, 0)
            .single()
            .unwrap()
    }

    fn make_schedule(
        id: &str,
        days_of_week_mask: u8,
        start_minute: u16,
        end_minute: u16,
        max_bytes_per_sec: u64,
        enabled: bool,
    ) -> BandwidthSchedule {
        BandwidthSchedule {
            id: id.to_string(),
            name: id.to_string(),
            days_of_week_mask,
            start_minute,
            end_minute,
            max_bytes_per_sec,
            enabled,
        }
    }

    #[tokio::test]
    async fn two_level_semaphore_enforces_global_ceiling_across_files() {
        let global = Arc::new(StreamBudget::new(4));
        let file_a = Arc::new(global.for_file(3));
        let file_b = Arc::new(global.for_file(3));

        let active_global = Arc::new(AtomicUsize::new(0));
        let peak_global = Arc::new(AtomicUsize::new(0));
        let active_a = Arc::new(AtomicUsize::new(0));
        let peak_a = Arc::new(AtomicUsize::new(0));
        let active_b = Arc::new(AtomicUsize::new(0));
        let peak_b = Arc::new(AtomicUsize::new(0));

        let mut handles = Vec::new();
        for i in 0..12 {
            let (budget, active_file, peak_file) = if i % 2 == 0 {
                (
                    Arc::clone(&file_a),
                    Arc::clone(&active_a),
                    Arc::clone(&peak_a),
                )
            } else {
                (
                    Arc::clone(&file_b),
                    Arc::clone(&active_b),
                    Arc::clone(&peak_b),
                )
            };
            let active_global = Arc::clone(&active_global);
            let peak_global = Arc::clone(&peak_global);

            handles.push(tokio::spawn(async move {
                let _permit = budget.acquire().await.unwrap();
                let cur_g = active_global.fetch_add(1, Ordering::SeqCst) + 1;
                peak_global.fetch_max(cur_g, Ordering::SeqCst);
                let cur_f = active_file.fetch_add(1, Ordering::SeqCst) + 1;
                peak_file.fetch_max(cur_f, Ordering::SeqCst);

                tokio::time::sleep(Duration::from_millis(20)).await;

                active_file.fetch_sub(1, Ordering::SeqCst);
                active_global.fetch_sub(1, Ordering::SeqCst);
            }));
        }

        for h in handles {
            h.await.unwrap();
        }

        assert!(peak_global.load(Ordering::SeqCst) <= 4);
        assert!(peak_a.load(Ordering::SeqCst) <= 3);
        assert!(peak_b.load(Ordering::SeqCst) <= 3);
        assert_eq!(global.available_global_permits(), 4);
        assert_eq!(file_a.available_file_permits(), 3);
        assert_eq!(file_b.available_file_permits(), 3);
    }

    #[test]
    fn schedule_matching_handles_day_mask_normal_overnight_and_disabled() {
        // 2026-01-05 is a Monday (bit 0).
        let mon_10_00 = utc(2026, 1, 5, 10, 0);
        let tue_10_00 = utc(2026, 1, 6, 10, 0);
        let mon_23_00 = utc(2026, 1, 5, 23, 0);
        let tue_02_00 = utc(2026, 1, 6, 2, 0);
        let tue_07_00 = utc(2026, 1, 6, 7, 0);
        let mon_02_00 = utc(2026, 1, 5, 2, 0);
        // 2026-01-04 is a Sunday (bit 6).
        let sun_23_30 = utc(2026, 1, 4, 23, 30);

        // Normal daytime window on Monday only: 09:00..17:00
        let mon_day = make_schedule("mon-day", 1 << 0, 9 * 60, 17 * 60, 1_000_000, true);
        assert!(schedule_matches(&mon_day, mon_10_00));
        assert!(!schedule_matches(&mon_day, tue_10_00));
        assert!(!schedule_matches(&mon_day, mon_23_00));

        // Disabled schedule never matches
        let disabled = make_schedule("disabled", 0x7F, 0, 1440, 500_000, false);
        assert!(!schedule_matches(&disabled, mon_10_00));

        // Overnight wrap-around on Monday only: 22:00..06:00 (Mon 22:00 -> Tue 06:00)
        let mon_night = make_schedule("mon-night", 1 << 0, 22 * 60, 6 * 60, 5_000_000, true);
        assert!(schedule_matches(&mon_night, mon_23_00));
        assert!(schedule_matches(&mon_night, tue_02_00));
        assert!(!schedule_matches(&mon_night, tue_07_00));
        assert!(!schedule_matches(&mon_night, mon_02_00));

        // Sunday night wrapping into Monday early morning
        let sun_night = make_schedule("sun-night", 1 << 6, 22 * 60, 6 * 60, 2_000_000, true);
        assert!(schedule_matches(&sun_night, sun_23_30));
        assert!(schedule_matches(&sun_night, mon_02_00));
        assert!(!schedule_matches(&sun_night, tue_02_00));

        // BandwidthLimiter effective_limit_at combines default + schedules
        let limiter =
            BandwidthLimiter::with_schedules(10_000_000, vec![mon_day, disabled, mon_night]);
        assert_eq!(limiter.effective_limit_at(mon_10_00), 1_000_000);
        assert_eq!(limiter.effective_limit_at(tue_10_00), 10_000_000);
        assert_eq!(limiter.effective_limit_at(tue_02_00), 5_000_000);
    }

    #[tokio::test]
    async fn bandwidth_limiter_throttles_and_chunks_requests_larger_than_burst() {
        // 40 KB/s => 250ms burst is 10 KB. Requesting 20 KB exceeds burst and must take ~500ms.
        let limiter = BandwidthLimiter::new(40_000);
        let started = Instant::now();
        limiter.acquire(20_000).await;
        let elapsed = started.elapsed();

        assert!(
            elapsed >= Duration::from_millis(400),
            "expected >= 400ms throttling, got {elapsed:?}"
        );

        // Switching to unlimited (0) should return immediately.
        limiter.set_default_limit(0);
        let unlimited_start = Instant::now();
        limiter.acquire(10_000_000).await;
        assert!(unlimited_start.elapsed() < Duration::from_millis(50));
    }

    #[test]
    fn adaptive_backoff_honors_retry_after_caps_delay_and_steps_down_streams() {
        let mut backoff = AdaptiveBackoff::new(Duration::from_secs(5), Duration::from_secs(60), 6);
        assert_eq!(backoff.recommended_streams(), 6);
        assert_eq!(backoff.streak(), 0);

        // 1st transient error without Retry-After: 5s, streams 6 -> 3
        let d1 = backoff.record_transient_error(None);
        assert_eq!(d1.delay, Duration::from_secs(5));
        assert_eq!(d1.recommended_streams, 3);
        assert_eq!(d1.streak, 1);

        // 2nd transient error with 429 Retry-After: 25s honored, streams 3 -> 1
        let err_429 = TransferError::RateLimited {
            retry_after: Some(Duration::from_secs(25)),
        };
        let d2 = backoff.record_error(&err_429, None);
        assert_eq!(d2.delay, Duration::from_secs(25));
        assert_eq!(d2.recommended_streams, 1);
        assert_eq!(d2.streak, 2);

        // 3rd transient error with 503 Retry-After exceeding max_backoff: capped at 60s
        let err_503 = TransferError::ServerUnavailable {
            status: 503,
            message: "overloaded".into(),
        };
        let d3 = backoff.record_error(&err_503, Some(Duration::from_secs(180)));
        assert_eq!(d3.delay, Duration::from_secs(60));
        assert_eq!(d3.recommended_streams, 1);
        assert_eq!(d3.streak, 3);

        // Further exponential errors stay capped at 60s
        for _ in 0..5 {
            let d = backoff.record_transient_error(None);
            assert!(d.delay <= Duration::from_secs(60));
            assert_eq!(d.recommended_streams, 1);
        }

        // Success clears streak and steps streams back up additively
        backoff.record_success();
        assert_eq!(backoff.streak(), 0);
        assert_eq!(backoff.recommended_streams(), 2);
        backoff.record_success();
        assert_eq!(backoff.recommended_streams(), 3);
    }
}
