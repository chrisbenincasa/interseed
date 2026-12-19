use std::collections::HashMap;
use std::io::{Cursor, Write};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::Response;
use axum::routing::any;
use chrono::Utc;
use interseed_core::{
    ArchiveRetentionPolicy, BandwidthLimiter, ChunkRunnerConfig, ItemState, Profile,
    SchedulerStatus, SecretBox, Store, StreamBudget, Transport,
};
use interseed_postproc::{SizeOnlyVerifier, Verifier};
use interseed_server::{PipelineConfig, SyncPipeline};
use interseed_source::{
    DirectorySource, QueueRule, QueueRuleEngine, RuleAction, RuleMatcher, Source,
};
use interseed_transport::{WebDavConfig, WebDavTransport};
use tokio::net::TcpListener;
use url::Url;
use zip::write::SimpleFileOptions;

#[derive(Clone)]
struct MockWebDavState {
    files: Arc<HashMap<String, Vec<u8>>>,
}

fn build_zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut cursor);
        for (name, data) in entries {
            writer
                .start_file(*name, SimpleFileOptions::default())
                .unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap();
    }
    cursor.into_inner()
}

async fn spawn_mock_webdav(files: HashMap<String, Vec<u8>>) -> Url {
    let state = MockWebDavState {
        files: Arc::new(files),
    };
    let app = Router::new()
        .route("/{*path}", any(handle_webdav))
        .route("/", any(handle_webdav_root))
        .with_state(state);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Url::parse(&format!("http://{addr}/")).unwrap()
}

async fn handle_webdav_root(
    State(state): State<MockWebDavState>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    handle_webdav_path(state, method, "".to_string(), headers).await
}

async fn handle_webdav(
    State(state): State<MockWebDavState>,
    method: Method,
    AxumPath(path): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    handle_webdav_path(state, method, path, headers).await
}

async fn handle_webdav_path(
    state: MockWebDavState,
    method: Method,
    raw_path: String,
    headers: HeaderMap,
) -> Response {
    let norm = raw_path.trim_matches('/').to_string();

    if method.as_str() == "PROPFIND" {
        let prefix = if norm.is_empty() {
            String::new()
        } else {
            format!("{norm}/")
        };

        let mut immediate_dirs = std::collections::BTreeSet::new();
        let mut immediate_files = Vec::new();
        for (file_path, bytes) in state.files.iter() {
            if let Some(rest) = file_path.strip_prefix(&prefix) {
                if let Some((first_dir, _)) = rest.split_once('/') {
                    immediate_dirs.insert(first_dir.to_string());
                } else if !rest.is_empty() {
                    immediate_files.push((rest.to_string(), bytes.len()));
                }
            }
        }

        let self_href = if norm.is_empty() {
            "/".to_string()
        } else {
            format!("/{norm}/")
        };
        let mut xml = format!(
            r#"<?xml version="1.0" encoding="utf-8"?><d:multistatus xmlns:d="DAV:"><d:response><d:href>{self_href}</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"#
        );
        for dir in immediate_dirs {
            let href = format!("/{prefix}{dir}/");
            xml.push_str(&format!(
                r#"<d:response><d:href>{href}</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"#
            ));
        }
        for (file, len) in immediate_files {
            let href = format!("/{prefix}{file}");
            xml.push_str(&format!(
                r#"<d:response><d:href>{href}</d:href><d:propstat><d:prop><d:resourcetype/><d:getcontentlength>{len}</d:getcontentlength></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"#
            ));
        }
        xml.push_str("</d:multistatus>");

        return Response::builder()
            .status(StatusCode::MULTI_STATUS)
            .header(header::CONTENT_TYPE, "application/xml")
            .body(Body::from(xml))
            .unwrap();
    }

    let Some(data) = state.files.get(&norm) else {
        return Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Body::empty())
            .unwrap();
    };

    if method == Method::HEAD {
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_LENGTH, data.len().to_string())
            .header(header::ACCEPT_RANGES, "bytes")
            .body(Body::empty())
            .unwrap();
    }

    if let Some(range_hdr) = headers.get(header::RANGE).and_then(|v| v.to_str().ok())
        && let Some(spec) = range_hdr.strip_prefix("bytes=")
        && let Some((start_s, end_s)) = spec.split_once('-')
    {
        let start: usize = start_s.parse().unwrap();
        let end: usize = end_s.parse().unwrap();
        let slice = data[start..=end].to_vec();
        let content_range = format!("bytes {start}-{end}/{}", data.len());
        return Response::builder()
            .status(StatusCode::PARTIAL_CONTENT)
            .header(header::CONTENT_LENGTH, slice.len().to_string())
            .header(header::CONTENT_RANGE, content_range)
            .body(Body::from(slice))
            .unwrap();
    }

    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_LENGTH, data.len().to_string())
        .body(Body::from(data.clone()))
        .unwrap()
}

#[tokio::test]
async fn end_to_end_mvp_pipeline_discovers_downloads_extracts_commits_and_is_idempotent() {
    let tmp = tempfile::tempdir().unwrap();
    let staging_dir = tmp.path().join("staging");
    let dest_dir = tmp.path().join("dest");
    let db_path = tmp.path().join("interseed.db");

    // Prepare mock remote seedbox tree:
    // - downloads/Show.S01.1080p/episode.mkv (regular video)
    // - downloads/Show.S01.1080p/subs.zip (archive to auto-extract in staging)
    // - downloads/Show.S01.1080p/Sample/sample.mkv (excluded by file_excludes)
    // - downloads/Unwanted.CAM/movie.mkv (ignored by QueueRule)
    let mkv_bytes: Vec<u8> = (0..(128 * 1024)).map(|i| (i % 251) as u8).collect();
    let sub_content = b"1\n00:00:01,000 --> 00:00:03,000\nHello interseed!\n";
    let zip_bytes = build_zip_bytes(&[("episode.srt", sub_content)]);

    let mut remote_files = HashMap::new();
    remote_files.insert(
        "downloads/Show.S01.1080p/episode.mkv".into(),
        mkv_bytes.clone(),
    );
    remote_files.insert("downloads/Show.S01.1080p/subs.zip".into(), zip_bytes);
    remote_files.insert(
        "downloads/Show.S01.1080p/Sample/sample.mkv".into(),
        b"sample-should-not-download".to_vec(),
    );
    remote_files.insert(
        "downloads/Unwanted.CAM/movie.mkv".into(),
        b"cam-release".to_vec(),
    );

    let base_url = spawn_mock_webdav(remote_files).await;

    let transport = Arc::new(WebDavTransport::new(WebDavConfig::new(base_url)).unwrap());
    let source = Arc::new(
        DirectorySource::new(
            Arc::clone(&transport) as Arc<dyn Transport>,
            "downloads",
            None,
        )
        .unwrap(),
    );
    let verifier = Arc::new(SizeOnlyVerifier);

    // SQLite Store with ChaCha20-Poly1305 encryption at rest.
    let secret = Arc::new(SecretBox::generate());
    let store = Store::open(&db_path, Some(secret)).await.unwrap();

    let now = Utc::now();
    let profile = Profile {
        id: "prof-tv".into(),
        name: "TV Pipeline".into(),
        enabled: true,
        source_config_json: r#"{"kind":"directory"}"#.into(),
        transport_config_json: r#"{"kind":"webdav"}"#.into(),
        verifier_config_json: r#"{"kind":"size_only"}"#.into(),
        staging_dir: staging_dir.clone(),
        destination_dir: dest_dir.clone(),
        archive_policy: ArchiveRetentionPolicy::DiscardArchives,
        auto_extract: true,
        file_excludes: vec!["**/Sample/**".into()],
        max_streams_per_file: Some(4),
        chunk_size_bytes: Some(32 * 1024),
        min_free_space_bytes: 1024, // tiny buffer for test tempdir
        created_at: now,
        updated_at: now,
    };
    store.create_profile(&profile).await.unwrap();

    let rules = QueueRuleEngine::new(
        vec![
            QueueRule {
                id: "r1".into(),
                name: "Ignore CAM".into(),
                enabled: true,
                matcher: RuleMatcher {
                    name_glob: Some("*CAM*".into()),
                    ..Default::default()
                },
                action: RuleAction::Ignore,
            },
            QueueRule {
                id: "r2".into(),
                name: "Auto-queue 1080p".into(),
                enabled: true,
                matcher: RuleMatcher {
                    name_glob: Some("*1080p*".into()),
                    ..Default::default()
                },
                action: RuleAction::AutoQueue {
                    priority: 10,
                    destination_override: None,
                    auto_extract: Some(true),
                },
            },
        ],
        RuleAction::Manual,
    )
    .unwrap();

    let pipeline = SyncPipeline::new(
        store.clone(),
        source as Arc<dyn Source>,
        transport as Arc<dyn Transport>,
        verifier as Arc<dyn Verifier>,
        rules,
        Arc::new(StreamBudget::new(6)),
        Arc::new(BandwidthLimiter::new(0)),
        PipelineConfig {
            max_verify_retries: 1,
            chunk_runner: ChunkRunnerConfig {
                chunk_size: 32 * 1024,
                max_streams: 4,
                ..ChunkRunnerConfig::default()
            },
        },
    );

    // Run 1: discover, route, download, verify, extract, commit.
    let (summary, status) = pipeline.run_once(&profile).await.unwrap();
    assert_eq!(status, SchedulerStatus::Running);
    assert_eq!(summary.discovered_new, 2);
    assert_eq!(summary.auto_queued, 1);
    assert_eq!(summary.ignored, 1);
    assert_eq!(summary.committed, 1);
    assert_eq!(summary.failed, 0);

    let committed_dir = dest_dir.join("Show.S01.1080p");
    assert_eq!(
        std::fs::read(committed_dir.join("episode.mkv")).unwrap(),
        mkv_bytes
    );
    assert_eq!(
        std::fs::read(committed_dir.join("episode.srt")).unwrap(),
        sub_content
    );
    assert!(
        !committed_dir.join("subs.zip").exists(),
        "DiscardArchives must remove subs.zip before commit"
    );
    assert!(
        !committed_dir.join("Sample").exists(),
        "Sample directory must be excluded"
    );
    assert!(!dest_dir.join("Unwanted.CAM").exists());

    // Run 2: simulate Sonarr importing/deleting destination files — must NOT re-download!
    std::fs::remove_dir_all(&committed_dir).unwrap();
    let (summary2, _) = pipeline.run_once(&profile).await.unwrap();
    assert_eq!(summary2.discovered_new, 0);
    assert_eq!(summary2.committed, 0);
    assert!(!committed_dir.exists());

    // Run 3: explicit Force Re-sync pulls clean again.
    let item = store
        .list_items(Some(&profile.id), Some(ItemState::Committed))
        .await
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    store.force_resync_item(&item.id).await.unwrap();

    let (summary3, _) = pipeline.run_once(&profile).await.unwrap();
    assert_eq!(summary3.committed, 1);
    assert_eq!(
        std::fs::read(committed_dir.join("episode.mkv")).unwrap(),
        mkv_bytes
    );
    assert!(committed_dir.join("episode.srt").exists());
}
