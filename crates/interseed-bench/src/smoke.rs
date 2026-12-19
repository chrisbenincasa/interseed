use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use chrono::Utc;
use clap::{Args, ValueEnum};
use comfy_table::{Cell, Color, ContentArrangement, Table, presets::UTF8_FULL};
use interseed_core::{
    ArchiveRetentionPolicy, BandwidthLimiter, ChunkRunnerConfig, Item, ItemState, Profile,
    SchedulerStatus, SecretBox, Store, StreamBudget, TransferResult, Transport,
};
use interseed_postproc::{
    SizeOnlyVerifier, SshHashVerifier, Verifier, available_bytes, detect_tools, is_fuse_fs,
};
use interseed_server::{PipelineConfig, SyncPipeline};
use interseed_source::{
    DiscoveredItem, FileExcludeFilter, QBittorrentConfig, QBittorrentSource, QueueRule,
    QueueRuleEngine, RuleAction, RuleMatcher, Source,
};
use interseed_transport::{RemoteSshHasher, SftpConfig, SftpTransport, SshSessionPool};
use tracing::{info, warn};
use url::Url;

use crate::{
    CliHttpVersion, SshConnArgs, WebDavConnArgs, build_ssh_config, build_webdav_transport,
};

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum SmokeTransportKind {
    Webdav,
    Sftp,
}

#[derive(Debug, Args)]
pub struct SmokeArgs {
    #[command(flatten)]
    pub webdav: WebDavConnArgs,

    #[command(flatten)]
    pub ssh: SshConnArgs,

    /// qBittorrent Web API v2 base URL (e.g. https://user.host.usbx.me/qbittorrent).
    #[arg(long, env = "INTERSEED_QBIT_URL")]
    pub qbit_url: Option<String>,

    #[arg(long, env = "INTERSEED_QBIT_USER")]
    pub qbit_user: Option<String>,

    #[arg(long, env = "INTERSEED_QBIT_PASS", hide_env_values = true)]
    pub qbit_pass: Option<String>,

    /// Optional qBittorrent category filter.
    #[arg(long)]
    pub qbit_category: Option<String>,

    /// Optional qBittorrent tag filter.
    #[arg(long)]
    pub qbit_tag: Option<String>,

    /// Remote path prefix returned by qBittorrent `save_path` (e.g. /home/user/downloads/qbittorrent).
    #[arg(long, env = "INTERSEED_QBIT_PATH_FROM", default_value = "")]
    pub qbit_path_from: String,

    /// Mapped remote path prefix for the selected transport (e.g. downloads/qbittorrent).
    #[arg(long, env = "INTERSEED_QBIT_PATH_TO", default_value = "")]
    pub qbit_path_to: String,

    /// Optional local staging path to inspect for FUSE (`mergerfs`) and free space (read-only).
    #[arg(long)]
    pub check_staging_path: Option<PathBuf>,

    /// Optional local destination path to inspect for FUSE (`mergerfs`) and free space (read-only).
    #[arg(long)]
    pub check_dest_path: Option<PathBuf>,

    /// Optional glob to dry-run `QueueRuleEngine` preview against discovered items (e.g. "*1080p*").
    #[arg(long)]
    pub rule_glob: Option<String>,

    /// File-level exclusion globs to test (repeatable, default: "**/Sample/**").
    #[arg(long, default_values_t = vec!["**/Sample/**".to_string()])]
    pub exclude_glob: Vec<String>,

    /// Maximum number of discovered torrents to print in the summary table.
    #[arg(long, default_value_t = 15)]
    pub limit: usize,

    /// Transport to use for remote `stat` check and optional `--pull`.
    #[arg(long, value_enum, default_value_t = SmokeTransportKind::Webdav)]
    pub transport: SmokeTransportKind,

    #[arg(long, value_enum, default_value_t = CliHttpVersion::Http1)]
    pub http_version: CliHttpVersion,

    /// Actually run a read-only end-to-end `SyncPipeline` pull of ONE item into a local temp dir.
    /// Remote seedbox remains strictly read-only (no tags added, no remote writes/deletes).
    #[arg(long, default_value_t = false)]
    pub pull: bool,

    /// Substring filter to pick which discovered torrent to stat / pull (otherwise smallest <= --max-pull-mb).
    #[arg(long)]
    pub match_name: Option<String>,

    /// Safety cap (in MiB) when auto-selecting a torrent for `--pull` without `--match-name`.
    #[arg(long, default_value_t = 250)]
    pub max_pull_mb: u64,

    /// Concurrency stream cap for `--pull` (conservative default: 4).
    #[arg(long, default_value_t = 4)]
    pub streams: usize,

    /// Chunk size in MiB for `--pull`.
    #[arg(long, default_value_t = 8)]
    pub chunk_mib: u64,

    /// Optional bandwidth limit in MiB/s to exercise `BandwidthLimiter` during `--pull` (0 = unlimited).
    #[arg(long, default_value_t = 0)]
    pub rate_limit_mib_s: u64,

    /// Local work directory for `--pull` (defaults to a fresh tempdir cleaned up on exit).
    #[arg(long)]
    pub work_dir: Option<PathBuf>,

    /// Keep `--pull` output directory after completion instead of deleting it.
    #[arg(long, default_value_t = false)]
    pub keep_output: bool,
}

/// Strictly read-only wrapper around a pre-selected single [`DiscoveredItem`].
///
/// Guarantees `on_committed` is always a no-op so smoke tests can NEVER mutate
/// qBittorrent tags or any state on the remote seedbox.
struct SingleItemReadOnlySource {
    item: DiscoveredItem,
}

#[async_trait]
impl Source for SingleItemReadOnlySource {
    fn kind(&self) -> &'static str {
        "smoke-readonly"
    }

    async fn discover(&self) -> TransferResult<Vec<DiscoveredItem>> {
        Ok(vec![self.item.clone()])
    }

    async fn on_committed(&self, _item: &Item) -> TransferResult<()> {
        Ok(())
    }
}

pub async fn cmd_smoke(args: SmokeArgs) -> Result<()> {
    println!("=== interseed Phase 1 Read-Only Smoke Test ===\n");
    println!("Mode: STRICTLY READ-ONLY on seedbox (no remote writes, no qBit tags).\n");

    // 1. Local tool & filesystem diagnostics
    print_local_diagnostics(&args)?;

    // 2. Build optional transport (WebDAV or SFTP) for stat / pull
    let transport: Option<Arc<dyn Transport>> = build_smoke_transport(&args)?;

    // 3. qBittorrent read-only discovery
    let discovered = if let Some(qbit_url) = args.qbit_url.as_deref() {
        let parsed = Url::parse(qbit_url).context("invalid --qbit-url")?;
        let user = args
            .qbit_user
            .clone()
            .context("missing --qbit-user (or INTERSEED_QBIT_USER)")?;
        let pass = args
            .qbit_pass
            .clone()
            .context("missing --qbit-pass (or INTERSEED_QBIT_PASS)")?;

        let cfg = QBittorrentConfig {
            base_url: parsed.to_string(),
            username: user,
            password: pass,
            allowed_states: interseed_source::qbittorrent::default_allowed_states(),
            category_filter: args.qbit_category.clone(),
            tag_filter: args.qbit_tag.clone(),
            remote_path_from: args.qbit_path_from.clone(),
            remote_path_to: args.qbit_path_to.clone(),
            // Hard-disabled in smoke mode so we never mutate qBittorrent.
            post_commit_tag: None,
        };

        let source = QBittorrentSource::new(cfg).context("failed to build QBittorrentSource")?;
        info!(url = %qbit_url, "querying qBittorrent Web API v2 (read-only)");
        let items = source
            .discover()
            .await
            .context("qBittorrent discovery failed")?;

        println!(
            "[OK] qBittorrent discovery returned {} completed torrent(s).\n",
            items.len()
        );
        print_discovered_table(&items, args.limit, args.rule_glob.as_deref())?;
        items
    } else {
        println!(
            "[SKIP] --qbit-url / INTERSEED_QBIT_URL not set; skipping qBittorrent discovery.\n"
        );
        Vec::new()
    };

    // 4. Pick a candidate item for remote Transport::stat verification (and optional --pull)
    let selected = select_candidate(&discovered, args.match_name.as_deref(), args.max_pull_mb);

    if let (Some(item), Some(tr)) = (selected, transport.as_ref()) {
        let exclude = FileExcludeFilter::new(&args.exclude_glob)?;
        let included_files = exclude.filter_files(&item.files);
        println!(
            "Selected candidate: {} ({:.2} MiB, {}/{} files after excludes)",
            item.name,
            item.total_size as f64 / (1024.0 * 1024.0),
            included_files.len(),
            item.files.len()
        );

        if let Some(first_file) = included_files.first() {
            info!(
                transport = tr.kind(),
                remote_path = %first_file.remote_path,
                "verifying mapped remote path via Transport::stat"
            );
            let stat = tr.stat(&first_file.remote_path).await.with_context(|| {
                format!(
                    "Transport::stat failed for mapped path '{}' (check --qbit-path-from / --qbit-path-to)",
                    first_file.remote_path
                )
            })?;
            println!(
                "[OK] {} stat verified mapped path '{}' ({} bytes, expected {} bytes)\n",
                tr.kind(),
                first_file.remote_path,
                stat.size,
                first_file.size
            );
        }

        // 5. Optional end-to-end read-only pull into a disposable local directory
        if args.pull {
            run_readonly_pull(&args, item, Arc::clone(tr)).await?;
        } else {
            println!(
                "Tip: re-run with `--pull` (and optionally `--match-name <substr>`) to test the full local SyncPipeline into a temp dir."
            );
        }
    } else if args.pull {
        bail!(
            "--pull requested, but either no qBittorrent candidate matched (within --max-pull-mb {}) or no transport was configured",
            args.max_pull_mb
        );
    }

    Ok(())
}

fn print_local_diagnostics(args: &SmokeArgs) -> Result<()> {
    let tools = detect_tools();
    println!(
        "Local extractors: unrar={} | 7zz={}",
        if tools.unrar { "FOUND" } else { "missing" },
        if tools.seven_zip { "FOUND" } else { "missing" }
    );

    for (label, path_opt) in [
        ("staging", args.check_staging_path.as_deref()),
        ("destination", args.check_dest_path.as_deref()),
    ] {
        if let Some(path) = path_opt {
            let fuse = is_fuse_fs(path)
                .with_context(|| format!("failed to inspect {label} fs: {}", path.display()))?;
            let avail_gib = available_bytes(path)? as f64 / (1024.0 * 1024.0 * 1024.0);
            println!(
                "Local {label} ({}): fuse={} | available={:.2} GiB{}",
                path.display(),
                fuse,
                avail_gib,
                if label == "staging" && fuse {
                    "  [WARNING: FUSE/mergerfs staging]"
                } else {
                    ""
                }
            );
        }
    }
    println!();
    Ok(())
}

fn build_smoke_transport(args: &SmokeArgs) -> Result<Option<Arc<dyn Transport>>> {
    match args.transport {
        SmokeTransportKind::Webdav => {
            if args.webdav.webdav_url.is_none() {
                return Ok(None);
            }
            let tr = build_webdav_transport(&args.webdav, args.http_version.into())?;
            Ok(Some(Arc::new(tr)))
        }
        SmokeTransportKind::Sftp => {
            if args.ssh.ssh_host.is_none() {
                return Ok(None);
            }
            let ssh_cfg = build_ssh_config(&args.ssh, args.streams)?;
            let tr = SftpTransport::new(SftpConfig::new(ssh_cfg));
            Ok(Some(Arc::new(tr)))
        }
    }
}

fn print_discovered_table(
    items: &[DiscoveredItem],
    limit: usize,
    rule_glob: Option<&str>,
) -> Result<()> {
    if items.is_empty() {
        return Ok(());
    }

    let engine = if let Some(glob) = rule_glob {
        Some(QueueRuleEngine::new(
            vec![QueueRule {
                id: "smoke-rule".into(),
                name: format!("glob:{glob}"),
                enabled: true,
                matcher: RuleMatcher {
                    name_glob: Some(glob.to_string()),
                    ..Default::default()
                },
                action: RuleAction::AutoQueue {
                    priority: 0,
                    destination_override: None,
                    auto_extract: None,
                },
            }],
            RuleAction::Manual,
        )?)
    } else {
        None
    };

    let mut table = Table::new();
    table
        .load_preset(UTF8_FULL)
        .set_content_arrangement(ContentArrangement::Dynamic)
        .set_header(vec![
            "Name",
            "Category",
            "Files",
            "Size (MiB)",
            "Mapped Remote Root",
            "Rule Preview",
        ]);

    for item in items.iter().take(limit) {
        let preview = match &engine {
            Some(eng) => match eng.evaluate(item).action {
                RuleAction::AutoQueue { .. } => Cell::new("AutoQueue").fg(Color::Green),
                RuleAction::Ignore => Cell::new("Ignore").fg(Color::Yellow),
                RuleAction::Manual => Cell::new("Manual"),
            },
            None => Cell::new("-"),
        };

        table.add_row(vec![
            Cell::new(&item.name),
            Cell::new(item.metadata.category.as_deref().unwrap_or("-")),
            Cell::new(item.files.len()),
            Cell::new(format!("{:.2}", item.total_size as f64 / (1024.0 * 1024.0))),
            Cell::new(&item.remote_root),
            preview,
        ]);
    }
    println!("{table}\n");
    Ok(())
}

fn select_candidate<'a>(
    items: &'a [DiscoveredItem],
    match_name: Option<&str>,
    max_pull_mb: u64,
) -> Option<&'a DiscoveredItem> {
    if let Some(needle) = match_name {
        let lower = needle.to_lowercase();
        return items
            .iter()
            .find(|i| i.name.to_lowercase().contains(&lower));
    }
    let max_bytes = max_pull_mb.saturating_mul(1024 * 1024);
    items
        .iter()
        .filter(|i| i.total_size > 0 && i.total_size <= max_bytes)
        .min_by_key(|i| i.total_size)
        .or_else(|| items.first())
}

async fn run_readonly_pull(
    args: &SmokeArgs,
    item: &DiscoveredItem,
    transport: Arc<dyn Transport>,
) -> Result<()> {
    let (_temp_guard, work_root) = match &args.work_dir {
        Some(dir) => {
            std::fs::create_dir_all(dir)?;
            (None, dir.clone())
        }
        None => {
            let td = tempfile::tempdir().context("failed to create local smoke tempdir")?;
            let path = td.path().to_path_buf();
            if args.keep_output {
                let kept = td.keep();
                (None, kept)
            } else {
                (Some(td), path)
            }
        }
    };

    let staging_dir = work_root.join("staging");
    let dest_dir = work_root.join("dest");
    let db_path = work_root.join("interseed-smoke.db");

    println!(
        "Running read-only SyncPipeline pull into {} ...",
        work_root.display()
    );

    let secret = Arc::new(SecretBox::generate());
    let store = Store::open(&db_path, Some(secret)).await?;

    let now = Utc::now();
    let profile = Profile {
        id: "smoke-profile".into(),
        name: "Smoke Test".into(),
        enabled: true,
        source_config_json: r#"{"kind":"smoke-readonly"}"#.into(),
        transport_config_json: format!(r#"{{"kind":"{}"}}"#, transport.kind()),
        verifier_config_json: r#"{"kind":"smoke"}"#.into(),
        staging_dir: staging_dir.clone(),
        destination_dir: dest_dir.clone(),
        archive_policy: ArchiveRetentionPolicy::KeepArchives,
        auto_extract: true,
        file_excludes: args.exclude_glob.clone(),
        max_streams_per_file: Some(args.streams as u32),
        chunk_size_bytes: Some(args.chunk_mib * 1024 * 1024),
        min_free_space_bytes: 64 * 1024 * 1024,
        created_at: now,
        updated_at: now,
    };
    store.create_profile(&profile).await?;

    let verifier: Arc<dyn Verifier> = if matches!(args.transport, SmokeTransportKind::Sftp)
        && args.ssh.ssh_host.is_some()
    {
        let ssh_cfg = build_ssh_config(&args.ssh, 2)?;
        let pool = Arc::new(SshSessionPool::new(ssh_cfg));
        let hasher = Arc::new(RemoteSshHasher::new(pool));
        Arc::new(SshHashVerifier::new(hasher))
    } else {
        if args.ssh.ssh_host.is_some() {
            warn!(
                "using SizeOnlyVerifier for WebDAV smoke pull (mapped WebDAV path may differ from absolute SSH path)"
            );
        }
        Arc::new(SizeOnlyVerifier)
    };

    let rules = QueueRuleEngine::new(
        Vec::new(),
        RuleAction::AutoQueue {
            priority: 0,
            destination_override: None,
            auto_extract: Some(true),
        },
    )?;

    let limiter = Arc::new(BandwidthLimiter::new(
        args.rate_limit_mib_s.saturating_mul(1024 * 1024),
    ));
    let pipeline = SyncPipeline::new(
        store.clone(),
        Arc::new(SingleItemReadOnlySource { item: item.clone() }),
        transport,
        verifier,
        rules,
        Arc::new(StreamBudget::new(args.streams.max(1))),
        limiter,
        PipelineConfig {
            max_verify_retries: 1,
            chunk_runner: ChunkRunnerConfig {
                chunk_size: args.chunk_mib * 1024 * 1024,
                max_streams: args.streams.max(1),
                ..ChunkRunnerConfig::default()
            },
        },
    );

    let (summary, status) = pipeline.run_once(&profile).await?;
    println!(
        "[OK] Pass 1: status={status:?}, discovered={}, auto_queued={}, committed={}, failed={}",
        summary.discovered_new, summary.auto_queued, summary.committed, summary.failed
    );
    if summary.failed > 0 || summary.committed != 1 || status != SchedulerStatus::Running {
        bail!("smoke pull did not commit cleanly");
    }

    // Verify idempotency on Pass 2
    let (summary2, _) = pipeline.run_once(&profile).await?;
    if summary2.committed != 0 || summary2.discovered_new != 0 {
        bail!("idempotency check failed: second pass should not re-queue Committed item");
    }
    let committed_items = store
        .list_items(Some(&profile.id), Some(ItemState::Committed))
        .await?;
    println!(
        "[OK] Pass 2 idempotency verified ({} committed item(s) in SQLite).",
        committed_items.len()
    );

    let final_path = dest_dir.join(&item.name);
    print_committed_summary(&final_path);

    if args.keep_output || args.work_dir.is_some() {
        println!("Kept local smoke output at: {}", work_root.display());
    }
    Ok(())
}

fn print_committed_summary(path: &Path) {
    if path.is_file() {
        let len = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        println!(
            "[OK] Committed file: {} ({:.2} MiB)",
            path.display(),
            len as f64 / (1024.0 * 1024.0)
        );
    } else if path.is_dir() {
        let count = std::fs::read_dir(path)
            .map(|rd| rd.filter_map(Result::ok).count())
            .unwrap_or(0);
        println!(
            "[OK] Committed directory: {} ({} top-level entries)",
            path.display(),
            count
        );
    }
}
