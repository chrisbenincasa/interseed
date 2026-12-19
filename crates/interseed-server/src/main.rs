use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::{Context, Result};
use clap::Parser;
use interseed_core::{SecretBox, Store};
use interseed_server::{
    AppState, ServerCli, build_router, run_startup_recovery, spawn_scheduler_loop,
};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tracing::info;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| {
                EnvFilter::new("info,interseed_server=debug,interseed_core=info")
            }),
        )
        .init();

    let cli = ServerCli::parse();
    std::fs::create_dir_all(&cli.data_dir)
        .with_context(|| format!("failed to create data_dir {}", cli.data_dir.display()))?;

    let keyfile_path = cli.data_dir.join("secret.key");
    let secret = Arc::new(
        SecretBox::from_env_or_keyfile("INTERSEED_SECRET_KEY", &keyfile_path)
            .context("failed to initialize SecretBox")?,
    );

    let db_path = cli.data_dir.join("interseed.db");
    let store = Store::open(&db_path, Some(secret))
        .await
        .with_context(|| format!("failed to open SQLite store at {}", db_path.display()))?;

    run_startup_recovery(&store)
        .await
        .context("startup recovery failed")?;

    let state = AppState::init(store)
        .await
        .context("failed to initialize AppState")?;

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let scheduler_handle = spawn_scheduler_loop(state.clone(), shutdown_rx);

    let app = build_router(state, cli.dev_cors);
    let addr: SocketAddr = format!("{}:{}", cli.host, cli.port)
        .parse()
        .with_context(|| format!("invalid bind address {}:{}", cli.host, cli.port))?;

    let listener = TcpListener::bind(addr)
        .await
        .with_context(|| format!("failed to bind {addr}"))?;

    info!(
        addr = %addr,
        data_dir = %cli.data_dir.display(),
        "interseed-server listening"
    );

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .context("HTTP server exited with error")?;

    info!("shutdown signal received; stopping background scheduler");
    let _ = shutdown_tx.send(true);
    let _ = scheduler_handle.await;
    info!("interseed-server stopped cleanly");
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
}
