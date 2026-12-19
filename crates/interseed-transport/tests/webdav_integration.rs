#![cfg(feature = "webdav")]

use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use futures_util::stream;
use tempfile::tempdir;
use tokio::net::TcpListener;

use interseed_core::{
    ChunkLedger, ChunkRunner, ChunkRunnerConfig, ChunkState, FileChunkLedger, HashAlgorithm,
    MemoryChunkLedger, TransferError, Transport, hash_bytes, hash_file_sequential,
};
use interseed_transport::{HttpVersionMode, WebDavAuth, WebDavConfig, WebDavTransport};

struct MockDavState {
    files: HashMap<String, Vec<u8>>,
    /// If Some((user, pass)), require matching HTTP Basic auth.
    required_auth_header: Option<String>,
    /// If true, ignore Range headers and return 200 OK instead of 206.
    disable_range_support: bool,
    /// Number of times to intentionally drop a range response mid-stream.
    drop_next_range_requests: AtomicUsize,
    /// Count of total GET range requests served.
    range_requests_served: AtomicUsize,
}

fn make_deterministic_payload(len: usize) -> Vec<u8> {
    // Non-zero repeating pseudo-random pattern so any 0x00 hole is immediately obvious.
    let mut out = Vec::with_capacity(len);
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    for _ in 0..len {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let b = ((state >> 33) as u8).max(1);
        out.push(b);
    }
    out
}

async fn spawn_mock_dav(state: Arc<MockDavState>) -> String {
    let app = Router::new().fallback(mock_dav_handler).with_state(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}/webdav")
}

async fn mock_dav_handler(
    State(state): State<Arc<MockDavState>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if let Some(expected_auth) = &state.required_auth_header {
        let got = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok());
        if got != Some(expected_auth.as_str()) {
            return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
        }
    }

    let path = uri.path().trim_start_matches("/webdav").trim_matches('/');

    if method.as_str() == "PROPFIND" {
        let depth = headers
            .get("depth")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("0");

        let mut xml =
            String::from(r#"<?xml version="1.0" encoding="utf-8"?><D:multistatus xmlns:D="DAV:">"#);
        xml.push_str(&format!(
            r#"<D:response><D:href>/webdav/{path}{}</D:href><D:propstat><D:prop><D:resourcetype><D:collection/></D:resourcetype></D:prop></D:propstat></D:response>"#,
            if path.is_empty() { "" } else { "/" }
        ));

        if depth != "0" {
            for (name, data) in &state.files {
                xml.push_str(&format!(
                    r#"<D:response><D:href>/webdav/{name}</D:href><D:propstat><D:prop><D:resourcetype/><D:getcontentlength>{}</D:getcontentlength><D:getetag>"etag-{name}"</D:getetag></D:prop></D:propstat></D:response>"#,
                    data.len()
                ));
            }
        }
        xml.push_str("</D:multistatus>");

        return Response::builder()
            .status(StatusCode::MULTI_STATUS)
            .header(header::CONTENT_TYPE, "application/xml; charset=utf-8")
            .header(header::SERVER, "mock-nginx-webdav/1.0")
            .header(header::ACCEPT_RANGES, "bytes")
            .body(Body::from(xml))
            .unwrap();
    }

    let Some(data) = state.files.get(path) else {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    };

    if method == Method::HEAD {
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_LENGTH, data.len())
            .header(header::ACCEPT_RANGES, "bytes")
            .header(header::ETAG, format!("\"etag-{path}\""))
            .body(Body::empty())
            .unwrap();
    }

    if method == Method::GET {
        if let Some(range_hdr) = headers.get(header::RANGE).and_then(|v| v.to_str().ok()) {
            if state.disable_range_support {
                return Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_LENGTH, data.len())
                    .body(Body::from(data.clone()))
                    .unwrap();
            }

            state.range_requests_served.fetch_add(1, Ordering::SeqCst);

            let range_spec = range_hdr.strip_prefix("bytes=").unwrap();
            let (start_s, end_s) = range_spec.split_once('-').unwrap();
            let start: usize = start_s.parse().unwrap();
            let end: usize = end_s.parse().unwrap();
            let slice = data[start..=end].to_vec();
            let full_len = slice.len();

            // Simulate a mid-transfer VPN/socket drop if configured.
            let should_drop = loop {
                let current = state.drop_next_range_requests.load(Ordering::SeqCst);
                let Some(next) = current.checked_sub(1) else {
                    break false;
                };
                if state
                    .drop_next_range_requests
                    .compare_exchange(current, next, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok()
                {
                    break true;
                }
            };
            if should_drop {
                let half = (full_len / 2).max(1);
                let partial = Bytes::from(slice[..half].to_vec());
                let broken_stream = stream::iter(vec![
                    Ok::<Bytes, io::Error>(partial),
                    Err(io::Error::new(
                        io::ErrorKind::ConnectionReset,
                        "simulated VPN drop mid-chunk",
                    )),
                ]);
                return Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(header::CONTENT_LENGTH, full_len)
                    .header(
                        header::CONTENT_RANGE,
                        format!("bytes {start}-{end}/{}", data.len()),
                    )
                    .body(Body::from_stream(broken_stream))
                    .unwrap();
            }

            return Response::builder()
                .status(StatusCode::PARTIAL_CONTENT)
                .header(header::CONTENT_LENGTH, full_len)
                .header(
                    header::CONTENT_RANGE,
                    format!("bytes {start}-{end}/{}", data.len()),
                )
                .body(Body::from(slice))
                .unwrap();
        }

        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_LENGTH, data.len())
            .body(Body::from(data.clone()))
            .unwrap();
    }

    (StatusCode::METHOD_NOT_ALLOWED, "method not allowed").into_response()
}

#[tokio::test]
async fn webdav_probe_list_stat_and_full_download_verified() {
    let payload = make_deterministic_payload(3 * 1024 * 1024 + 13_579); // ~3.01 MiB
    let expected_sha = hash_bytes(&payload, HashAlgorithm::Sha256);
    let expected_b3 = hash_bytes(&payload, HashAlgorithm::Blake3);

    let mut files = HashMap::new();
    files.insert("sample.mkv".to_string(), payload.clone());

    let state = Arc::new(MockDavState {
        files,
        // base64("testuser:secretpw") = "dGVzdHVzZXI6c2VjcmV0cHc="
        required_auth_header: Some("Basic dGVzdHVzZXI6c2VjcmV0cHc=".into()),
        disable_range_support: false,
        drop_next_range_requests: AtomicUsize::new(0),
        range_requests_served: AtomicUsize::new(0),
    });

    let base_url = spawn_mock_dav(state).await;

    // 1. Bad credentials fail with permanent AuthFailed error.
    let mut bad_cfg = WebDavConfig::new(&base_url);
    bad_cfg.auth = WebDavAuth::Basic {
        username: "testuser".into(),
        password: "wrong".into(),
    };
    let bad_transport = WebDavTransport::new(bad_cfg).unwrap();
    let err = bad_transport.probe(Some("sample.mkv")).await.unwrap_err();
    assert!(matches!(err, TransferError::AuthFailed(_)));
    assert!(err.is_permanent());

    // 2. Valid credentials pass probe, list_dir, stat, and multi-chunk download.
    let mut cfg = WebDavConfig::new(&base_url);
    cfg.auth = WebDavAuth::Basic {
        username: "testuser".into(),
        password: "secretpw".into(),
    };
    cfg.http_version = HttpVersionMode::Http1Only;
    let transport = Arc::new(WebDavTransport::new(cfg).unwrap());

    let report = transport.probe(Some("sample.mkv")).await.unwrap();
    assert!(report.reachable);
    assert!(report.auth_ok);
    assert!(report.range_supported);
    assert_eq!(
        report.server_banner.as_deref(),
        Some("mock-nginx-webdav/1.0")
    );

    let listed = transport.list_dir("").await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].path, "sample.mkv");
    assert_eq!(listed[0].size, payload.len() as u64);

    let st = transport.stat("sample.mkv").await.unwrap();
    assert_eq!(st.size, payload.len() as u64);

    let dir = tempdir().unwrap();
    let part_path = dir.path().join("sample.mkv.interseed.part");
    let chunk_size = 512 * 1024; // 512 KiB chunks -> 7 chunks
    let ledger = Arc::new(MemoryChunkLedger::new(payload.len() as u64, chunk_size).unwrap());

    let runner = ChunkRunner::new(ChunkRunnerConfig {
        chunk_size,
        max_streams: 4,
        write_coalesce_bytes: 256 * 1024,
        max_chunk_retries: 2,
        base_backoff: Duration::from_millis(10),
        max_backoff: Duration::from_millis(50),
    });

    let stats = runner
        .download_file(
            transport,
            "sample.mkv",
            payload.len() as u64,
            &part_path,
            ledger,
        )
        .await
        .unwrap();

    assert_eq!(stats.bytes_downloaded, payload.len() as u64);
    assert_eq!(stats.retries, 0);
    assert_eq!(
        hash_file_sequential(&part_path, HashAlgorithm::Sha256)
            .await
            .unwrap(),
        expected_sha
    );
    assert_eq!(
        hash_file_sequential(&part_path, HashAlgorithm::Blake3)
            .await
            .unwrap(),
        expected_b3
    );
}

#[tokio::test]
async fn mid_transfer_drop_retries_and_leaves_zero_holes() {
    let payload = make_deterministic_payload(2 * 1024 * 1024 + 4096);
    let expected_sha = hash_bytes(&payload, HashAlgorithm::Sha256);

    let mut files = HashMap::new();
    files.insert("drop-test.mkv".to_string(), payload.clone());

    let state = Arc::new(MockDavState {
        files,
        required_auth_header: None,
        disable_range_support: false,
        // Drop the first 3 range responses mid-stream!
        drop_next_range_requests: AtomicUsize::new(3),
        range_requests_served: AtomicUsize::new(0),
    });

    let base_url = spawn_mock_dav(Arc::clone(&state)).await;
    let transport = Arc::new(WebDavTransport::new(WebDavConfig::new(base_url)).unwrap());

    let dir = tempdir().unwrap();
    let part_path = dir.path().join("drop-test.mkv.interseed.part");
    let chunk_size = 512 * 1024;
    let ledger = Arc::new(MemoryChunkLedger::new(payload.len() as u64, chunk_size).unwrap());

    let runner = ChunkRunner::new(ChunkRunnerConfig {
        chunk_size,
        max_streams: 4,
        write_coalesce_bytes: 256 * 1024,
        max_chunk_retries: 5,
        base_backoff: Duration::from_millis(5),
        max_backoff: Duration::from_millis(20),
    });

    let stats = runner
        .download_file(
            transport,
            "drop-test.mkv",
            payload.len() as u64,
            &part_path,
            ledger,
        )
        .await
        .unwrap();

    assert!(
        stats.retries >= 3,
        "expected at least 3 transient retries, got {}",
        stats.retries
    );

    let actual_bytes = std::fs::read(&part_path).unwrap();
    assert_eq!(actual_bytes.len(), payload.len());
    assert!(
        !actual_bytes.contains(&0u8),
        "detected 0x00 hole in output file after mid-transfer drop recovery"
    );
    assert_eq!(
        hash_file_sequential(&part_path, HashAlgorithm::Sha256)
            .await
            .unwrap(),
        expected_sha
    );
}

#[tokio::test]
async fn file_ledger_resumes_cleanly_after_aborted_transfer() {
    let payload = make_deterministic_payload(2 * 1024 * 1024); // exactly 4 chunks of 512 KiB
    let expected_sha = hash_bytes(&payload, HashAlgorithm::Sha256);

    let mut files = HashMap::new();
    files.insert("resume.mkv".to_string(), payload.clone());

    let state = Arc::new(MockDavState {
        files,
        required_auth_header: None,
        disable_range_support: false,
        // Drop the first 2 requests; with max_chunk_retries = 0, run 1 will fail partway through.
        drop_next_range_requests: AtomicUsize::new(2),
        range_requests_served: AtomicUsize::new(0),
    });

    let base_url = spawn_mock_dav(Arc::clone(&state)).await;
    let transport = Arc::new(WebDavTransport::new(WebDavConfig::new(base_url)).unwrap());

    let dir = tempdir().unwrap();
    let part_path = dir.path().join("resume.mkv.interseed.part");
    let ledger_path = dir.path().join("resume.mkv.ledger.json");
    let chunk_size = 512 * 1024;

    // Run 1: fails on dropped chunks because retries=0.
    let ledger1 = Arc::new(
        FileChunkLedger::open_or_create(&ledger_path, payload.len() as u64, chunk_size).unwrap(),
    );
    let runner_no_retry = ChunkRunner::new(ChunkRunnerConfig {
        chunk_size,
        max_streams: 2,
        write_coalesce_bytes: 256 * 1024,
        max_chunk_retries: 0,
        base_backoff: Duration::from_millis(5),
        max_backoff: Duration::from_millis(20),
    });

    let run1 = runner_no_retry
        .download_file(
            Arc::clone(&transport) as Arc<dyn Transport>,
            "resume.mkv",
            payload.len() as u64,
            &part_path,
            Arc::clone(&ledger1) as Arc<dyn ChunkLedger>,
        )
        .await;
    assert!(
        run1.is_err(),
        "run 1 should fail due to simulated drop with 0 retries"
    );
    assert!(!ledger1.is_complete().await.unwrap());

    // Clear remaining drops so run 2 can resume cleanly.
    state.drop_next_range_requests.store(0, Ordering::SeqCst);

    // Run 2: reopen FileChunkLedger from disk and resume only unfinished chunks.
    let ledger2 = Arc::new(
        FileChunkLedger::open_or_create(&ledger_path, payload.len() as u64, chunk_size).unwrap(),
    );
    let written_before_resume = ledger2
        .chunks()
        .await
        .unwrap()
        .iter()
        .filter(|c| c.state == ChunkState::Written)
        .count();

    let runner_resume = ChunkRunner::new(ChunkRunnerConfig {
        chunk_size,
        max_streams: 4,
        write_coalesce_bytes: 256 * 1024,
        max_chunk_retries: 3,
        base_backoff: Duration::from_millis(5),
        max_backoff: Duration::from_millis(20),
    });

    let stats = runner_resume
        .download_file(
            transport,
            "resume.mkv",
            payload.len() as u64,
            &part_path,
            Arc::clone(&ledger2) as Arc<dyn ChunkLedger>,
        )
        .await
        .unwrap();

    assert_eq!(stats.chunks_skipped_already_written, written_before_resume);
    assert_eq!(
        stats.chunks_fetched + stats.chunks_skipped_already_written,
        4
    );
    assert!(ledger2.is_complete().await.unwrap());

    let actual_bytes = std::fs::read(&part_path).unwrap();
    assert!(!actual_bytes.contains(&0u8));
    assert_eq!(
        hash_file_sequential(&part_path, HashAlgorithm::Sha256)
            .await
            .unwrap(),
        expected_sha
    );
}

#[tokio::test]
async fn rejects_server_ignoring_range_headers_as_permanent_error() {
    let payload = make_deterministic_payload(64 * 1024);
    let mut files = HashMap::new();
    files.insert("no-range.bin".to_string(), payload);

    let state = Arc::new(MockDavState {
        files,
        required_auth_header: None,
        disable_range_support: true,
        drop_next_range_requests: AtomicUsize::new(0),
        range_requests_served: AtomicUsize::new(0),
    });

    let base_url = spawn_mock_dav(state).await;
    let transport = WebDavTransport::new(WebDavConfig::new(base_url)).unwrap();

    let report = transport.probe(Some("no-range.bin")).await.unwrap();
    assert!(!report.range_supported);

    let err = match transport.fetch_range("no-range.bin", 0, 1024).await {
        Ok(_) => panic!("expected RangeNotSupported error"),
        Err(e) => e,
    };
    assert!(matches!(err, TransferError::RangeNotSupported(_)));
    assert!(err.is_permanent());
}
