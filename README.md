<div align="center">

<img width="72" src="./docs/assets/logo.svg" alt="interseed logo" />

<h1>interseed</h1>

<p><b>A modern, corruption-proof, high-throughput seedbox-to-homelab file synchronizer written in Rust.</b></p>

<p>
  <a href="https://chrisbenincasa.github.io/interseed/">Docs</a>
  &nbsp;•&nbsp;
  <a href="#quick-start">Quick Start</a>
  &nbsp;•&nbsp;
  <a href="https://github.com/chrisbenincasa/interseed/pkgs/container/interseed">Docker</a>
  &nbsp;•&nbsp;
  <a href="SECURITY.md">Security</a>
  &nbsp;•&nbsp;
  <a href="CONTEXT.md">Architecture</a>
</p>

<p>
  <a href="https://github.com/chrisbenincasa/interseed/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/chrisbenincasa/interseed/ci.yml?style=flat&logo=github&label=CI&color=f59e0b" alt="CI Status" /></a>
  <a href="https://github.com/chrisbenincasa/interseed/pkgs/container/interseed"><img src="https://img.shields.io/badge/ghcr.io-interseed-f59e0b?style=flat&logo=docker&logoColor=white" alt="Docker Image" /></a>
  <a href="https://chrisbenincasa.github.io/interseed/"><img src="https://img.shields.io/badge/docs-MkDocs_Material-10b981?style=flat&logo=materialformkdocs&logoColor=white" alt="Documentation" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-10b981?style=flat" alt="License" /></a>
</p>

<img width="100%" src="./docs/assets/screenshot-activity.png" alt="interseed Activity & Queue Dashboard" />

</div>

<br />

## What is interseed?

`interseed` is a ground-up successor to SeedSync (`lftp`) designed for fast, reliable transfers over high-latency WAN and VPN links feeding an `*arr` media stack (Sonarr, Radarr, Media Server).

Instead of wrapping `lftp` subprocesses or trusting file sizes and timestamps alone, `interseed` tracks every downloaded byte range in a persistent SQLite chunk ledger, verifies file integrity before commit, extracts archives in staging, and atomically hands completed releases off to your destination directory.

## Features

**High-Throughput WAN/VPN Transports**

- Multi-range HTTPS / WebDAV primary transport with adaptive HTTP/1.1 & HTTP/2 support
- Pooled, deeply pipelined native Rust SFTP (`russh`) transport — zero `lftp` subprocesses
- Centralized global stream ceiling (`max_global_streams`) and time-of-day bandwidth schedules

**Zero Silent Corruption & Atomic `*arr` Visibility**

- Persistent SQLite chunk ledger (`Pending` → `InFlight` → `Written`) with exact resume on restart
- Buffered RAM write coalescing and FUSE/mergerfs staging warnings to keep spinning disks healthy
- Remote SSH cryptographic hash verification (`b3sum` → `xxhsum` → `sha256sum`) before commit
- Staging-first recursive `.rar` / `.zip` / `.7z` auto-extraction with Zip-Slip & symlink protection
- Atomic `rename(2)` commit (or sequential cross-filesystem copy + `fsync` + atomic swap) so Sonarr/Radarr never sees partial files or corrupts hardlinks

**Dual Source Discovery & Auto-Queue Rules**

- Discover completed releases from remote directories (WebDAV/SFTP) or qBittorrent Web API v2
- Ordered pattern-matching rules (glob, regex, category, tags, size) with live dry-run preview
- Manual remote browsing and one-click queueing via the Remote Explorer

**Single Deployable Artifact**

- Single Rust binary (`tokio` + `axum` + SQLite) with embedded React/TypeScript/Tailwind SPA
- Real-time SSE telemetry dashboard, optional forms authentication, and lean multi-arch Docker image

## Screenshots

<table>
  <tr>
    <td align="center"><img src="./docs/assets/screenshot-explorer.png" alt="Remote Explorer"><br><em>Remote Explorer</em></td>
    <td align="center"><img src="./docs/assets/screenshot-rules.png" alt="Auto-Queue Rules & Live Preview"><br><em>Auto-Queue Rules &amp; Live Preview</em></td>
  </tr>
  <tr>
    <td colspan="2" align="center"><img src="./docs/assets/screenshot-settings.png" alt="Sync Profiles & Settings"><br><em>Sync Profiles &amp; Settings</em></td>
  </tr>
</table>

## Quick Start

The fastest way to run `interseed` is with Docker Compose (see [`docker/docker-compose.yml`](docker/docker-compose.yml)):

```yaml
services:
  interseed:
    image: ghcr.io/chrisbenincasa/interseed:latest
    container_name: interseed
    restart: unless-stopped
    ports:
      - "8080:8080"
    environment:
      - TZ=America/New_York
      - INTERSEED_DATA_DIR=/config
    volumes:
      - ./config:/config
      - /mnt/nvme/interseed-staging:/staging
      - /mnt/media/downloads/complete:/downloads
```

```bash
docker compose up -d
```

Open `http://localhost:8080` to configure your first Sync Profile.

### Building Locally

Requirements: Rust 1.85+ (edition 2024), Node.js 22+, and [`just`](https://github.com/casey/just) (optional).

```bash
just ui-install
just build
./target/release/interseed-server --data-dir ./data --port 8080
```

## Documentation

- [Getting Started & Installation](docs/getting-started/installation.md)
- [Profiles, Transports & Sources](docs/configure/profiles.md)
- [Verification, Auto-Extraction & Atomic Commit](docs/configure/verification-and-extraction.md)
- [Sonarr / Radarr Integration](docs/configure/arr-integration.md)
- [Domain Context & Invariants](CONTEXT.md)
- [Architecture Specification](docs/design.md) & [ADRs](docs/adr/README.md)

## Development

```bash
just ui-install
just dev    # Rust API server (:8080) + Vite HMR (:5173)
just check  # TypeScript typecheck, cargo clippy, and workspace tests
```

## Security

See [SECURITY.md](SECURITY.md) for vulnerability reporting instructions and operator security guidance.

## License

`interseed` is released under the [MIT License](LICENSE).
