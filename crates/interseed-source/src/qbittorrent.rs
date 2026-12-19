//! qBittorrent Web API v2 [`Source`] implementation (ADR-0004).

use async_trait::async_trait;
use chrono::DateTime;
use interseed_core::{Item, ItemMetadata, TransferError, TransferResult};
use reqwest::{Client, Method, StatusCode};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tracing::debug;
use url::Url;

use crate::{DiscoveredItem, RemoteFileSpec, Source};

/// Default qBittorrent torrent states considered complete and ready for sync.
pub fn default_allowed_states() -> Vec<String> {
    vec![
        "uploading".to_string(),
        "stalledUP".to_string(),
        "pausedUP".to_string(),
        "forcedUP".to_string(),
        "stoppedUP".to_string(),
    ]
}

/// Configuration for [`QBittorrentSource`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QBittorrentConfig {
    /// Base URL of the qBittorrent Web UI (e.g. `https://user.usbx.me/qbittorrent`).
    pub base_url: String,
    pub username: String,
    pub password: String,
    /// Torrent states eligible for discovery (in addition to `progress >= 1.0`).
    #[serde(default = "default_allowed_states")]
    pub allowed_states: Vec<String>,
    /// Optional exact category filter.
    #[serde(default)]
    pub category_filter: Option<String>,
    /// Optional exact tag filter (torrent must contain this tag).
    #[serde(default)]
    pub tag_filter: Option<String>,
    /// Remote Path Mapping prefix seen by qBittorrent (e.g. `/home/user/downloads/qbittorrent`).
    pub remote_path_from: String,
    /// Remote Path Mapping prefix exposed by the configured `Transport`
    /// (e.g. `/webdav/downloads/qbittorrent` or `downloads/qbittorrent`).
    pub remote_path_to: String,
    /// Optional tag applied to a torrent in qBittorrent after atomic commit
    /// (e.g. `Some("interseed-synced")`).
    #[serde(default)]
    pub post_commit_tag: Option<String>,
}

/// Discovers completed torrents via qBittorrent Web API v2, maps their `save_path`
/// to the configured `Transport` path, and optionally tags torrents on commit.
pub struct QBittorrentSource {
    config: QBittorrentConfig,
    base_url: Url,
    client: Client,
    logged_in: Mutex<bool>,
}

#[derive(Debug, Deserialize)]
struct QBitTorrentInfo {
    hash: String,
    name: String,
    #[serde(default)]
    size: i64,
    #[serde(default)]
    progress: f64,
    #[serde(default)]
    state: String,
    #[serde(default)]
    save_path: String,
    #[serde(default)]
    category: String,
    #[serde(default)]
    tags: String,
    #[serde(default)]
    tracker: Option<String>,
    #[serde(default)]
    completion_on: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct QBitTorrentFile {
    name: String,
    #[serde(default)]
    size: i64,
    #[serde(default)]
    priority: Option<i32>,
}

impl QBittorrentSource {
    /// Create a new [`QBittorrentSource`] backed by a cookie-storing `reqwest::Client`.
    pub fn new(config: QBittorrentConfig) -> TransferResult<Self> {
        let mut normalized_base = config.base_url.trim().to_string();
        if !normalized_base.ends_with('/') {
            normalized_base.push('/');
        }
        let base_url = Url::parse(&normalized_base).map_err(|err| {
            TransferError::Protocol(format!(
                "invalid qBittorrent base_url '{}': {err}",
                config.base_url
            ))
        })?;

        let client = Client::builder()
            .cookie_store(true)
            .build()
            .map_err(|err| {
                TransferError::Protocol(format!("failed to build HTTP client: {err}"))
            })?;

        Ok(Self {
            config,
            base_url,
            client,
            logged_in: Mutex::new(false),
        })
    }

    fn endpoint(&self, relative: &str) -> TransferResult<Url> {
        let rel = relative.trim_start_matches('/');
        self.base_url.join(rel).map_err(|err| {
            TransferError::Protocol(format!(
                "failed to construct qBittorrent URL '{rel}': {err}"
            ))
        })
    }

    /// Authenticate with qBittorrent via `POST /api/v2/auth/login`.
    async fn login(&self) -> TransferResult<()> {
        let url = self.endpoint("api/v2/auth/login")?;
        let resp = self
            .client
            .post(url)
            .form(&[
                ("username", self.config.username.as_str()),
                ("password", self.config.password.as_str()),
            ])
            .send()
            .await
            .map_err(map_reqwest_error)?;

        let status = resp.status();
        let body = resp.text().await.map_err(map_reqwest_error)?;

        if !status.is_success() {
            return Err(TransferError::from_http_status(
                status.as_u16(),
                format!("qBittorrent login failed: {}", body.trim()),
                None,
            ));
        }

        if body.trim() != "Ok." {
            return Err(TransferError::AuthFailed(format!(
                "qBittorrent login rejected credentials: {}",
                body.trim()
            )));
        }

        debug!("authenticated with qBittorrent Web API");
        Ok(())
    }

    async fn ensure_logged_in(&self) -> TransferResult<()> {
        let mut guard = self.logged_in.lock().await;
        if !*guard {
            self.login().await?;
            *guard = true;
        }
        Ok(())
    }

    async fn force_relogin(&self) -> TransferResult<()> {
        let mut guard = self.logged_in.lock().await;
        *guard = false;
        self.login().await?;
        *guard = true;
        Ok(())
    }

    /// Execute an authenticated request, automatically re-authenticating once on HTTP `403`.
    async fn send_authed(
        &self,
        method: Method,
        url: Url,
        form: Option<&[(&str, &str)]>,
    ) -> TransferResult<reqwest::Response> {
        self.ensure_logged_in().await?;

        for attempt in 0..2 {
            let mut req = self.client.request(method.clone(), url.clone());
            if let Some(params) = form {
                req = req.form(params);
            }
            let resp = req.send().await.map_err(map_reqwest_error)?;

            if resp.status() == StatusCode::FORBIDDEN && attempt == 0 {
                debug!(
                    url = %url,
                    "qBittorrent returned 403; re-authenticating and retrying"
                );
                self.force_relogin().await?;
                continue;
            }

            if !resp.status().is_success() {
                let status = resp.status().as_u16();
                let body = resp.text().await.unwrap_or_default();
                return Err(TransferError::from_http_status(
                    status,
                    format!("qBittorrent API {url}: {}", body.trim()),
                    None,
                ));
            }

            return Ok(resp);
        }

        Err(TransferError::AuthFailed(
            "qBittorrent authentication failed after retry".into(),
        ))
    }

    async fn fetch_torrents(&self) -> TransferResult<Vec<QBitTorrentInfo>> {
        let url = self.endpoint("api/v2/torrents/info")?;
        let resp = self.send_authed(Method::GET, url, None).await?;
        resp.json::<Vec<QBitTorrentInfo>>().await.map_err(|err| {
            TransferError::Protocol(format!("invalid qBittorrent torrents/info JSON: {err}"))
        })
    }

    async fn fetch_torrent_files(&self, hash: &str) -> TransferResult<Vec<QBitTorrentFile>> {
        let mut url = self.endpoint("api/v2/torrents/files")?;
        url.query_pairs_mut().append_pair("hash", hash);
        let resp = self.send_authed(Method::GET, url, None).await?;
        resp.json::<Vec<QBitTorrentFile>>().await.map_err(|err| {
            TransferError::Protocol(format!(
                "invalid qBittorrent torrents/files JSON for '{hash}': {err}"
            ))
        })
    }
}

#[async_trait]
impl Source for QBittorrentSource {
    fn kind(&self) -> &'static str {
        "qbittorrent"
    }

    async fn discover(&self) -> TransferResult<Vec<DiscoveredItem>> {
        let torrents = self.fetch_torrents().await?;
        let mut discovered = Vec::new();

        for torrent in torrents {
            // Only surface 100% completed torrents
            if torrent.progress < 1.0 {
                continue;
            }

            // Filter by allowed states
            if !self.config.allowed_states.is_empty()
                && !self
                    .config
                    .allowed_states
                    .iter()
                    .any(|s| s == &torrent.state)
            {
                continue;
            }

            // Filter by category
            if let Some(ref required_cat) = self.config.category_filter
                && &torrent.category != required_cat
            {
                continue;
            }

            let tags: Vec<String> = torrent
                .tags
                .split(',')
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(ToOwned::to_owned)
                .collect();

            // Filter by tag
            if let Some(ref required_tag) = self.config.tag_filter
                && !tags.iter().any(|t| t == required_tag)
            {
                continue;
            }

            let mapped_save_path = map_remote_path(
                &torrent.save_path,
                &self.config.remote_path_from,
                &self.config.remote_path_to,
            )?;

            let qbit_files = self.fetch_torrent_files(&torrent.hash).await?;
            let remote_mtime = torrent
                .completion_on
                .filter(|&ts| ts > 0)
                .and_then(|ts| DateTime::from_timestamp(ts, 0));

            let root_prefix = format!("{}/", torrent.name.trim_matches('/'));
            let mut files = Vec::with_capacity(qbit_files.len());
            let mut sum_size: u64 = 0;

            for file in qbit_files {
                // In qBittorrent, priority == 0 means "Do not download"
                if file.priority == Some(0) {
                    continue;
                }
                let file_size = u64::try_from(file.size).unwrap_or(0);
                sum_size = sum_size.saturating_add(file_size);

                let clean_name = file.name.trim_start_matches('/');
                let remote_path = join_remote_path(&mapped_save_path, clean_name);
                let relative_path = clean_name
                    .strip_prefix(&root_prefix)
                    .unwrap_or(clean_name)
                    .to_string();

                files.push(RemoteFileSpec {
                    relative_path,
                    remote_path,
                    size: file_size,
                    modified_at: remote_mtime,
                    etag: None,
                });
            }

            files.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));

            let total_size = if files.is_empty() {
                u64::try_from(torrent.size).unwrap_or(0)
            } else {
                sum_size
            };

            let remote_root =
                join_remote_path(&mapped_save_path, torrent.name.trim_start_matches('/'));

            discovered.push(DiscoveredItem {
                external_id: torrent.hash,
                name: torrent.name,
                remote_root,
                total_size,
                files,
                metadata: ItemMetadata {
                    category: (!torrent.category.is_empty()).then_some(torrent.category),
                    tags,
                    tracker: torrent.tracker.filter(|t| !t.is_empty()),
                    remote_mtime,
                    save_path: Some(torrent.save_path),
                },
            });
        }

        Ok(discovered)
    }

    async fn on_committed(&self, item: &Item) -> TransferResult<()> {
        let Some(ref tag) = self.config.post_commit_tag else {
            return Ok(());
        };
        let tag = tag.trim();
        if tag.is_empty() {
            return Ok(());
        }

        let url = self.endpoint("api/v2/torrents/addTags")?;
        let params = [("hashes", item.external_id.as_str()), ("tags", tag)];
        self.send_authed(Method::POST, url, Some(&params)).await?;
        debug!(
            hash = %item.external_id,
            tag = %tag,
            "applied post-commit tag in qBittorrent"
        );
        Ok(())
    }
}

/// Map a qBittorrent `save_path` from `remote_path_from` to `remote_path_to`.
pub fn map_remote_path(
    save_path: &str,
    remote_path_from: &str,
    remote_path_to: &str,
) -> TransferResult<String> {
    let norm_save = save_path.trim().trim_end_matches('/');
    let norm_from = remote_path_from.trim().trim_end_matches('/');
    let norm_to = remote_path_to.trim().trim_end_matches('/');

    if norm_from.is_empty() {
        return Ok(join_remote_path(norm_to, norm_save.trim_start_matches('/')));
    }

    if norm_save == norm_from {
        return Ok(norm_to.to_string());
    }

    if let Some(suffix) = norm_save
        .strip_prefix(norm_from)
        .and_then(|rest| rest.strip_prefix('/'))
    {
        return Ok(join_remote_path(norm_to, suffix));
    }

    Err(TransferError::Protocol(format!(
        "qBittorrent save_path '{save_path}' does not match remote_path_from '{remote_path_from}'"
    )))
}

fn join_remote_path(base: &str, child: &str) -> String {
    let base = base.trim_end_matches('/');
    let child = child.trim_start_matches('/');
    match (base.is_empty(), child.is_empty()) {
        (true, true) => String::new(),
        (true, false) => child.to_string(),
        (false, true) => base.to_string(),
        (false, false) => format!("{base}/{child}"),
    }
}

fn map_reqwest_error(err: reqwest::Error) -> TransferError {
    if err.is_timeout() {
        TransferError::Timeout(err.to_string())
    } else if err.is_connect() {
        TransferError::ConnectionReset(err.to_string())
    } else {
        TransferError::IoTransient(err.to_string())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::extract::{Query, State};
    use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
    use axum::response::IntoResponse;
    use axum::routing::{get, post};
    use axum::{Form, Json, Router};
    use chrono::Utc;
    use interseed_core::ItemState;
    use tokio::net::TcpListener;
    use tokio::sync::Mutex as TokioMutex;

    use super::*;

    #[test]
    fn maps_remote_paths_cleanly() {
        assert_eq!(
            map_remote_path(
                "/home/user/downloads/qbittorrent",
                "/home/user/downloads/qbittorrent",
                "/webdav/downloads/qbittorrent"
            )
            .unwrap(),
            "/webdav/downloads/qbittorrent"
        );
        assert_eq!(
            map_remote_path(
                "/home/user/downloads/qbittorrent/tv/",
                "/home/user/downloads/qbittorrent/",
                "downloads/qbittorrent/"
            )
            .unwrap(),
            "downloads/qbittorrent/tv"
        );
        assert_eq!(
            map_remote_path(
                "/home/user/downloads/qbittorrent/movies",
                "/home/user/downloads/qbittorrent",
                ""
            )
            .unwrap(),
            "movies"
        );
        assert!(
            map_remote_path(
                "/other/path/tv",
                "/home/user/downloads/qbittorrent",
                "downloads"
            )
            .is_err()
        );
    }

    struct MockQBitState {
        expected_user: String,
        expected_pass: String,
        valid_cookie: TokioMutex<String>,
        login_calls: AtomicUsize,
        added_tags: TokioMutex<Vec<(String, String)>>,
    }

    fn has_valid_cookie(headers: &HeaderMap, expected_cookie: &str) -> bool {
        headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .any(|c| c.contains(expected_cookie))
    }

    async fn handle_login(
        State(state): State<Arc<MockQBitState>>,
        Form(params): Form<HashMap<String, String>>,
    ) -> impl IntoResponse {
        let n = state.login_calls.fetch_add(1, Ordering::SeqCst) + 1;
        let user = params.get("username").map(String::as_str).unwrap_or("");
        let pass = params.get("password").map(String::as_str).unwrap_or("");
        if user == state.expected_user && pass == state.expected_pass {
            let sid = format!("SID=session-{n}");
            *state.valid_cookie.lock().await = sid.clone();
            let mut headers = HeaderMap::new();
            headers.insert(
                header::SET_COOKIE,
                HeaderValue::from_str(&format!("{sid}; Path=/")).unwrap(),
            );
            (StatusCode::OK, headers, "Ok.".to_string())
        } else {
            (StatusCode::OK, HeaderMap::new(), "Fails.".to_string())
        }
    }

    async fn handle_torrents_info(
        State(state): State<Arc<MockQBitState>>,
        headers: HeaderMap,
    ) -> impl IntoResponse {
        let cookie = state.valid_cookie.lock().await.clone();
        if !has_valid_cookie(&headers, &cookie) {
            return (StatusCode::FORBIDDEN, "Forbidden").into_response();
        }
        let payload = serde_json::json!([
            {
                "hash": "hash-completed-dir",
                "name": "Show.S01.1080p",
                "size": 3000,
                "progress": 1.0,
                "state": "stalledUP",
                "save_path": "/home/user/downloads/qbittorrent/tv",
                "category": "sonarr",
                "tags": "hd, verified",
                "tracker": "https://tracker.example/announce",
                "completion_on": 1733000000
            },
            {
                "hash": "hash-downloading",
                "name": "Incomplete.S01",
                "size": 5000,
                "progress": 0.65,
                "state": "downloading",
                "save_path": "/home/user/downloads/qbittorrent/tv",
                "category": "sonarr",
                "tags": "hd",
                "completion_on": 0
            },
            {
                "hash": "hash-wrong-state",
                "name": "Checking.S01",
                "size": 2000,
                "progress": 1.0,
                "state": "checkingUP",
                "save_path": "/home/user/downloads/qbittorrent/tv",
                "category": "sonarr",
                "tags": "hd",
                "completion_on": 1733000001
            },
            {
                "hash": "hash-wrong-cat",
                "name": "Movie.2026.mkv",
                "size": 4000,
                "progress": 1.0,
                "state": "uploading",
                "save_path": "/home/user/downloads/qbittorrent/movies",
                "category": "radarr",
                "tags": "hd",
                "completion_on": 1733000002
            }
        ]);
        (StatusCode::OK, Json(payload)).into_response()
    }

    async fn handle_torrents_files(
        State(state): State<Arc<MockQBitState>>,
        headers: HeaderMap,
        Query(params): Query<HashMap<String, String>>,
    ) -> impl IntoResponse {
        let cookie = state.valid_cookie.lock().await.clone();
        if !has_valid_cookie(&headers, &cookie) {
            return (StatusCode::FORBIDDEN, "Forbidden").into_response();
        }
        match params.get("hash").map(String::as_str) {
            Some("hash-completed-dir") => {
                let payload = serde_json::json!([
                    { "name": "Show.S01.1080p/ep01.mkv", "size": 2000, "priority": 1 },
                    { "name": "Show.S01.1080p/Subs/en.srt", "size": 250, "priority": 1 },
                    { "name": "Show.S01.1080p/skipped.txt", "size": 750, "priority": 0 }
                ]);
                (StatusCode::OK, Json(payload)).into_response()
            }
            _ => (StatusCode::NOT_FOUND, "Not Found").into_response(),
        }
    }

    async fn handle_add_tags(
        State(state): State<Arc<MockQBitState>>,
        headers: HeaderMap,
        Form(params): Form<HashMap<String, String>>,
    ) -> impl IntoResponse {
        let cookie = state.valid_cookie.lock().await.clone();
        if !has_valid_cookie(&headers, &cookie) {
            return (StatusCode::FORBIDDEN, "Forbidden").into_response();
        }
        let hashes = params.get("hashes").cloned().unwrap_or_default();
        let tags = params.get("tags").cloned().unwrap_or_default();
        state.added_tags.lock().await.push((hashes, tags));
        (StatusCode::OK, "").into_response()
    }

    async fn spawn_mock_qbit() -> (String, Arc<MockQBitState>) {
        let state = Arc::new(MockQBitState {
            expected_user: "admin".into(),
            expected_pass: "secret".into(),
            valid_cookie: TokioMutex::new(String::new()),
            login_calls: AtomicUsize::new(0),
            added_tags: TokioMutex::new(Vec::new()),
        });

        let app = Router::new()
            .route("/api/v2/auth/login", post(handle_login))
            .route("/api/v2/torrents/info", get(handle_torrents_info))
            .route("/api/v2/torrents/files", get(handle_torrents_files))
            .route("/api/v2/torrents/addTags", post(handle_add_tags))
            .with_state(state.clone());

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        (format!("http://{addr}"), state)
    }

    #[tokio::test]
    async fn discovers_completed_torrents_maps_paths_reauths_and_tags_on_commit() {
        let (base_url, state) = spawn_mock_qbit().await;

        let config = QBittorrentConfig {
            base_url,
            username: "admin".into(),
            password: "secret".into(),
            allowed_states: default_allowed_states(),
            category_filter: Some("sonarr".into()),
            tag_filter: Some("hd".into()),
            remote_path_from: "/home/user/downloads/qbittorrent".into(),
            remote_path_to: "downloads/qbittorrent".into(),
            post_commit_tag: Some("interseed-synced".into()),
        };

        let source = QBittorrentSource::new(config).unwrap();
        assert_eq!(source.kind(), "qbittorrent");

        let items = source.discover().await.unwrap();
        assert_eq!(state.login_calls.load(Ordering::SeqCst), 1);
        assert_eq!(items.len(), 1);

        let item = &items[0];
        assert_eq!(item.external_id, "hash-completed-dir");
        assert_eq!(item.name, "Show.S01.1080p");
        assert_eq!(item.remote_root, "downloads/qbittorrent/tv/Show.S01.1080p");
        // priority == 0 file (750 bytes) excluded -> 2000 + 250 = 2250
        assert_eq!(item.total_size, 2250);
        assert_eq!(item.metadata.category.as_deref(), Some("sonarr"));
        assert_eq!(item.metadata.tags, vec!["hd", "verified"]);
        assert_eq!(
            item.metadata.save_path.as_deref(),
            Some("/home/user/downloads/qbittorrent/tv")
        );
        assert_eq!(item.files.len(), 2);
        assert_eq!(item.files[0].relative_path, "Subs/en.srt");
        assert_eq!(
            item.files[0].remote_path,
            "downloads/qbittorrent/tv/Show.S01.1080p/Subs/en.srt"
        );
        assert_eq!(item.files[1].relative_path, "ep01.mkv");
        assert_eq!(
            item.files[1].remote_path,
            "downloads/qbittorrent/tv/Show.S01.1080p/ep01.mkv"
        );

        // Simulate session expiry on qBittorrent -> on_committed should 403, re-login, and succeed
        *state.valid_cookie.lock().await = "SID=expired-rotated".into();

        let committed_item = Item {
            id: "item-1".into(),
            profile_id: "profile-1".into(),
            external_id: "hash-completed-dir".into(),
            name: "Show.S01.1080p".into(),
            remote_root: item.remote_root.clone(),
            state: ItemState::Committed,
            priority: 0,
            total_size: item.total_size,
            bytes_downloaded: item.total_size,
            destination_override: None,
            auto_extract_override: None,
            error_message: None,
            metadata: item.metadata.clone(),
            discovered_at: Utc::now(),
            queued_at: Some(Utc::now()),
            committed_at: Some(Utc::now()),
            updated_at: Utc::now(),
        };

        source.on_committed(&committed_item).await.unwrap();
        assert_eq!(state.login_calls.load(Ordering::SeqCst), 2);
        assert_eq!(
            *state.added_tags.lock().await,
            vec![(
                "hash-completed-dir".to_string(),
                "interseed-synced".to_string()
            )]
        );
    }

    #[tokio::test]
    async fn bad_credentials_fail_with_auth_error() {
        let (base_url, _state) = spawn_mock_qbit().await;
        let config = QBittorrentConfig {
            base_url,
            username: "admin".into(),
            password: "wrong".into(),
            allowed_states: default_allowed_states(),
            category_filter: None,
            tag_filter: None,
            remote_path_from: "/downloads".into(),
            remote_path_to: "downloads".into(),
            post_commit_tag: None,
        };
        let source = QBittorrentSource::new(config).unwrap();
        let err = source.discover().await.unwrap_err();
        assert!(matches!(err, TransferError::AuthFailed(_)));
    }
}
