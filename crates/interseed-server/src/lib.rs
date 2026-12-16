//! `interseed-server` — Axum HTTP/SSE API, embedded React UI, and background sync daemon.

pub mod api;
pub mod assets;
pub mod auth;
pub mod config;
pub mod pipeline;
pub mod scheduler_loop;
pub mod state;

pub use api::build_router;
pub use config::{GlobalSettings, REDACTED_SECRET, ServerCli};
pub use pipeline::{PipelineConfig, PipelineRunSummary, SyncPipeline};
pub use scheduler_loop::{run_startup_recovery, spawn_scheduler_loop};
pub use state::{AppState, TelemetrySnapshot};
