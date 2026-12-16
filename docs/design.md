# interseed — Design Document & Architecture Specification

> **Status:** v0.2 (Design Stress-Tested — All Foundational ADRs Accepted)  
> **Primary Target Environment:** Ultra.cc seedbox (qBittorrent + Nginx WebDAV/HTTPS + SSH) → Homelab behind VPN (`mergerfs` media pool + native staging disk + Sonarr/Radarr/Plex)  
> **Secondary Goal:** General-purpose, open-source SeedSync successor with clean pluggable interfaces for other seedboxes, transports, and torrent clients.

---

## 1. Motivation & Problem Statement

SeedSync (Python + Angular + `lftp` subprocess wrapper) is effectively unmaintained and suffers from structural design flaws that surface on modern high-speed, high-latency WAN/VPN homelab setups:

1. **Silent Data Corruption (`0x00` Holes & Truncation):** `lftp`'s multi-segmented `pget` pre-allocates zero-filled target files and writes parallel chunks blindly without chunk-level completion tracking or end-to-end checksums. When SFTP segments drop (e.g., hitting OpenSSH `MaxStartups`) or FUSE (`mergerfs`) I/O stalls, unwritten byte ranges stay `0x00` while the file keeps its exact target byte size and `mtime`—causing subsequent syncs to skip it permanently.
2. **SFTP WAN Throughput Bottleneck:** OpenSSH enforces a ~2 MiB internal channel window and SFTP uses request/response pipelining. Over a high-latency seedbox link (compounded by VPN latency and lower MTU), single-stream SFTP crawls. Masking this by opening 16–32 concurrent SSH connections trips `MaxStartups` and thrashes spinning disks.
3. **Lack of `*arr` & Torrent Awareness:** Polling a remote directory without atomic staging or torrent-client state awareness risks syncing half-moved files, exposing partial downloads to Sonarr/Radarr, and colliding with hardlinked library copies during re-syncs.

`interseed` replaces this stack with a single-binary Rust daemon and embedded React Web UI engineered around **fast HTTP/WebDAV + native SFTP transports**, **SQLite chunk-ledger durability**, **staging-first verification & auto-extraction**, and **atomic commits**.

---

## 2. Goals & Non-Goals

### Goals
- **High WAN/VPN throughput:** Saturate available VPN/WAN bandwidth cleanly using multi-range HTTPS/WebDAV (primary) and deeply pipelined, connection-pooled native SFTP (universal fallback), without spawning `lftp` or `ssh` subprocesses.
- **Zero silent corruption:** Explicit SQLite chunk ledger + optional remote cryptographic hash verification (`sha256sum` / `b3sum` over SSH) + atomic commits.
- **SeedSync workflow parity (and better):** Pattern-based auto-queue (glob/regex + category/tag rules), auto-extraction (`.rar`, `.zip`, `.7z`), manual remote browsing, force re-sync, bandwidth limiting & schedules.
- **Dual source discovery:** Support both **Remote Directory scanning** (SeedSync-style) and **Torrent Client API discovery** (qBittorrent first; extensible to rTorrent/Deluge/Transmission).
- **VPN-first deployment:** Designed to run cleanly behind container/OS-level VPN routing (Gluetun / NordVPN LXC) over single ports (`443` / `22`), with in-app `SOCKS5h`/`HTTP` proxy support deferred to post-v1.
- **Single deployable artifact:** One Rust binary with an embedded React + TypeScript + Tailwind UI, plus a lean Docker image bundling `unrar`/`7zz`.

### Non-Goals (v1)
- Bidirectional sync or homelab-to-seedbox uploading (this is a pull-based seedbox synchronizer).
- Replacing Sonarr/Radarr file renaming or library management (we hand clean, verified files to `*arr` atomically).
- Building a custom BitTorrent client.
- Requiring a custom daemon installed on the seedbox (optional future `AgentTransport`, never required).

---

## 3. High-Level System Architecture

```
                         ┌───────────────────────────────────┐
                         │  Browser (React + TS + Tailwind)  │
                         └──────────┬──────────────▲─────────┘
                                    │ REST API     │ SSE (live progress/speeds)
                         ┌──────────▼──────────────┴─────────┐
                         │   interseed-server (axum + embed)   │
                         └─────────────────┬─────────────────┘
                                           │
                         ┌─────────────────▼─────────────────┐
                         │         interseed-core              │
                         │  ┌─────────────────────────────┐  │
                         │  │ Scheduler & Job Orchestrator│  │
                         │  │  • Global Stream Semaphore  │  │
                         │  │  • Bandwidth Token Bucket   │  │
                         │  │  • Fair-Use Backoff Policy  │  │
                         │  └──────────────┬──────────────┘  │
                         │                 │                 │
                         │  ┌──────────────▼──────────────┐  │
                         │  │   SQLite State & Ledger     │  │
                         │  │  (profiles, items, files,   │  │
                         │  │   chunks, rules, history)   │  │
                         │  └─────────────────────────────┘  │
                         └──┬──────────┬──────────┬───────┬──┘
                            │          │          │       │
                   ┌────────▼───┐ ┌────▼─────┐ ┌──▼────┐ ┌▼────────────┐
                   │  Sources   │ │Transports│ │Verify │ │Post-Process │
                   │            │ │          │ │       │ │             │
                   │• Directory │ │• WebDAV  │ │•Ledger│ │• Auto-Unrar │
                   │• qBit API  │ │• HTTP    │ │• SSH  │ │  /Unzip/7z  │
                   │• (rTorr..) │ │• SFTP    │ │  Hash │ │• Atomic     │
                   │            │ │• (FTPS)  │ │• MKV  │ │  Commit     │
                   │            │ │• (Agent) │ │  Check│ │• Webhooks / │
                   │            │ │          │ │       │ │  qBit Tag   │
                   └────────────┘ └──────────┘ └───────┘ └─────────────┘
```

### Planned Repository & Cargo Workspace Layout

```text
interseed/
├── Cargo.toml                  # Workspace root
├── CONTEXT.md                  # Domain language & invariants
├── docs/
│   ├── design.md               # This spec
│   └── adr/                    # Architecture Decision Records
├── crates/
│   ├── interseed-core/           # Domain models, traits, state machine, rule engine, SQLite store
│   ├── interseed-transport/      # WebDAV/HTTPS, HTTP index, native SFTP (russh), proxy support
│   ├── interseed-source/         # Directory scanner, qBittorrent API client
│   ├── interseed-postproc/       # Verifiers (SSH hash, SFV, media check), extractor, atomic commit
│   ├── interseed-server/         # Axum HTTP/SSE API, embedded React assets, CLI entrypoint
│   └── interseed-bench/          # Phase 0 transport benchmark CLI (Ultra.cc WebDAV vs SFTP vs lftp)
├── web/                        # React + TypeScript + Vite + Tailwind SPA
└── docker/
    └── Dockerfile              # Multi-stage build (Node + Rust -> debian-slim + unrar/7zz)
```

---

## 4. Core Pluggable Interfaces (Rust Traits)

### 4.1 `Transport` Trait (Data Plane)

Decouples protocol mechanics from the chunk scheduler and UI.

```rust
#[derive(Debug, Clone)]
pub struct RemoteEntry {
    pub path: String,               // Normalized remote path relative to transport root
    pub is_dir: bool,
    pub size: u64,
    pub modified_at: Option<DateTime<Utc>>,
    pub etag: Option<String>,
}

#[derive(Debug, Clone, Copy)]
pub struct TransportCapabilities {
    pub supports_range: bool,       // Multi-segment parallel chunk fetching
    pub supports_listing: bool,     // Can power DirectorySource
    pub supports_resume: bool,
    pub max_recommended_streams: usize,
}

#[async_trait]
pub trait Transport: Send + Sync {
    fn kind(&self) -> &'static str;
    fn capabilities(&self) -> TransportCapabilities;

    /// Validate connectivity, auth, and range-request support (used by UI "Test Connection").
    async fn probe(&self) -> Result<ProbeReport>;

    /// List entries under a remote directory (optional if transport is data-only).
    async fn list_dir(&self, remote_path: &str) -> Result<Vec<RemoteEntry>>;

    /// Stat a single remote file (size, mtime, etag).
    async fn stat(&self, remote_path: &str) -> Result<RemoteEntry>;

    /// Fetch an exact byte range [offset, offset + length) as a byte stream.
    async fn fetch_range(
        &self,
        remote_path: &str,
        offset: u64,
        length: u64,
    ) -> Result<BoxByteStream>;
}
```

#### Planned Transport Backends
1. **`WebDavTransport` (v1 — Primary for Ultra.cc & most seedboxes):**
   - Uses `reqwest` (`rustls-tls`, no OpenSSL build pain), supports HTTP/1.1 connection pools and HTTP/2 (benchmark-validated in Phase 0).
   - `PROPFIND` (Depth: 1 / recursive walk) for directory listing; `HEAD` for stat; `GET` with `Range: bytes=start-end` validating `206 Partial Content` and exact `Content-Length`.
   - Basic/Digest/Bearer auth, optional custom CA / TLS config.
2. **`HttpIndexTransport` (v1.1):**
   - Parses standard Nginx/Apache `autoindex` (HTML or JSON) + `Range` downloads for seedboxes exposing plain HTTPS `~/www` without WebDAV.
3. **`SftpTransport` (v1 — Universal Fallback):**
   - Pure Rust `russh` + `russh-sftp` (no `lftp` or `ssh` binary needed).
   - **Bounded Persistent Session Pool:** Maintains up to `N` long-lived SSH sessions (default ≤ 6, hard-capped below OpenSSH's default `MaxStartups=10`) reused across chunks and files, eliminating handshake storms.
   - **Deep Async Pipelining:** Each SFTP stream pipelines 32–128 concurrent 64–256 KiB read requests in flight to hide WAN/VPN RTT.
   - Supports password and SSH key auth (Ed25519/RSA).
4. **Future Backends:** `FtpsTransport` (explicit TLS FTP), `AgentTransport` (optional static Rust helper on seedbox offering QUIC/HTTP3 + streaming BLAKE3 + `inotify`).

---

### 4.2 `Source` Trait (Control Plane / Discovery)

```rust
#[derive(Debug, Clone)]
pub struct DiscoveredItem {
    pub external_id: String,        // Stable ID: torrent infohash OR normalized remote root path
    pub name: String,               // Display name (torrent name or folder/file basename)
    pub remote_root: String,        // Mapped remote path for the configured Transport
    pub total_size: u64,
    pub files: Vec<RemoteFileSpec>, // Known file list (or lazily enumerated on queue)
    pub metadata: ItemMetadata,     // Category, tags, tracker, remote mtime, etc.
}

#[async_trait]
pub trait Source: Send + Sync {
    fn kind(&self) -> &'static str;
    async fn discover(&self) -> Result<Vec<DiscoveredItem>>;
    /// Optional callback once an item is committed (e.g., add "synced" tag in qBittorrent).
    async fn on_committed(&self, _item: &Item) -> Result<()> { Ok(()) }
}
```

#### Planned Source Implementations
1. **`DirectorySource` (v1):**
   - Uses any `Transport` with `supports_listing == true` (WebDAV or SFTP) to walk a remote root directory.
   - **Settle Window (Anti-Race Guard):** Optionally requires a newly discovered item's total size & `mtime` to remain unchanged across two consecutive polls (e.g., 30s) before auto-queuing, avoiding partial writes on the seedbox.
2. **`QBittorrentSource` (v1):**
   - Connects to qBittorrent Web API v2 (`/api/v2/auth/login`, `/api/v2/torrents/info`, `/api/v2/torrents/files`).
   - Only surfaces torrents with `progress == 1.0` (and configurable allowed states like `uploading`, `stalledUP`, `pausedUP`, `forcedUP`), optionally filtered by **category** and **tags**.
   - Applies a **Remote Path Mapping** (e.g. qBit `save_path` `/home/user/downloads/qbittorrent` → WebDAV path `/webdav/downloads/qbittorrent`).
   - Optionally adds a configurable post-sync tag (e.g., `interseed-synced`) on commit for visibility inside qBittorrent.
3. **Future Sources:** `RTorrentSource` (XML-RPC), `DelugeSource`, `TransmissionSource`.

---

### 4.3 `Verifier` Trait (Integrity Pipeline)

```rust
#[derive(Debug, Clone)]
pub enum VerifyOutcome {
    Passed { algorithm: String, digest: Option<String> },
    Failed { reason: String, retryable: bool },
    Skipped { reason: String },
}

#[async_trait]
pub trait Verifier: Send + Sync {
    fn kind(&self) -> &'static str;
    async fn verify(&self, file: &FileTask, staged_path: &Path) -> Result<VerifyOutcome>;
}
```

#### Verification Tiers (Composable per Profile)
1. **Tier 0 — Chunk Ledger Completeness (Always On):** Every chunk `[offset, offset + length)` must report exact expected bytes received and flushed to disk, and final staged file size must equal remote `size`. Eliminates `lftp`'s `0x00` pre-allocation corruption by construction.
2. **Tier 1 — Remote SSH Hash Verification (Default when SSH configured; toggleable per profile):**
   - On connection probe, detects and caches the fastest available remote hasher (`b3sum` → `xxhsum` → `sha256sum`) and invokes it over a pooled SSH exec channel.
   - Reads the staged local file sequentially from disk and hashes it locally. *(Reading back from disk deliberately verifies both network transfer AND local disk write persistence.)*
   - On mismatch: marks the file failed, clears the chunk ledger, and re-downloads (up to `max_verify_retries`).
3. **Tier 2 — Archive / Sidecar Verification (Automatic when present):**
   - `.sfv` CRC32 check if present; archive integrity test (`unrar t` / `7z t` / zip CRC) inherently validates archives during extraction.
4. **Tier 3 — Optional Media Container Sanity Check (Fallback when SSH unavailable):**
   - Lightweight post-download structural check (optional external hook like `mkvmerge`/`ffprobe` or future pure-Rust EBML cluster check for `.mkv` files).

---

## 5. Transfer Engine & Corruption-Proof Storage Design

### 5.1 Concurrency & Fair-Use Guardrails
Unlike SeedSync (where `max_parallel_downloads × pget_connections` could silently spawn 32+ streams), `interseed` uses a **two-level semaphore hierarchy**:
- **Global Stream Budget (`max_global_streams`, default `8`):** Hard ceiling across all active profiles and files.
- **Per-File Stream Cap (`max_streams_per_file`, default `4–8`):** Allows a single large 4K movie to use up to the full global budget when alone, while sharing smoothly when `max_parallel_files = 2` is downloading a season pack.
- **Global Bandwidth Token Bucket:** Smooth rate limiting (`bytes/sec`) with optional **Time-of-Day Schedules** (e.g., `20 MiB/s` 18:00–23:00 during Plex prime time, unlimited overnight).
- **Adaptive Backoff & Error Taxonomy:**
  - **Transient errors** (VPN drops, socket resets, DNS/timeouts, HTTP `429`/`502`/`503`/`504`): step down concurrency and enter capped exponential backoff (`5s → 15s → 30s → 60s`), never failing items permanently on transient VPN outages, and resuming cleanly from the chunk ledger once connectivity returns.
  - **Permanent errors** (`401`/`403`/`404`, auth failures, exhausted verification retries): fail the item cleanly with a clear error message in the UI.

### 5.2 Chunk Scheduler & Disk-Friendly I/O
- Files above a small threshold (e.g., `> 16 MiB`) are split into fixed chunks (default **`8 MiB`**, configurable `4–32 MiB`). Small files (`.nfo`, `.srt`, metadata) fetch in a single request without chunk overhead.
- **RAM Write Coalescing:** Each worker accumulates incoming stream data into a chunk-sized (or `2–4 MiB`) buffer before issuing `pwrite` (`write_all_at`) to the `.interseed.part` file. This turns thousands of tiny TCP packets into clean, aligned multi-megabyte writes—dramatically reducing HDD head seeks and FUSE overhead.
- **No Unverified Pre-allocation Traps:** Even if `fallocate` is used to reserve space and prevent fragmentation, **completion is determined exclusively by the SQLite `chunks` table**, never by file length on disk.
- **Crash & VPN-Drop Resume:** On restart or reconnect, any `InFlight` chunk resets to `Pending`; only unfinished chunks are re-fetched.

### 5.3 Staging & Atomic Commit (Handling `EXDEV`)
Every Profile configures:
- `staging_dir` (e.g., `/mnt/ssd/interseed-staging` or a single native HDD directory — **recommended not to be `mergerfs`**).
- `destination_dir` (e.g., `/mnt/athens/downloads/complete/qbittorrent` or `/mnt/disk1/downloads/...` watched by Sonarr/Radarr).

Commit behavior handles both same-mount and cross-mount setups cleanly (initial deployment targets a single native HDD for both, with drop-in support for adding an SSD staging disk later):
1. **FUSE Staging Guard:** At startup and profile validation, `interseed` checks `statfs` on `staging_dir` and warns loudly if it sits on a FUSE mount (`mergerfs`).
2. **Disk-Space Pre-Flight & Queue Auto-Pause:** Before starting a download or extraction, `interseed` checks `available_space >= required_size + min_free_space_buffer` (default `10 GiB`). If low, the queue enters `PausedLowDisk` with a UI alert and resumes automatically once space frees up (preventing `ENOSPC` thrashing).
3. **Same filesystem (`dev_id(staging) == dev_id(destination)`):**
   - Single atomic `rename(2)` of the completed item directory/file from `staging_dir/<item_id>/<name>` → `destination_dir/<name>`. Instant and atomic.
4. **Cross-filesystem (`EXDEV`, e.g. future SSD staging → HDD or `mergerfs` destination):**
   - Streams the verified (and extracted) files sequentially with a single worker into a hidden directory on the destination filesystem (`destination_dir/.interseed-commit/<item_id>/<name>`), `fsync()`s each file, then performs a **same-filesystem atomic `rename(2)`** into `destination_dir/<name>`.
   - Result: Parallel random writes stay on the SSD; the HDD/`mergerfs` only ever sees a **single sequential write stream**; Sonarr/Radarr still sees an instantaneous atomic appearance.
5. **Hardlink-Safe Replacement (Force Re-sync):**
   - Never overwrites an existing target file in place (which would corrupt/mutate an active Sonarr/Radarr hardlinked inode). Existing single files are unlinked prior to atomic `rename(2)`; existing directories are moved aside to `destination_dir/.interseed-trash/<item_id>`, replaced via `rename(2)`, and then deleted.

---

## 6. Pattern-Based Auto-Queue & Auto-Extraction

### 6.1 Pattern-Based Auto-Queue Rule Engine
Inspired by SeedSync's pattern matching, upgraded with explicit ordering, precedence, and live UI preview:

- Each Profile holds an ordered list of `QueueRule`s evaluated top-to-bottom (first match wins, with a default fallback action of `Manual` or `AutoQueue`):
  - **Matchers (AND-combined within a rule):**
    - `name_pattern`: Glob (`*1080p*`, `*.mkv`) or Regex (`(?i)S\d{2}E\d{2}`).
    - `path_pattern`: Relative remote path glob/regex.
    - `source_category`: Exact/glob match against qBittorrent category (e.g., `sonarr`, `radarr`).
    - `source_tags`: Required/excluded torrent tags.
    - `min_size` / `max_size`: Optional byte bounds.
  - **Actions:**
    - `AutoQueue { priority: i32, destination_override: Option<PathBuf>, auto_extract: Option<bool> }`
    - `Ignore` (skip auto-queue; still visible in UI under "Ignored" for manual override)
    - `Manual` (surface in UI without queuing)
- **File-Level Exclusions:** Per-profile exclude patterns (e.g., `**/Sample/**`, `*.exe`, `*.url`) applied when building `FileTask`s for an `Item`.
- **Relative Path Preservation & `*arr` Handoff:** Committed items preserve their exact relative path beneath the profile's remote root (unless overridden by a `QueueRule`), matching Sonarr/Radarr Remote Path Mappings seamlessly. Handoff is passive (atomic visibility in `destination_dir`) with optional post-commit qBittorrent tagging (`interseed-synced`); no automatic local deletion occurs in v1 (manual **Delete Local** / **Force Re-sync** actions only).

### 6.2 Auto-Extraction Pipeline
Runs inside `staging_dir` **after** all files in an `Item` pass verification and **before** `Commit`:

1. **Archive Detection & Recursive Walk:**
   - Recognizes multi-volume RAR (`.rar` + `.r00`..`.r99`, `.part01.rar`..`.partNN.rar`), `.zip`, and `.7z`.
   - Walks the staged item tree recursively (up to depth 2), extracting top-level release archives, per-episode subfolder archives, and `Subs/*.rar` alongside their parent directory.
2. **Extraction Backends:**
   - `.rar` / `.7z`: Executes bundled `unrar` (or `7zz` fallback) with strict argument isolation and stdout/stderr progress parsing.
   - `.zip`: Pure Rust (`zip` crate) or `7zz`.
3. **Safety Guardrails & Failure Recovery:**
   - **Disk-space pre-flight check:** Inspects uncompressed archive size before extracting and verifies `staging_dir` has sufficient free space + safety margin (`min_free_space_buffer`).
   - **Path traversal (Zip-Slip) protection:** Rejects any archive member with absolute paths or `..` components escaping the item's staging extraction directory.
   - **Archive Retention Policy:** Configurable per profile:
     - **`KeepArchives` (default):** Commits both extracted media and original archive volumes.
     - **`DiscardArchives` (optional):** Removes archive volumes in staging before commit so only extracted media is committed.
   - **Failure Recovery:** If extraction fails (passworded archive, corrupt upstream archive, missing binary), marks the item `Failed` with extractor output surfaced in the UI, preserves staged files, and offers **Retry Extract** or **Commit As-Is (Unextracted)** actions.
   - Because SQLite records the `Item` as `Committed` by its `external_id`, later removing local files or discarding archives never triggers an unintended re-download.

---

## 7. Data Persistence (SQLite)

Using SQLite (`sqlx` with WAL mode + foreign keys) keeps deployment zero-dependency and transactional:

- **`profiles`** — Name, enabled, source config JSON, transport config JSON, verifier config JSON, staging/destination paths, extraction policy, concurrency overrides.
- **`queue_rules`** — `profile_id`, `position`, `name`, matchers JSON, `action`, `priority`, `destination_override`, `enabled`.
- **`items`** — `id`, `profile_id`, `external_id` (UNIQUE per profile), `name`, `remote_root`, `state`, `priority`, `total_size`, `bytes_downloaded`, `error_message`, `metadata_json`, `discovered_at`, `queued_at`, `committed_at`.
- **`file_tasks`** — `id`, `item_id`, `relative_path`, `remote_path`, `size`, `remote_mtime`, `remote_etag`, `chunk_size`, `state`, `local_hash`, `remote_hash`, `verified_at`.
- **`chunks`** — `file_task_id`, `chunk_index`, `offset`, `length`, `state` (`pending`/`in_flight`/`written`/`failed`), `attempts`, `last_error`.
- **`bandwidth_schedules`** — Days of week, start/end time, max bytes/sec limit.
- **`transfer_events` (audit log)** — Timestamped history of downloads, verification results, extractions, commits, and errors.

---

## 8. Web UI & API Design

### Backend API (`axum`)
- **REST (`/api/v1/...`):**
  - `GET /status` — Global throughput, active streams, disk space (staging & destinations), active bandwidth schedule.
  - `GET /items` / `POST /items/:id/queue` / `POST /items/:id/pause` / `POST /items/:id/resync` / `DELETE /items/:id/local`
  - `GET/POST/PUT/DELETE /profiles`, `POST /profiles/:id/test` (connection + range probe), `POST /profiles/:id/scan`
  - `GET/POST/PUT/DELETE /profiles/:id/rules`, `POST /profiles/:id/rules/preview` (dry-run rules against discovered items)
  - `GET/PUT /settings` (global stream cap, proxy config, bandwidth schedules, auth)
- **Live Telemetry (`GET /api/v1/events` via SSE):**
  - Pushes 500ms–1s snapshots of active item speeds, chunk state updates, stage transitions (`Downloading → Verifying → Extracting → Committing → Committed`), and log alerts.
  - SSE is chosen over WebSockets for simpler reverse-proxy / VPN compatibility and built-in browser auto-reconnect.

### Embedded React Frontend (`web/`)
- **Stack:** React 19 + TypeScript + Vite + Tailwind CSS + TanStack Query (REST state) + SSE hook for real-time transfer updates.
- **Bundling:** `vite build` outputs to `web/dist/`, embedded into `interseed-server` at compile time via `rust-embed` (with Vite dev-server proxy for hot reload during development).
- **Primary Views:**
  1. **Activity / Queue:** Real-time aggregate throughput graph, active transfers with **visual chunk-map progress bars** and stage pills, pause/resume/priority controls.
  2. **Remote Explorer:** Browse discovered items across profiles, filter by state (`Discovered`, `Queued`, `Committed`, `Ignored`, `Failed`), one-click **Queue**, **Force Re-sync** (purges local staging/state and pulls clean), or **Delete Local**.
  3. **Auto-Queue Rules:** Drag-and-drop rule ordering + interactive **Rule Tester** showing which discovered items match.
  4. **Settings & Diagnostics:** Profile wizard (WebDAV / SFTP / qBittorrent), Proxy/VPN settings, Bandwidth Scheduler, and a built-in **Connection & Speed Probe**.

---

## 9. Security, VPN & Deployment

- **VPN Routing:**
  - **v1 (Container/OS-level VPN):** Run `interseed` inside a VPN-routed LXC (e.g., NordVPN) or sharing a VPN container network (`network_mode: service:gluetun`). Single-port `443` (WebDAV) and `22` (SFTP) require no NAT/passive-port gymnastics.
  - **Post-v1 (Optional):** In-app `SOCKS5h` / `HTTP CONNECT` proxy support per profile or globally.
- **Configuration Source of Truth:** SQLite + Web UI (matching Sonarr/Radarr/SeedSync ergonomics), with minimal bootstrap environment variables (`INTERSEED_DATA_DIR`, `INTERSEED_PORT`, `INTERSEED_SECRET_KEY`, `PUID`/`PGID`) and JSON export/import for backups. Full multi-profile support is included across DB, API, and UI in v1.
- **Credential Hygiene:** Passwords, API tokens, and SSH private keys encrypted at rest in SQLite using a locally generated keyfile (or `INTERSEED_SECRET_KEY` env var), never echoed back in full by API responses.
- **UI Authentication (`*arr`-style):** Configurable between `None` (trusted LAN or reverse-proxy auth) and local Forms login (Argon2id) + API key.
- **Container Image:** Multi-stage Docker image (~40–60 MB) containing the static `interseed` binary + `unrar` + `7zz` + CA certificates, running as configurable `PUID`/`PGID` (standard `*arr` convention so file ownership matches Sonarr/Radarr/Plex).

---

## 10. Phased Delivery Roadmap

### Phase 0 — Ultra.cc Transport Benchmark Spike (`interseed-bench`)
Before building the daemon and UI, validate real-world throughput and reliability against Ultra.cc through the VPN on a real multi-GB MKV:
- Benchmark **WebDAV multi-range** (HTTP/1.1 vs HTTP/2; 4, 6, 8 streams; 4/8/16 MiB chunks) vs **native pipelined SFTP (`russh`)** vs current **`lftp` 8-stream baseline**.
- Verify `sha256sum` match on every run and measure CPU/RAM/disk I/O impact.
- Lock in default transport settings (protocol, chunk size, stream count) based on measured data.

### Phase 1 — Core Engine & CLI MVP
- Implement `interseed-core` (SQLite schema, chunk ledger, global semaphore, bandwidth limiter, state machine).
- Implement `WebDavTransport` + `SftpTransport` (with proxy support).
- Implement `DirectorySource` + `QBittorrentSource` + pattern-based `QueueRule` engine.
- Implement `SshHashVerifier`, `AutoExtractor` (`unrar`/`7zz`/`zip`), and same-FS/cross-FS atomic `Commit`.

### Phase 2 — Web Server & React UI
- Build `interseed-server` (`axum` REST + SSE API + `rust-embed`).
- Build React + TypeScript + Tailwind SPA (Activity, Remote Explorer, Auto-Queue Rules + Tester, Profiles & Settings).

### Phase 3 — Packaging, Hardening & Community Polish
- Docker image with `PUID`/`PGID` support + Compose examples (standalone & Gluetun).
- Sonarr/Radarr webhook notifications & optional post-commit hooks.
- Additional transports (`HttpIndexTransport`, `FtpsTransport`) and sources (`rTorrent`, `Deluge`).
