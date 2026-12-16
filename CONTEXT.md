# interseed — Domain Context & System Boundaries

`interseed` is a modern, corruption-proof, high-throughput seedbox-to-homelab file synchronizer built as a successor to the defunct SeedSync (`lftp`) project.

It is designed first and foremost for reliability and speed over high-latency WAN / VPN links feeding an `*arr` media stack (Sonarr, Radarr, Plex), while maintaining clean abstractions for multiple seedbox providers, transports, and torrent clients.

---

## Core Design Principles (Non-Negotiable Invariants)

1. **Zero Silent Corruption:** A file must never be marked complete based on byte size or `mtime` alone. Every byte range is explicitly accounted for in a persistent chunk ledger, and optional cryptographic verification runs before commit.
2. **Atomic Visibility & Hardlink Safety for `*arr` Consumers:** Sonarr/Radarr must never observe partial downloads, `.part` files, or mid-extraction files inside the destination directory. All assembly, verification, and extraction occur in staging (or hidden temp paths), followed by an atomic `rename()`. Replacing an existing destination path always unlinks/swaps the target rather than overwriting an in-use hardlinked inode.
3. **Strict Concurrency & Disk-Space Budgeting:** Global connection limits are enforced centrally as a hard ceiling—never `parallel_files × streams_per_file` silently multiplying past server caps (e.g., OpenSSH `MaxStartups`) or seedbox Fair Usage Policies. Pre-flight free-space checks pause the queue cleanly (`PausedLowDisk`) rather than failing on `ENOSPC`.
4. **Disk-Friendly I/O:** Parallel network writes must not thrash spinning HDDs or FUSE mounts (`mergerfs`). Buffered RAM write coalescing (critical on single native HDDs), FUSE staging warnings, and optional SSD staging → sequential HDD commit are first-class primitives.
5. **Single Deployable Unit:** One Rust binary with an embedded React Web UI, SQLite state, and minimal runtime footprint (and one lean Docker image bundling extraction tools).

---

## Ubiquitous Language (Domain Model)

| Term | Definition |
| :--- | :--- |
| **Profile** | A configured sync pipeline binding a `Source`, a `Transport`, local `Staging` and `Destination` paths, `QueueRule`s, a `Verifier`, and `PostProcessor`s. Multiple profiles allow separate pipelines (e.g., TV vs. Movies, or multiple seedboxes). |
| **Source** | A discovery mechanism that enumerates candidate remote releases (`DirectorySource` via WebDAV/SFTP listing, or `TorrentClientSource` via qBittorrent Web API). |
| **Transport** | A protocol backend responsible for fetching byte ranges (and optionally listing files): `WebDavTransport`, `HttpIndexTransport`, `SftpTransport` (and future `FtpsTransport` / `AgentTransport`). |
| **Item** | A logical release unit to synchronize—either a single file or a multi-file directory (e.g., a season pack or scene RAR release). An Item progresses through an explicit state machine. |
| **FileTask** | An individual remote file belonging to an `Item`, with known remote path, expected size, optional remote fingerprint (`etag`/`mtime`), and local staging/destination paths. |
| **Chunk** | A fixed-size byte range (`offset`, `length`, default `8 MiB`) of a `FileTask`. Tracked individually in SQLite (`Pending`, `InFlight`, `Written`, `Failed`). |
| **QueueRule** | An ordered pattern-matching rule (glob/regex + optional torrent category/tag/size filters) that decides whether a newly discovered `Item` is auto-queued, ignored, prioritized, or routed to a specific destination. |
| **Staging** | A local working directory (ideally on a fast native disk/SSD) where `.interseed.part` files are downloaded, verified, and extracted before committing to `Destination`. |
| **Verifier** | A pluggable integrity checker run after all chunks of a `FileTask` are written (e.g., chunk-ledger completeness, remote SSH `sha256sum`/`b3sum`, `.sfv` check, or media container check). |
| **PostProcessor** | A pipeline step executed after verification and before commit (e.g., auto-extraction of `.rar`/`.zip`/`.7z` archives, archive cleanup policy, post-commit webhook/*arr refresh, or qBittorrent tag update). |
| **Commit** | The final atomic handoff of verified (and extracted) output into `Destination`. Uses instant `rename(2)` on same-filesystem paths, or sequential copy-to-hidden-temp + `fsync` + atomic `rename(2)` across filesystems. |

---

## Item Lifecycle State Machine

```
Discovered ──(manual or QueueRule)──► Queued ──► Downloading ──► Verifying
    │                                                │  ▲            │
    │ (ignore rule)                                  │  │ (retry     │ (hash mismatch
    ▼                                                │  │  failed    │  → re-fetch)
 Ignored                                             │  │  chunks)   ▼
                                                     ▼  │        Extracting (if archives)
                                                   Paused            │
                                                                     ▼
                                                                Committing
                                                                     │
                                                                     ▼
                                                                 Committed
                                                                     │
                                                       (any fatal) ──┴──► Failed (retryable)
```

- **Idempotency:** Once an `Item` reaches `Committed`, its identity (and verified hashes) is recorded in SQLite. Deleting extracted archives or moving/importing files via Sonarr/Radarr will **not** cause `interseed` to re-download the item unless the user explicitly triggers **Force Re-sync**.

---

## Architecture Boundaries

- **Control Plane vs. Data Plane:** Discovery (`Source`) and integrity checks (`Verifier`) are decoupled from bulk transfer (`Transport`). For example, qBittorrent API can discover completed torrents, Nginx WebDAV can stream bulk bytes at high speed over HTTPS, and SSH can verify `sha256sum`—all in one Profile.
- **Rust Backend (`crates/`):** Owns all concurrency, SQLite persistence, transport protocols, disk I/O, extraction orchestration, and HTTP/SSE API (`axum`).
- **React Frontend (`web/`):** TypeScript + React + Vite + Tailwind SPA compiled to static assets and embedded into the Rust binary via `rust-embed`. Communicates exclusively through the backend's REST + SSE API.
- **Documentation & Decisions (`docs/`):**
  - [docs/design.md](docs/design.md) — Architecture specification, interfaces, schemas, and phased roadmap.
  - [docs/adr/](docs/adr/README.md) — Architecture Decision Records capturing the *why* behind each structural choice.
