# interseed

A modern, corruption-proof, high-throughput seedbox-to-homelab file synchronizer written in Rust with an embedded React Web UI — built as a successor to SeedSync (`lftp`).

![interseed Activity & Queue Dashboard](assets/screenshot-activity.png)

## Why interseed?

Traditional seedbox sync setups rely on `lftp` subprocesses, fragile shell scripts, or naive size/mtime checks that silently corrupt files or expose half-written downloads to Sonarr and Radarr.

`interseed` replaces that stack with a single Rust binary and embedded Web UI built around five core invariants:

1. **Zero Silent Corruption** — Every byte range is tracked in a persistent SQLite chunk ledger (`Pending` → `InFlight` → `Written`), and optional remote SSH cryptographic hashing (`b3sum` → `xxhsum` → `sha256sum`) verifies files before commit.
2. **Atomic Visibility & Hardlink Safety** — All downloads, verification, and archive extraction happen in a staging directory before an atomic `rename(2)` handoff to your destination directory.
3. **Strict Concurrency & Disk-Space Budgeting** — A global stream ceiling prevents overwhelming seedbox connection limits, and pre-flight free-space checks pause cleanly instead of crashing on `ENOSPC`.
4. **Disk-Friendly I/O** — Buffered RAM write coalescing and FUSE/mergerfs staging warnings protect spinning disks.
5. **Single Deployable Unit** — One Rust binary (`tokio` + `axum` + SQLite) with an embedded React SPA and a lean Docker image bundling `unrar` and `7zz`.

## Next Steps

- **[Installation](getting-started/installation.md)** — Deploy with Docker Compose or build the standalone binary.
- **[Quick Start](getting-started/quick-start.md)** — Create your first Sync Profile and run a connection probe.
- **[Sonarr & Radarr Integration](configure/arr-integration.md)** — Best practices for staging, atomic commits, and hardlinks.
