use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures_util::TryStreamExt;
use percent_encoding::{AsciiSet, CONTROLS, percent_decode_str, utf8_percent_encode};
use quick_xml::Reader;
use quick_xml::events::Event;
use reqwest::header::{
    ACCEPT_RANGES, CONTENT_LENGTH, ETAG, HeaderMap, HeaderValue, LAST_MODIFIED, RANGE, RETRY_AFTER,
    SERVER,
};
use reqwest::{Client, Method, RequestBuilder, StatusCode};
use url::Url;

use interseed_core::{
    BoxByteStream, ProbeReport, RemoteEntry, TransferError, TransferResult, Transport,
    TransportCapabilities,
};

/// Characters to percent-encode in individual URL path segments.
const PATH_SEGMENT_ENCODE_SET: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'`')
    .add(b'{')
    .add(b'}')
    .add(b'[')
    .add(b']')
    .add(b'+');

/// HTTP protocol selection for [`WebDavTransport`] (used to benchmark HTTP/1.1 vs HTTP/2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HttpVersionMode {
    /// Allow reqwest/ALPN to negotiate HTTP/2 or HTTP/1.1 automatically.
    #[default]
    Auto,
    /// Force HTTP/1.1 connection pooling.
    Http1Only,
    /// Prefer HTTP/2 with adaptive flow control (falls back only on plain HTTP unless prior knowledge).
    Http2Adaptive,
}

/// Authentication mechanism for [`WebDavTransport`].
#[derive(Debug, Clone, Default)]
pub enum WebDavAuth {
    #[default]
    None,
    Basic {
        username: String,
        password: String,
    },
    Bearer {
        token: String,
    },
}

/// Configuration for [`WebDavTransport`].
#[derive(Debug, Clone)]
pub struct WebDavConfig {
    /// Base URL of the WebDAV root (e.g. `https://<user>.<host>.usbx.me/webdav`).
    pub base_url: String,
    pub auth: WebDavAuth,
    pub http_version: HttpVersionMode,
    pub connect_timeout: Duration,
    /// Idle read timeout between incoming response body chunks.
    pub read_timeout: Duration,
    pub pool_max_idle_per_host: usize,
    pub accept_invalid_certs: bool,
}

impl WebDavConfig {
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            auth: WebDavAuth::None,
            http_version: HttpVersionMode::Auto,
            connect_timeout: Duration::from_secs(15),
            read_timeout: Duration::from_secs(60),
            pool_max_idle_per_host: 16,
            accept_invalid_certs: false,
        }
    }
}

/// Multi-range HTTPS/WebDAV transport built on `reqwest` + `rustls-tls` (ADR-0002).
#[derive(Debug, Clone)]
pub struct WebDavTransport {
    client: Client,
    base_url: Url,
    auth: WebDavAuth,
    http_version: HttpVersionMode,
}

impl WebDavTransport {
    pub fn new(config: WebDavConfig) -> TransferResult<Self> {
        let mut normalized_base = config.base_url.trim().to_string();
        if !normalized_base.ends_with('/') {
            normalized_base.push('/');
        }
        let base_url = Url::parse(&normalized_base)
            .map_err(|e| TransferError::Protocol(format!("invalid WebDAV base_url: {e}")))?;

        let mut builder = Client::builder()
            .use_rustls_tls()
            .connect_timeout(config.connect_timeout)
            .read_timeout(config.read_timeout)
            .pool_max_idle_per_host(config.pool_max_idle_per_host)
            .danger_accept_invalid_certs(config.accept_invalid_certs)
            .user_agent(concat!("interseed/", env!("CARGO_PKG_VERSION")));

        match config.http_version {
            HttpVersionMode::Auto => {}
            HttpVersionMode::Http1Only => {
                builder = builder.http1_only();
            }
            HttpVersionMode::Http2Adaptive => {
                builder = builder.http2_adaptive_window(true);
            }
        }

        let client = builder
            .build()
            .map_err(|e| TransferError::Protocol(format!("failed to build HTTP client: {e}")))?;

        Ok(Self {
            client,
            base_url,
            auth: config.auth,
            http_version: config.http_version,
        })
    }

    pub fn http_version_mode(&self) -> HttpVersionMode {
        self.http_version
    }

    fn apply_auth(&self, req: RequestBuilder) -> RequestBuilder {
        match &self.auth {
            WebDavAuth::None => req,
            WebDavAuth::Basic { username, password } => req.basic_auth(username, Some(password)),
            WebDavAuth::Bearer { token } => req.bearer_auth(token),
        }
    }

    fn build_url(&self, remote_path: &str) -> TransferResult<Url> {
        let trimmed = remote_path.trim_start_matches('/');
        if trimmed.is_empty() {
            return Ok(self.base_url.clone());
        }
        let encoded = trimmed
            .split('/')
            .filter(|s| !s.is_empty())
            .map(|seg| utf8_percent_encode(seg, PATH_SEGMENT_ENCODE_SET).to_string())
            .collect::<Vec<_>>()
            .join("/");

        self.base_url.join(&encoded).map_err(|e| {
            TransferError::Protocol(format!("failed to join WebDAV path '{remote_path}': {e}"))
        })
    }

    fn parse_retry_after(headers: &HeaderMap) -> Option<Duration> {
        headers
            .get(RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u64>().ok())
            .map(Duration::from_secs)
    }

    fn map_reqwest_error(err: reqwest::Error, context: &str) -> TransferError {
        if err.is_timeout() {
            TransferError::Timeout(format!("{context}: {err}"))
        } else if err.is_connect() || err.is_body() || err.is_request() {
            TransferError::ConnectionReset(format!("{context}: {err}"))
        } else {
            TransferError::IoTransient(format!("{context}: {err}"))
        }
    }

    fn sanitized_url(url: &Url) -> String {
        let mut clean = url.clone();
        let _ = clean.set_username("");
        let _ = clean.set_password(None);
        clean.to_string()
    }

    async fn list_dir_autoindex(
        &self,
        remote_path: &str,
        dir_url: &Url,
    ) -> TransferResult<Vec<RemoteEntry>> {
        let resp = self
            .apply_auth(self.client.get(dir_url.clone()))
            .send()
            .await
            .map_err(|e| Self::map_reqwest_error(e, "HTTPS autoindex GET"))?;

        let status = resp.status();
        if !status.is_success() {
            return Err(TransferError::from_http_status(
                status.as_u16(),
                format!("GET autoindex {remote_path}"),
                Self::parse_retry_after(resp.headers()),
            ));
        }

        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();

        let body = resp
            .text()
            .await
            .map_err(|e| Self::map_reqwest_error(e, "HTTPS autoindex body"))?;

        if !content_type.contains("html") && !body.to_ascii_lowercase().contains("<a ") {
            return Err(TransferError::Protocol(format!(
                "endpoint returned HTTP 405 to PROPFIND and did not return an HTML directory listing on GET {}",
                Self::sanitized_url(dir_url)
            )));
        }

        Ok(parse_autoindex_html(&body, &self.base_url, dir_url))
    }

    /// Walk a small bounded number of directories from root to locate a real
    /// non-empty file for verifying HTTP `206 Partial Content` range support.
    async fn find_sample_file(&self, max_dirs: usize) -> Option<String> {
        let mut queue = std::collections::VecDeque::new();
        let mut visited = std::collections::HashSet::new();
        queue.push_back(String::new());
        visited.insert(String::new());

        let mut inspected = 0usize;
        while let Some(dir) = queue.pop_front() {
            if inspected >= max_dirs {
                break;
            }
            inspected += 1;

            let Ok(entries) = self.list_dir(&dir).await else {
                continue;
            };
            if let Some(file) = entries.iter().find(|e| !e.is_dir && e.size > 0) {
                return Some(file.path.clone());
            }
            for entry in entries {
                if entry.is_dir && visited.insert(entry.path.clone()) {
                    queue.push_back(entry.path);
                }
            }
        }
        None
    }

    async fn test_range_on_path(&self, path: &str) -> TransferResult<bool> {
        let url = self.build_url(path)?;
        let resp = self
            .apply_auth(self.client.get(url.clone()).header(RANGE, "bytes=0-0"))
            .send()
            .await
            .map_err(|e| Self::map_reqwest_error(e, "WebDAV range probe"))?;

        match resp.status() {
            StatusCode::PARTIAL_CONTENT => Ok(true),
            StatusCode::OK => Ok(false),
            StatusCode::RANGE_NOT_SATISFIABLE => {
                // Empty file (0 bytes) still indicates the server processes Range headers.
                Ok(true)
            }
            status => Err(TransferError::from_http_status(
                status.as_u16(),
                format!("range probe on {}", Self::sanitized_url(&url)),
                Self::parse_retry_after(resp.headers()),
            )),
        }
    }
}

#[async_trait]
impl Transport for WebDavTransport {
    fn kind(&self) -> &'static str {
        "webdav"
    }

    fn capabilities(&self) -> TransportCapabilities {
        TransportCapabilities {
            supports_range: true,
            supports_listing: true,
            supports_resume: true,
            max_recommended_streams: 8,
        }
    }

    async fn probe(&self, sample_path: Option<&str>) -> TransferResult<ProbeReport> {
        let started = Instant::now();
        let propfind = Method::from_bytes(b"PROPFIND")
            .map_err(|e| TransferError::Protocol(format!("invalid PROPFIND method: {e}")))?;

        let resp = self
            .apply_auth(
                self.client
                    .request(propfind, self.base_url.clone())
                    .header("Depth", "0"),
            )
            .send()
            .await
            .map_err(|e| Self::map_reqwest_error(e, "WebDAV probe"))?;

        let latency_ms = started.elapsed().as_millis() as u64;
        let status = resp.status();
        let server_banner = resp
            .headers()
            .get(SERVER)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let accept_ranges_header = resp
            .headers()
            .get(ACCEPT_RANGES)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.eq_ignore_ascii_case("bytes"))
            .unwrap_or(false);

        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            return Err(TransferError::AuthFailed(format!(
                "WebDAV authentication rejected (HTTP {})",
                status.as_u16()
            )));
        }

        let mut details = Vec::new();
        let mut propfind_supported = true;

        if status == StatusCode::METHOD_NOT_ALLOWED {
            // Plain HTTPS file server (e.g. Ultra.cc nginx HTTP Access without WebDAV module):
            // fall back to HEAD so we still verify auth, HTTP version, and 206 Range support.
            propfind_supported = false;
            details.push(format!(
                "PROPFIND Depth:0 returned HTTP 405 ({:?}) — falling back to plain HTTPS HEAD/Range mode",
                resp.version()
            ));

            let head_resp = self
                .apply_auth(self.client.head(self.base_url.clone()))
                .send()
                .await
                .map_err(|e| Self::map_reqwest_error(e, "HTTPS HEAD root probe"))?;

            let head_status = head_resp.status();
            if head_status == StatusCode::UNAUTHORIZED || head_status == StatusCode::FORBIDDEN {
                return Err(TransferError::AuthFailed(format!(
                    "HTTPS authentication rejected (HTTP {})",
                    head_status.as_u16()
                )));
            }
            if !head_status.is_success() {
                return Err(TransferError::from_http_status(
                    head_status.as_u16(),
                    "HTTPS HEAD root probe",
                    Self::parse_retry_after(head_resp.headers()),
                ));
            }
            details.push(format!(
                "HEAD root returned HTTP {} ({:?})",
                head_status.as_u16(),
                head_resp.version()
            ));
        } else if !status.is_success() && status != StatusCode::MULTI_STATUS {
            return Err(TransferError::from_http_status(
                status.as_u16(),
                "WebDAV root probe",
                Self::parse_retry_after(resp.headers()),
            ));
        } else {
            details.push(format!(
                "PROPFIND Depth:0 returned HTTP {} ({:?})",
                status.as_u16(),
                resp.version()
            ));
        }

        let range_supported = if let Some(path) = sample_path {
            let ok = self.test_range_on_path(path).await?;
            details.push(format!(
                "Range bytes=0-0 on '{path}': {}",
                if ok {
                    "206 Partial Content OK"
                } else {
                    "NOT supported (got 200 OK)"
                }
            ));
            ok
        } else if let Some(file_path) = self.find_sample_file(12).await {
            if !propfind_supported {
                details.push("HTTPS HTML autoindex fallback active for directory listing".into());
            }
            let ok = self.test_range_on_path(&file_path).await?;
            details.push(format!(
                "Range bytes=0-0 on '{file_path}': {}",
                if ok {
                    "206 Partial Content OK"
                } else {
                    "NOT supported (got 200 OK)"
                }
            ));
            ok
        } else {
            details.push(
                "No non-empty file found within probe depth for 206 test; fell back to Accept-Ranges header"
                    .into(),
            );
            accept_ranges_header
        };

        Ok(ProbeReport {
            transport_kind: self.kind().to_string(),
            reachable: true,
            auth_ok: true,
            range_supported,
            server_banner,
            latency_ms,
            details,
        })
    }

    async fn list_dir(&self, remote_path: &str) -> TransferResult<Vec<RemoteEntry>> {
        let mut url = self.build_url(remote_path)?;
        if !url.path().ends_with('/') {
            let mut p = url.path().to_string();
            p.push('/');
            url.set_path(&p);
        }

        let propfind = Method::from_bytes(b"PROPFIND")
            .map_err(|e| TransferError::Protocol(format!("invalid PROPFIND method: {e}")))?;

        const PROPFIND_BODY: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<d:propfind xmlns:d="DAV:">
  <d:prop>
    <d:resourcetype/>
    <d:getcontentlength/>
    <d:getlastmodified/>
    <d:getetag/>
  </d:prop>
</d:propfind>"#;

        let resp = self
            .apply_auth(
                self.client
                    .request(propfind, url.clone())
                    .header("Depth", "1")
                    .header("Content-Type", "application/xml; charset=utf-8")
                    .body(PROPFIND_BODY),
            )
            .send()
            .await
            .map_err(|e| Self::map_reqwest_error(e, "WebDAV PROPFIND"))?;

        let status = resp.status();
        if status == StatusCode::METHOD_NOT_ALLOWED || status == StatusCode::NOT_IMPLEMENTED {
            tracing::debug!(
                path = %remote_path,
                status = %status.as_u16(),
                "PROPFIND not allowed; falling back to HTTPS HTML autoindex"
            );
            return self.list_dir_autoindex(remote_path, &url).await;
        }
        if status != StatusCode::MULTI_STATUS && !status.is_success() {
            return Err(TransferError::from_http_status(
                status.as_u16(),
                format!("PROPFIND {remote_path}"),
                Self::parse_retry_after(resp.headers()),
            ));
        }

        let body = resp
            .text()
            .await
            .map_err(|e| Self::map_reqwest_error(e, "WebDAV PROPFIND body"))?;

        parse_propfind_xml(&body, &self.base_url, &url)
    }

    async fn stat(&self, remote_path: &str) -> TransferResult<RemoteEntry> {
        let url = self.build_url(remote_path)?;
        let resp = self
            .apply_auth(self.client.head(url.clone()))
            .send()
            .await
            .map_err(|e| Self::map_reqwest_error(e, "WebDAV HEAD"))?;

        let status = resp.status();
        if !status.is_success() {
            return Err(TransferError::from_http_status(
                status.as_u16(),
                format!("HEAD {}", Self::sanitized_url(&url)),
                Self::parse_retry_after(resp.headers()),
            ));
        }

        let size = resp
            .headers()
            .get(CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);

        let modified_at = resp
            .headers()
            .get(LAST_MODIFIED)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_http_date);

        let etag = resp
            .headers()
            .get(ETAG)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.trim_matches('"').to_string());

        Ok(RemoteEntry {
            path: remote_path.trim_start_matches('/').to_string(),
            is_dir: remote_path.ends_with('/'),
            size,
            modified_at,
            etag,
        })
    }

    async fn fetch_range(
        &self,
        remote_path: &str,
        offset: u64,
        length: u64,
    ) -> TransferResult<BoxByteStream> {
        if length == 0 {
            return Ok(Box::pin(futures_util::stream::empty()));
        }

        let end = offset
            .checked_add(length)
            .and_then(|v| v.checked_sub(1))
            .ok_or_else(|| TransferError::Protocol("byte range overflow".into()))?;

        let url = self.build_url(remote_path)?;
        let range_value = format!("bytes={offset}-{end}");
        let range_header = HeaderValue::from_str(&range_value)
            .map_err(|e| TransferError::Protocol(format!("invalid Range header: {e}")))?;

        let resp = self
            .apply_auth(self.client.get(url).header(RANGE, range_header))
            .send()
            .await
            .map_err(|e| Self::map_reqwest_error(e, "WebDAV GET Range"))?;

        let status = resp.status();
        if status == StatusCode::OK {
            return Err(TransferError::RangeNotSupported(format!(
                "GET {remote_path} with {range_value} returned 200 OK instead of 206 Partial Content"
            )));
        }
        if status != StatusCode::PARTIAL_CONTENT {
            return Err(TransferError::from_http_status(
                status.as_u16(),
                format!("GET {remote_path} ({range_value})"),
                Self::parse_retry_after(resp.headers()),
            ));
        }

        if let Some(cl) = resp
            .headers()
            .get(CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok())
            && cl != length
        {
            return Err(TransferError::Protocol(format!(
                "server Content-Length {cl} != requested range length {length} for {remote_path}"
            )));
        }

        let stream = resp
            .bytes_stream()
            .map_err(|e| Self::map_reqwest_error(e, "WebDAV range body stream"));

        Ok(Box::pin(stream))
    }
}

fn parse_http_date(raw: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc2822(raw)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
        .or_else(|| {
            DateTime::parse_from_rfc3339(raw)
                .ok()
                .map(|dt| dt.with_timezone(&Utc))
        })
}

fn local_name(name: &[u8]) -> &[u8] {
    match name.iter().rposition(|&b| b == b':') {
        Some(pos) => &name[pos + 1..],
        None => name,
    }
}

fn normalize_href_to_relative(href: &str, base_url: &Url) -> Option<String> {
    let resolved = base_url.join(href).ok()?;
    let base_path = base_url.path().trim_end_matches('/');
    let resolved_path = resolved.path();
    let decoded = percent_decode_str(resolved_path).decode_utf8().ok()?;
    let decoded_base = percent_decode_str(base_path).decode_utf8().ok()?;

    let rel = if !decoded_base.is_empty() && decoded.starts_with(decoded_base.as_ref()) {
        &decoded[decoded_base.len()..]
    } else {
        decoded.as_ref()
    };

    Some(rel.trim_matches('/').to_string())
}

fn parse_propfind_xml(
    xml: &str,
    base_url: &Url,
    requested_url: &Url,
) -> TransferResult<Vec<RemoteEntry>> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let requested_rel =
        normalize_href_to_relative(requested_url.path(), base_url).unwrap_or_default();

    let mut entries = Vec::new();
    let mut in_response = false;
    let mut current_tag: Option<Vec<u8>> = None;

    let mut href = String::new();
    let mut is_dir = false;
    let mut size = 0u64;
    let mut modified_at: Option<DateTime<Utc>> = None;
    let mut etag: Option<String> = None;

    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let tag = local_name(e.name().as_ref()).to_ascii_lowercase();
                if tag == b"response" {
                    in_response = true;
                    href.clear();
                    is_dir = false;
                    size = 0;
                    modified_at = None;
                    etag = None;
                } else if in_response {
                    if tag == b"collection" {
                        is_dir = true;
                    }
                    current_tag = Some(tag);
                }
            }
            Ok(Event::Empty(e)) => {
                if in_response {
                    let tag = local_name(e.name().as_ref()).to_ascii_lowercase();
                    if tag == b"collection" {
                        is_dir = true;
                    }
                }
            }
            Ok(Event::Text(e)) => {
                if in_response && let Some(tag) = current_tag.as_deref() {
                    let text = e.unescape().map_err(|err| {
                        TransferError::Protocol(format!("XML unescape error: {err}"))
                    })?;
                    match tag {
                        b"href" => href.push_str(&text),
                        b"getcontentlength" => {
                            if let Ok(parsed) = text.trim().parse::<u64>() {
                                size = parsed;
                            }
                        }
                        b"getlastmodified" => {
                            modified_at = parse_http_date(text.trim());
                        }
                        b"getetag" => {
                            etag = Some(text.trim().trim_matches('"').to_string());
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::End(e)) => {
                let tag = local_name(e.name().as_ref()).to_ascii_lowercase();
                if tag == b"response" && in_response {
                    in_response = false;
                    if let Some(rel) = normalize_href_to_relative(&href, base_url)
                        && rel != requested_rel
                        && !rel.is_empty()
                    {
                        entries.push(RemoteEntry {
                            path: rel,
                            is_dir: is_dir || href.ends_with('/'),
                            size,
                            modified_at,
                            etag: etag.take(),
                        });
                    }
                }
                current_tag = None;
            }
            Ok(Event::Eof) => break,
            Err(err) => {
                return Err(TransferError::Protocol(format!(
                    "failed to parse WebDAV PROPFIND XML: {err}"
                )));
            }
            _ => {}
        }
        buf.clear();
    }

    Ok(entries)
}

/// Parses standard nginx / Apache / Caddy HTML directory listings (`autoindex`)
/// as a fallback when an HTTPS endpoint returns HTTP 405 to WebDAV `PROPFIND`.
fn parse_autoindex_html(html: &str, base_url: &Url, requested_url: &Url) -> Vec<RemoteEntry> {
    let requested_rel =
        normalize_href_to_relative(requested_url.path(), base_url).unwrap_or_default();
    let expected_prefix = if requested_rel.is_empty() {
        String::new()
    } else {
        format!("{requested_rel}/")
    };

    let mut entries = Vec::new();
    let mut seen = std::collections::HashSet::new();

    for line in html.lines() {
        let mut cursor = line;
        while let Some((href, after_close)) = extract_next_anchor(cursor) {
            cursor = after_close;
            let trimmed = href.trim();
            if trimmed.is_empty()
                || trimmed.starts_with('?')
                || trimmed.starts_with('#')
                || trimmed == "."
                || trimmed == "./"
                || trimmed == ".."
                || trimmed == "../"
                || trimmed.starts_with("javascript:")
                || trimmed.starts_with("mailto:")
            {
                continue;
            }

            let Ok(resolved) = requested_url.join(trimmed) else {
                continue;
            };
            if resolved.scheme() != base_url.scheme()
                || resolved.host_str() != base_url.host_str()
                || resolved.port_or_known_default() != base_url.port_or_known_default()
            {
                continue;
            }
            if resolved.query().is_some() || resolved.fragment().is_some() {
                continue;
            }

            let Some(rel) = normalize_href_to_relative(resolved.path(), base_url) else {
                continue;
            };
            if rel.is_empty() || rel == requested_rel {
                continue;
            }
            // Only keep direct children inside `requested_rel` (skip parent links).
            let Some(child_rest) = rel.strip_prefix(&expected_prefix) else {
                continue;
            };
            if child_rest.is_empty() || child_rest.contains('/') {
                continue;
            }
            if !seen.insert(rel.clone()) {
                continue;
            }

            let is_dir = resolved.path().ends_with('/');
            let (modified_at, size) = if is_dir {
                let (dt, _) = parse_autoindex_line_meta(after_close);
                (dt, 0)
            } else {
                parse_autoindex_line_meta(after_close)
            };

            entries.push(RemoteEntry {
                path: rel,
                is_dir,
                size,
                modified_at,
                etag: None,
            });
        }
    }

    entries
}

/// Finds the next `<a ... href="...">...</a>` in `s`, returning `(href, remainder_after_</a>)`.
fn extract_next_anchor(s: &str) -> Option<(String, &str)> {
    let lower = s.to_ascii_lowercase();
    let a_start = lower.find("<a ")?;
    let tag_end_rel = lower[a_start..].find('>')?;
    let tag_slice = &s[a_start..a_start + tag_end_rel];
    let tag_lower = &lower[a_start..a_start + tag_end_rel];

    let href_pos = tag_lower.find("href=")?;
    let after_eq = tag_slice[href_pos + 5..].trim_start();
    let (href, _) = if let Some(rest) = after_eq.strip_prefix('"') {
        let end = rest.find('"')?;
        (&rest[..end], &rest[end + 1..])
    } else if let Some(rest) = after_eq.strip_prefix('\'') {
        let end = rest.find('\'')?;
        (&rest[..end], &rest[end + 1..])
    } else {
        let end = after_eq
            .find(|c: char| c.is_ascii_whitespace() || c == '>')
            .unwrap_or(after_eq.len());
        (&after_eq[..end], &after_eq[end..])
    };

    let after_open = &s[a_start + tag_end_rel + 1..];
    let after_close = match after_open.to_ascii_lowercase().find("</a>") {
        Some(idx) => &after_open[idx + 4..],
        None => after_open,
    };

    Some((html_unescape_basic(href), after_close))
}

fn html_unescape_basic(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

/// Extracts optional `(modified_at, size_bytes)` from the trailing columns of an
/// nginx or Apache autoindex line after `</a>`.
fn parse_autoindex_line_meta(tail: &str) -> (Option<DateTime<Utc>>, u64) {
    // Strip any inline HTML tags (e.g. `</td><td align="right">`) into whitespace.
    let mut plain = String::with_capacity(tail.len());
    let mut in_tag = false;
    for ch in tail.chars() {
        match ch {
            '<' => {
                in_tag = true;
                plain.push(' ');
            }
            '>' => in_tag = false,
            _ if !in_tag => plain.push(ch),
            _ => {}
        }
    }

    let tokens: Vec<&str> = plain.split_whitespace().collect();
    let mut modified_at: Option<DateTime<Utc>> = None;
    let mut size: u64 = 0;

    // Look for adjacent date + time tokens:
    // - nginx:  `17-Dec-2026` `14:32`
    // - apache: `2026-12-17` `14:32`
    let mut date_end_idx = 0usize;
    for i in 0..tokens.len().saturating_sub(1) {
        let candidate = format!("{} {}", tokens[i], tokens[i + 1]);
        if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(&candidate, "%d-%b-%Y %H:%M")
            .or_else(|_| chrono::NaiveDateTime::parse_from_str(&candidate, "%Y-%m-%d %H:%M"))
            .or_else(|_| chrono::NaiveDateTime::parse_from_str(&candidate, "%d-%b-%Y %H:%M:%S"))
            .or_else(|_| chrono::NaiveDateTime::parse_from_str(&candidate, "%Y-%m-%d %H:%M:%S"))
        {
            modified_at = Some(DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc));
            date_end_idx = i + 2;
            break;
        }
    }

    for tok in &tokens[date_end_idx..] {
        if *tok == "-" {
            continue;
        }
        if let Some(parsed) = parse_human_size(tok) {
            size = parsed;
            break;
        }
    }

    (modified_at, size)
}

fn parse_human_size(tok: &str) -> Option<u64> {
    if let Ok(exact) = tok.parse::<u64>() {
        return Some(exact);
    }
    let upper = tok.to_ascii_uppercase();
    let (num_str, mult): (&str, f64) = if let Some(s) = upper
        .strip_suffix("TIB")
        .or_else(|| upper.strip_suffix('T'))
    {
        (s, 1024.0 * 1024.0 * 1024.0 * 1024.0)
    } else if let Some(s) = upper
        .strip_suffix("GIB")
        .or_else(|| upper.strip_suffix('G'))
    {
        (s, 1024.0 * 1024.0 * 1024.0)
    } else if let Some(s) = upper
        .strip_suffix("MIB")
        .or_else(|| upper.strip_suffix('M'))
    {
        (s, 1024.0 * 1024.0)
    } else if let Some(s) = upper
        .strip_suffix("KIB")
        .or_else(|| upper.strip_suffix('K'))
    {
        (s, 1024.0)
    } else {
        let s = upper.strip_suffix('B')?;
        (s, 1.0)
    };

    let val: f64 = num_str.parse().ok()?;
    if val.is_finite() && val >= 0.0 {
        Some((val * mult).round() as u64)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nginx_propfind_multistatus_xml() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<D:multistatus xmlns:D="DAV:">
  <D:response>
    <D:href>/webdav/movies/</D:href>
    <D:propstat>
      <D:prop>
        <D:resourcetype><D:collection/></D:resourcetype>
      </D:prop>
    </D:propstat>
  </D:response>
  <D:response>
    <D:href>/webdav/movies/Test%20Movie%20%5B2160p%5D.mkv</D:href>
    <D:propstat>
      <D:prop>
        <D:resourcetype/>
        <D:getcontentlength>4294967296</D:getcontentlength>
        <D:getlastmodified>Wed, 16 Dec 2026 12:00:00 GMT</D:getlastmodified>
        <D:getetag>"abc123"</D:getetag>
      </D:prop>
    </D:propstat>
  </D:response>
  <D:response>
    <D:href>/webdav/movies/Subs/</D:href>
    <D:propstat>
      <D:prop>
        <D:resourcetype><D:collection/></D:resourcetype>
      </D:prop>
    </D:propstat>
  </D:response>
</D:multistatus>"#;

        let base = Url::parse("https://slot.usbx.me/webdav/").unwrap();
        let req = Url::parse("https://slot.usbx.me/webdav/movies/").unwrap();
        let entries = parse_propfind_xml(xml, &base, &req).unwrap();

        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].path, "movies/Test Movie [2160p].mkv");
        assert!(!entries[0].is_dir);
        assert_eq!(entries[0].size, 4_294_967_296);
        assert_eq!(entries[0].etag.as_deref(), Some("abc123"));
        assert!(entries[0].modified_at.is_some());

        assert_eq!(entries[1].path, "movies/Subs");
        assert!(entries[1].is_dir);
    }

    #[test]
    fn parses_nginx_autoindex_html_fallback() {
        let html = r#"<html>
<head><title>Index of /downloads/qbittorrent/</title></head>
<body>
<h1>Index of /downloads/qbittorrent/</h1><hr><pre><a href="../">../</a>
<a href="TV%20Show%20S01/">TV Show S01/</a>                                       17-Dec-2026 14:30                   -
<a href="Movie.2026.%5B1080p%5D.mkv">Movie.2026.[1080p].mkv</a>                             17-Dec-2026 14:32          4294967296
</pre><hr></body>
</html>"#;

        let base = Url::parse("https://slot.usbx.me/downloads/").unwrap();
        let req = Url::parse("https://slot.usbx.me/downloads/qbittorrent/").unwrap();
        let entries = parse_autoindex_html(html, &base, &req);

        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].path, "qbittorrent/TV Show S01");
        assert!(entries[0].is_dir);
        assert_eq!(entries[0].size, 0);
        assert!(entries[0].modified_at.is_some());

        assert_eq!(entries[1].path, "qbittorrent/Movie.2026.[1080p].mkv");
        assert!(!entries[1].is_dir);
        assert_eq!(entries[1].size, 4_294_967_296);
        assert!(entries[1].modified_at.is_some());
    }

    #[test]
    fn parses_apache_table_autoindex_html_and_skips_sort_links() {
        let html = r#"<table>
<tr><th><a href="?C=N;O=D">Name</a></th><th><a href="?C=M;O=A">Last modified</a></th></tr>
<tr><td><a href="/downloads/">Parent Directory</a></td><td>&nbsp;</td><td align="right">  - </td></tr>
<tr><td><a href="Archive%201.rar">Archive 1.rar</a></td><td align="right">2026-12-17 09:15  </td><td align="right"> 2.5M</td></tr>
</table>"#;

        let base = Url::parse("https://slot.usbx.me/downloads/").unwrap();
        let req = Url::parse("https://slot.usbx.me/downloads/sub/").unwrap();
        let entries = parse_autoindex_html(html, &base, &req);

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, "sub/Archive 1.rar");
        assert!(!entries[0].is_dir);
        assert_eq!(entries[0].size, 2_621_440);
        assert!(entries[0].modified_at.is_some());
    }
}
