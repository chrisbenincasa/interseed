mod smoke;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand, ValueEnum};
use comfy_table::{Cell, Color, ContentArrangement, Table, presets::UTF8_FULL};
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

use interseed_core::{
    ChunkRunner, ChunkRunnerConfig, FileChunkLedger, HashAlgorithm, MemoryChunkLedger, Transport,
    hash_file_sequential,
};
use interseed_transport::{
    HostKeyPolicy, HttpVersionMode, RemoteSshHasher, SftpConfig, SftpTransport, SshAuth, SshConfig,
    SshSessionPool, WebDavAuth, WebDavConfig, WebDavTransport,
};

#[derive(Debug, Parser)]
#[command(
    name = "interseed-bench",
    version,
    about = "Phase 0 Ultra.cc transport benchmark & integrity verifier for interseed"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Probe WebDAV and/or SFTP connectivity, auth, 206 Range support, and remote SSH hasher.
    Probe(ProbeArgs),

    /// Run a single WebDAV multi-range benchmark pull with post-write disk readback verification.
    Webdav(WebDavBenchArgs),

    /// Run a single native pipelined SFTP benchmark pull with post-write disk readback verification.
    Sftp(SftpBenchArgs),

    /// Run a full benchmark matrix (WebDAV HTTP/1.1 vs HTTP/2 x streams x chunk sizes + SFTP).
    Sweep(SweepArgs),

    /// Run strictly read-only Phase 1 smoke tests (local tools/FUSE, qBittorrent discovery + path stat, optional local temp pull).
    Smoke(smoke::SmokeArgs),
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum CliHttpVersion {
    Auto,
    Http1,
    Http2,
}

impl From<CliHttpVersion> for HttpVersionMode {
    fn from(v: CliHttpVersion) -> Self {
        match v {
            CliHttpVersion::Auto => HttpVersionMode::Auto,
            CliHttpVersion::Http1 => HttpVersionMode::Http1Only,
            CliHttpVersion::Http2 => HttpVersionMode::Http2Adaptive,
        }
    }
}

impl CliHttpVersion {
    fn label(&self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Http1 => "http1",
            Self::Http2 => "http2",
        }
    }
}

#[derive(Debug, Clone, Args)]
pub(crate) struct WebDavConnArgs {
    #[arg(long, env = "INTERSEED_WEBDAV_URL")]
    webdav_url: Option<String>,

    #[arg(long, env = "INTERSEED_WEBDAV_USER")]
    webdav_user: Option<String>,

    #[arg(long, env = "INTERSEED_WEBDAV_PASS", hide_env_values = true)]
    webdav_pass: Option<String>,

    #[arg(long, env = "INTERSEED_WEBDAV_REMOTE_PATH")]
    webdav_remote_path: Option<String>,

    #[arg(long, default_value_t = false)]
    accept_invalid_certs: bool,
}

#[derive(Debug, Clone, Args)]
pub(crate) struct SshConnArgs {
    #[arg(long, env = "INTERSEED_SSH_HOST")]
    ssh_host: Option<String>,

    #[arg(long, env = "INTERSEED_SSH_PORT", default_value_t = 22)]
    ssh_port: u16,

    #[arg(long, env = "INTERSEED_SSH_USER")]
    ssh_user: Option<String>,

    #[arg(long, env = "INTERSEED_SSH_PASS", hide_env_values = true)]
    ssh_pass: Option<String>,

    #[arg(long, env = "INTERSEED_SSH_KEY_PATH")]
    ssh_key_path: Option<PathBuf>,

    #[arg(long, env = "INTERSEED_SSH_KEY_PASSPHRASE", hide_env_values = true)]
    ssh_key_passphrase: Option<String>,

    #[arg(long, env = "INTERSEED_SFTP_REMOTE_PATH")]
    sftp_remote_path: Option<String>,

    #[arg(long, env = "INTERSEED_SSH_KNOWN_HOSTS")]
    known_hosts: Option<PathBuf>,

    /// Opt-in to skip known_hosts verification (not recommended outside quick benchmarks).
    #[arg(long, env = "INTERSEED_SSH_INSECURE_HOST_KEY", default_value_t = false)]
    insecure_accept_host_key: bool,
}

#[derive(Debug, Clone, Args)]
struct VerifyArgs {
    /// Expected SHA-256 hex digest of the remote file (skips remote SSH hashing if set).
    #[arg(long, env = "INTERSEED_EXPECTED_SHA256")]
    expected_sha256: Option<String>,

    /// Compute and compare remote hash over SSH (auto-detecting b3sum -> xxhsum -> sha256sum).
    #[arg(long, default_value_t = true)]
    verify_remote_ssh: bool,

    /// Remote filesystem path to hash via SSH (defaults to --sftp-remote-path).
    #[arg(long)]
    remote_hash_path: Option<String>,

    /// Local directory for temporary benchmark `.interseed.part` output files.
    #[arg(long, default_value = "bench-out")]
    output_dir: PathBuf,

    /// Keep downloaded `.interseed.part` files after verification instead of deleting them.
    #[arg(long, default_value_t = false)]
    keep_output: bool,

    /// Persist chunk ledger JSON alongside `.interseed.part` to test crash/resume behavior.
    #[arg(long, default_value_t = false)]
    persist_ledger: bool,
}

#[derive(Debug, Args)]
struct ProbeArgs {
    #[command(flatten)]
    webdav: WebDavConnArgs,

    #[command(flatten)]
    ssh: SshConnArgs,

    #[arg(long, value_enum, default_value_t = CliHttpVersion::Auto)]
    http_version: CliHttpVersion,
}

#[derive(Debug, Args)]
struct WebDavBenchArgs {
    #[command(flatten)]
    webdav: WebDavConnArgs,

    #[command(flatten)]
    ssh: SshConnArgs,

    #[command(flatten)]
    verify: VerifyArgs,

    #[arg(long, value_enum, default_value_t = CliHttpVersion::Http2)]
    http_version: CliHttpVersion,

    #[arg(long, default_value_t = 6)]
    streams: usize,

    #[arg(long, default_value_t = 8)]
    chunk_mib: u64,

    #[arg(long, default_value_t = 4)]
    coalesce_mib: usize,
}

#[derive(Debug, Args)]
struct SftpBenchArgs {
    #[command(flatten)]
    ssh: SshConnArgs,

    #[command(flatten)]
    verify: VerifyArgs,

    #[arg(long, default_value_t = 4)]
    streams: usize,

    #[arg(long, default_value_t = 4)]
    max_sessions: usize,

    #[arg(long, default_value_t = 8)]
    chunk_mib: u64,

    #[arg(long, default_value_t = 4)]
    coalesce_mib: usize,

    #[arg(long, default_value_t = 64)]
    max_in_flight: usize,

    #[arg(long, default_value_t = 128)]
    read_size_kib: u32,
}

#[derive(Debug, Args)]
struct SweepArgs {
    #[command(flatten)]
    webdav: WebDavConnArgs,

    #[command(flatten)]
    ssh: SshConnArgs,

    #[command(flatten)]
    verify: VerifyArgs,

    /// Comma-separated stream counts for WebDAV sweep (e.g. 4,6,8).
    #[arg(long, value_delimiter = ',', default_values_t = vec![4, 6, 8])]
    webdav_streams: Vec<usize>,

    /// Comma-separated chunk sizes in MiB for WebDAV sweep (e.g. 4,8,16).
    #[arg(long, value_delimiter = ',', default_values_t = vec![4, 8, 16])]
    chunk_mibs: Vec<u64>,

    /// Comma-separated HTTP modes for WebDAV sweep (http1,http2).
    #[arg(long, value_enum, value_delimiter = ',', default_values_t = vec![CliHttpVersion::Http1, CliHttpVersion::Http2])]
    http_versions: Vec<CliHttpVersion>,

    /// Include native pipelined SFTP in the sweep matrix.
    #[arg(long, default_value_t = true)]
    include_sftp: bool,

    #[arg(long, default_value_t = 4)]
    sftp_streams: usize,

    #[arg(long, default_value_t = 64)]
    sftp_max_in_flight: usize,

    #[arg(long, default_value_t = 128)]
    sftp_read_size_kib: u32,

    #[arg(long, default_value_t = 4)]
    coalesce_mib: usize,
}

#[derive(Debug, Clone)]
struct BenchResultRow {
    transport: String,
    config: String,
    size_mib: f64,
    elapsed_secs: f64,
    throughput_mib_s: f64,
    retries: u32,
    verify_status: VerifyStatus,
}

#[derive(Debug, Clone)]
enum VerifyStatus {
    Passed(String),
    Failed(String),
    Skipped(String),
}

#[derive(Debug, Clone)]
struct ExpectedDigest {
    algorithm: HashAlgorithm,
    digest: String,
}

#[tokio::main]
async fn main() -> Result<()> {
    dotenvy::dotenv().ok();

    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    match cli.command {
        Commands::Probe(args) => cmd_probe(args).await,
        Commands::Webdav(args) => cmd_webdav(args).await,
        Commands::Sftp(args) => cmd_sftp(args).await,
        Commands::Sweep(args) => cmd_sweep(args).await,
        Commands::Smoke(args) => smoke::cmd_smoke(args).await,
    }
}

pub(crate) fn build_webdav_transport(
    args: &WebDavConnArgs,
    http_version: HttpVersionMode,
) -> Result<WebDavTransport> {
    let base_url = args
        .webdav_url
        .as_deref()
        .context("missing --webdav-url (or INTERSEED_WEBDAV_URL)")?;
    let mut cfg = WebDavConfig::new(base_url);
    cfg.http_version = http_version;
    cfg.accept_invalid_certs = args.accept_invalid_certs;
    if let (Some(user), Some(pass)) = (&args.webdav_user, &args.webdav_pass) {
        cfg.auth = WebDavAuth::Basic {
            username: user.clone(),
            password: pass.clone(),
        };
    }
    WebDavTransport::new(cfg).context("failed to initialize WebDavTransport")
}

pub(crate) fn build_ssh_config(args: &SshConnArgs, max_sessions: usize) -> Result<SshConfig> {
    let host = args
        .ssh_host
        .as_deref()
        .context("missing --ssh-host (or INTERSEED_SSH_HOST)")?;
    let user = args
        .ssh_user
        .as_deref()
        .context("missing --ssh-user (or INTERSEED_SSH_USER)")?;

    let auth = if let Some(key_path) = &args.ssh_key_path {
        SshAuth::PrivateKeyFile {
            path: key_path.clone(),
            passphrase: args.ssh_key_passphrase.clone(),
        }
    } else if let Some(pass) = &args.ssh_pass {
        SshAuth::Password(pass.clone())
    } else {
        bail!(
            "provide either --ssh-key-path (INTERSEED_SSH_KEY_PATH) or --ssh-pass (INTERSEED_SSH_PASS)"
        );
    };

    let mut cfg = SshConfig::new(host, user, auth);
    cfg.port = args.ssh_port;
    cfg.max_sessions = max_sessions;
    cfg.host_key_policy = if args.insecure_accept_host_key {
        HostKeyPolicy::InsecureAcceptAny
    } else {
        HostKeyPolicy::KnownHosts {
            path: args.known_hosts.clone(),
        }
    };
    Ok(cfg)
}

async fn resolve_expected_digest(
    verify: &VerifyArgs,
    ssh_args: &SshConnArgs,
) -> Result<Option<ExpectedDigest>> {
    if let Some(sha) = &verify.expected_sha256 {
        return Ok(Some(ExpectedDigest {
            algorithm: HashAlgorithm::Sha256,
            digest: sha.trim().to_ascii_lowercase(),
        }));
    }

    if verify.verify_remote_ssh && ssh_args.ssh_host.is_some() && ssh_args.ssh_user.is_some() {
        let remote_path = verify
            .remote_hash_path
            .as_deref()
            .or(ssh_args.sftp_remote_path.as_deref());
        if let Some(path) = remote_path {
            let ssh_cfg = build_ssh_config(ssh_args, 2)?;
            let pool = Arc::new(SshSessionPool::new(ssh_cfg));
            let hasher = RemoteSshHasher::new(pool);
            info!(
                remote_path = path,
                "computing remote reference hash over SSH..."
            );
            let (algorithm, digest) = hasher
                .hash_remote_file(path, None)
                .await
                .context("failed to compute remote SSH reference hash")?;
            info!(%algorithm, %digest, "remote reference hash ready");
            return Ok(Some(ExpectedDigest { algorithm, digest }));
        }
    }

    warn!(
        "no --expected-sha256 or remote SSH hash path configured; integrity check will compute local SHA-256 only"
    );
    Ok(None)
}

struct BenchRunSpec<'a> {
    transport: Arc<dyn Transport>,
    transport_label: &'a str,
    config_label: String,
    remote_path: &'a str,
    runner_cfg: ChunkRunnerConfig,
    verify: &'a VerifyArgs,
    expected: Option<&'a ExpectedDigest>,
    run_id: &'a str,
}

async fn run_single_benchmark(spec: BenchRunSpec<'_>) -> Result<BenchResultRow> {
    let BenchRunSpec {
        transport,
        transport_label,
        config_label,
        remote_path,
        runner_cfg,
        verify,
        expected,
        run_id,
    } = spec;
    let entry = transport
        .stat(remote_path)
        .await
        .with_context(|| format!("stat failed for '{remote_path}' on {transport_label}"))?;
    let total_size = entry.size;
    info!(
        transport = transport_label,
        config = %config_label,
        remote_path,
        size_mib = format_args!("{:.2}", total_size as f64 / (1024.0 * 1024.0)),
        "starting benchmark pull"
    );

    tokio::fs::create_dir_all(&verify.output_dir).await?;
    let part_path = verify.output_dir.join(format!("{run_id}.interseed.part"));
    let ledger_path = verify.output_dir.join(format!("{run_id}.ledger.json"));

    if !verify.persist_ledger && part_path.exists() {
        let _ = tokio::fs::remove_file(&part_path).await;
    }

    let ledger: Arc<dyn interseed_core::ChunkLedger> = if verify.persist_ledger {
        Arc::new(FileChunkLedger::open_or_create(
            &ledger_path,
            total_size,
            runner_cfg.chunk_size,
        )?)
    } else {
        Arc::new(MemoryChunkLedger::new(total_size, runner_cfg.chunk_size)?)
    };

    let runner = ChunkRunner::new(runner_cfg);
    let stats = runner
        .download_file(transport, remote_path, total_size, &part_path, ledger)
        .await
        .with_context(|| format!("download failed for {transport_label} ({config_label})"))?;

    let verify_status = verify_local_file(&part_path, expected).await?;

    if !verify.keep_output {
        let _ = tokio::fs::remove_file(&part_path).await;
        let _ = tokio::fs::remove_file(&ledger_path).await;
    }

    Ok(BenchResultRow {
        transport: transport_label.to_string(),
        config: config_label,
        size_mib: total_size as f64 / (1024.0 * 1024.0),
        elapsed_secs: stats.elapsed.as_secs_f64(),
        throughput_mib_s: stats.throughput_mib_s(),
        retries: stats.retries,
        verify_status,
    })
}

async fn verify_local_file(
    part_path: &Path,
    expected: Option<&ExpectedDigest>,
) -> Result<VerifyStatus> {
    match expected {
        Some(exp) => {
            let actual = hash_file_sequential(part_path, exp.algorithm).await?;
            if actual == exp.digest {
                Ok(VerifyStatus::Passed(format!(
                    "PASS ({} {})",
                    exp.algorithm,
                    &actual[..12.min(actual.len())]
                )))
            } else {
                Ok(VerifyStatus::Failed(format!(
                    "FAIL ({}: exp {}.. got {}..)",
                    exp.algorithm,
                    &exp.digest[..8.min(exp.digest.len())],
                    &actual[..8.min(actual.len())]
                )))
            }
        }
        None => {
            let actual = hash_file_sequential(part_path, HashAlgorithm::Sha256).await?;
            Ok(VerifyStatus::Skipped(format!(
                "LOCAL-ONLY (sha256 {}..)",
                &actual[..12]
            )))
        }
    }
}

async fn cmd_probe(args: ProbeArgs) -> Result<()> {
    let mut probed_any = false;

    if args.webdav.webdav_url.is_some() {
        probed_any = true;
        let wd = build_webdav_transport(&args.webdav, args.http_version.into())?;
        let report = wd.probe(args.webdav.webdav_remote_path.as_deref()).await?;
        println!("=== WebDAV Probe ===");
        println!("Reachable:       {}", report.reachable);
        println!("Auth OK:         {}", report.auth_ok);
        println!("206 Range OK:    {}", report.range_supported);
        println!("Latency:         {} ms", report.latency_ms);
        if let Some(banner) = report.server_banner {
            println!("Server:          {banner}");
        }
        for d in report.details {
            println!("  - {d}");
        }
    }

    if args.ssh.ssh_host.is_some() {
        probed_any = true;
        let ssh_cfg = build_ssh_config(&args.ssh, 2)?;
        let pool = Arc::new(SshSessionPool::new(ssh_cfg));
        let sftp = SftpTransport::with_pool(Arc::clone(&pool), "", 64, 128);
        let report = sftp.probe(args.ssh.sftp_remote_path.as_deref()).await?;
        println!("=== SFTP / SSH Probe ===");
        println!("Reachable:       {}", report.reachable);
        println!("Auth OK:         {}", report.auth_ok);
        println!("Range Read OK:   {}", report.range_supported);
        println!("Latency:         {} ms", report.latency_ms);
        for d in report.details {
            println!("  - {d}");
        }

        let hasher = RemoteSshHasher::new(pool);
        match hasher.detect_algorithm().await {
            Ok(algo) => println!("Remote Hasher:   {} ({})", algo, algo.remote_binary()),
            Err(e) => println!("Remote Hasher:   unavailable ({e})"),
        }
    }

    if !probed_any {
        bail!("provide WebDAV (--webdav-url) and/or SSH (--ssh-host) options to probe");
    }

    Ok(())
}

async fn cmd_webdav(args: WebDavBenchArgs) -> Result<()> {
    let remote_path = args
        .webdav
        .webdav_remote_path
        .as_deref()
        .context("missing --webdav-remote-path (or INTERSEED_WEBDAV_REMOTE_PATH)")?;
    let transport = Arc::new(build_webdav_transport(
        &args.webdav,
        args.http_version.into(),
    )?);
    let expected = resolve_expected_digest(&args.verify, &args.ssh).await?;

    let runner_cfg = ChunkRunnerConfig {
        chunk_size: args.chunk_mib * 1024 * 1024,
        max_streams: args.streams,
        write_coalesce_bytes: args.coalesce_mib * 1024 * 1024,
        ..ChunkRunnerConfig::default()
    };

    let cfg_label = format!(
        "{}, {} streams, {} MiB chunk",
        args.http_version.label(),
        args.streams,
        args.chunk_mib
    );

    let row = run_single_benchmark(BenchRunSpec {
        transport,
        transport_label: "webdav",
        config_label: cfg_label,
        remote_path,
        runner_cfg,
        verify: &args.verify,
        expected: expected.as_ref(),
        run_id: "webdav-single",
    })
    .await?;

    let failed = matches!(row.verify_status, VerifyStatus::Failed(_));
    print_results_table(&[row]);
    if failed {
        bail!("post-write hash verification failed");
    }
    Ok(())
}

async fn cmd_sftp(args: SftpBenchArgs) -> Result<()> {
    let remote_path = args
        .ssh
        .sftp_remote_path
        .as_deref()
        .context("missing --sftp-remote-path (or INTERSEED_SFTP_REMOTE_PATH)")?;
    let ssh_cfg = build_ssh_config(&args.ssh, args.max_sessions)?;
    let mut sftp_cfg = SftpConfig::new(ssh_cfg);
    sftp_cfg.max_in_flight = args.max_in_flight;
    sftp_cfg.read_size_kib = args.read_size_kib;
    let transport = Arc::new(SftpTransport::new(sftp_cfg));

    let expected = resolve_expected_digest(&args.verify, &args.ssh).await?;

    let runner_cfg = ChunkRunnerConfig {
        chunk_size: args.chunk_mib * 1024 * 1024,
        max_streams: args.streams,
        write_coalesce_bytes: args.coalesce_mib * 1024 * 1024,
        ..ChunkRunnerConfig::default()
    };

    let cfg_label = format!(
        "{} streams, {} sessions, {} inflight x {} KiB, {} MiB chunk",
        args.streams, args.max_sessions, args.max_in_flight, args.read_size_kib, args.chunk_mib
    );

    let row = run_single_benchmark(BenchRunSpec {
        transport,
        transport_label: "sftp",
        config_label: cfg_label,
        remote_path,
        runner_cfg,
        verify: &args.verify,
        expected: expected.as_ref(),
        run_id: "sftp-single",
    })
    .await?;

    let failed = matches!(row.verify_status, VerifyStatus::Failed(_));
    print_results_table(&[row]);
    if failed {
        bail!("post-write hash verification failed");
    }
    Ok(())
}

async fn cmd_sweep(args: SweepArgs) -> Result<()> {
    let expected = resolve_expected_digest(&args.verify, &args.ssh).await?;
    let mut rows = Vec::new();
    let mut run_idx = 0usize;

    if args.webdav.webdav_url.is_some() {
        let remote_path = args
            .webdav
            .webdav_remote_path
            .as_deref()
            .context("missing --webdav-remote-path (or INTERSEED_WEBDAV_REMOTE_PATH)")?;

        for &http_ver in &args.http_versions {
            let transport = Arc::new(build_webdav_transport(&args.webdav, http_ver.into())?);
            for &streams in &args.webdav_streams {
                for &chunk_mib in &args.chunk_mibs {
                    run_idx += 1;
                    let runner_cfg = ChunkRunnerConfig {
                        chunk_size: chunk_mib * 1024 * 1024,
                        max_streams: streams,
                        write_coalesce_bytes: args.coalesce_mib * 1024 * 1024,
                        base_backoff: Duration::from_secs(2),
                        max_backoff: Duration::from_secs(30),
                        ..ChunkRunnerConfig::default()
                    };
                    let label = format!(
                        "{}, {} streams, {} MiB chunk",
                        http_ver.label(),
                        streams,
                        chunk_mib
                    );
                    let run_id = format!("sweep-wd-{run_idx}");
                    let row = run_single_benchmark(BenchRunSpec {
                        transport: Arc::clone(&transport) as Arc<dyn Transport>,
                        transport_label: "webdav",
                        config_label: label,
                        remote_path,
                        runner_cfg,
                        verify: &args.verify,
                        expected: expected.as_ref(),
                        run_id: &run_id,
                    })
                    .await?;
                    rows.push(row);
                }
            }
        }
    }

    if args.include_sftp && args.ssh.ssh_host.is_some() {
        let remote_path = args
            .ssh
            .sftp_remote_path
            .as_deref()
            .context("missing --sftp-remote-path (or INTERSEED_SFTP_REMOTE_PATH)")?;
        let ssh_cfg = build_ssh_config(&args.ssh, args.sftp_streams)?;
        let mut sftp_cfg = SftpConfig::new(ssh_cfg);
        sftp_cfg.max_in_flight = args.sftp_max_in_flight;
        sftp_cfg.read_size_kib = args.sftp_read_size_kib;
        let transport = Arc::new(SftpTransport::new(sftp_cfg));

        run_idx += 1;
        let chunk_mib = args.chunk_mibs.first().copied().unwrap_or(8);
        let runner_cfg = ChunkRunnerConfig {
            chunk_size: chunk_mib * 1024 * 1024,
            max_streams: args.sftp_streams,
            write_coalesce_bytes: args.coalesce_mib * 1024 * 1024,
            ..ChunkRunnerConfig::default()
        };
        let label = format!(
            "{} streams, {} inflight x {} KiB, {} MiB chunk",
            args.sftp_streams, args.sftp_max_in_flight, args.sftp_read_size_kib, chunk_mib
        );
        let run_id = format!("sweep-sftp-{run_idx}");
        let row = run_single_benchmark(BenchRunSpec {
            transport,
            transport_label: "sftp",
            config_label: label,
            remote_path,
            runner_cfg,
            verify: &args.verify,
            expected: expected.as_ref(),
            run_id: &run_id,
        })
        .await?;
        rows.push(row);
    }

    if rows.is_empty() {
        bail!(
            "sweep had no targets configured; set WebDAV and/or SSH environment variables or flags"
        );
    }

    let any_failed = rows
        .iter()
        .any(|r| matches!(r.verify_status, VerifyStatus::Failed(_)));
    print_results_table(&rows);
    if any_failed {
        bail!("one or more sweep runs failed post-write hash verification");
    }
    Ok(())
}

fn print_results_table(rows: &[BenchResultRow]) {
    let mut table = Table::new();
    table
        .load_preset(UTF8_FULL)
        .set_content_arrangement(ContentArrangement::Dynamic)
        .set_header(vec![
            "Transport",
            "Config",
            "Size (MiB)",
            "Elapsed (s)",
            "Throughput (MiB/s)",
            "Retries",
            "Verification",
        ]);

    for row in rows {
        let verify_cell = match &row.verify_status {
            VerifyStatus::Passed(msg) => Cell::new(msg).fg(Color::Green),
            VerifyStatus::Failed(msg) => Cell::new(msg).fg(Color::Red),
            VerifyStatus::Skipped(msg) => Cell::new(msg).fg(Color::Yellow),
        };

        table.add_row(vec![
            Cell::new(&row.transport),
            Cell::new(&row.config),
            Cell::new(format!("{:.2}", row.size_mib)),
            Cell::new(format!("{:.2}", row.elapsed_secs)),
            Cell::new(format!("{:.2}", row.throughput_mib_s)),
            Cell::new(row.retries),
            verify_cell,
        ]);
    }

    println!("\n{table}\n");
}
