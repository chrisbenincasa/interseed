# interseed

A modern, corruption-proof, high-throughput seedbox-to-homelab file synchronizer written in Rust with an embedded React Web UI—built as a successor to SeedSync (`lftp`).

## Key Capabilities (Planned)
- **Fast WAN/VPN Transports:** Multi-range HTTPS/WebDAV primary transport + pooled, deeply pipelined native Rust SFTP (`russh`) fallback—no `lftp` subprocesses.
- **Zero Silent Corruption:** Explicit SQLite chunk ledger + buffered write coalescing + default remote SSH hash verification (`b3sum` → `xxhsum` → `sha256sum`) + atomic staging/commit.
- **Dual Source Discovery:** Both remote directory watching and qBittorrent Web API v2 discovery, paired with ordered pattern-based auto-queue rules.
- **Staging-First Auto-Extraction:** Recursive `.rar` / `.zip` / `.7z` extraction before atomic commit so Sonarr/Radarr never sees partial files.
- **Single Deployable Artifact:** Single Rust binary (`tokio` + `axum` + SQLite) with embedded React/TypeScript/Tailwind SPA and lean Docker image.

## Documentation
- [CONTEXT.md](CONTEXT.md) — Domain language, invariants, and item lifecycle state machine.
- [docs/design.md](docs/design.md) — Architecture specification, Rust traits, schema, and phased roadmap.
- [docs/adr/](docs/adr/README.md) — Architecture Decision Records (ADR-0001 through ADR-0005).
