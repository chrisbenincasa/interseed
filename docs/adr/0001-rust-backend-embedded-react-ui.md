# ADR-0001: Rust Backend with Embedded React SPA & SQLite

- **Status:** Accepted
- **Date:** 2026-12-16

## Context

`interseed` replaces SeedSync, which combined Python, an aging Angular frontend, and external `lftp` subprocesses. We need:
- High-concurrency async network I/O and controlled disk writes with low memory/CPU overhead (suitable for a Proxmox LXC or lightweight Docker container).
- A clean, modern Web UI that the primary maintainer is productive in.
- Zero-dependency deployment (single binary / single Docker image, no external database server).

## Decision

1. **Backend:** Rust with `tokio` async runtime and `axum` for the HTTP REST + Server-Sent Events (SSE) API.
2. **Persistence & Configuration Source of Truth:** Embedded **SQLite** (WAL mode, via `sqlx`) is the primary source of truth for profiles, discovered items, chunk ledgers, rules, schedules, and transfer audit history (matching the `*arr` / SeedSync UX). Minimal bootstrap settings (`INTERSEED_DATA_DIR`, `INTERSEED_PORT`, `INTERSEED_SECRET_KEY`, `PUID`/`PGID`) come from environment variables, with JSON export/import in the UI for backups.
3. **Multi-Profile First-Class (v1):** Full multi-profile support across SQLite, API, and UI from day one so users can combine e.g. a qBittorrent profile and a Directory profile (or multiple seedboxes/destinations) side by side.
4. **Frontend:** **React + TypeScript + Vite + Tailwind CSS**, built to static assets and embedded directly into the Rust binary via `rust-embed`.
5. **Live Telemetry:** **SSE** (`/api/v1/events`) for real-time speed/progress/chunk updates instead of WebSockets, with standard REST endpoints for mutations.
6. **Authentication (`*arr`-style Optional Auth):** Supports `None` (for trusted LAN or reverse-proxy auth like Authelia/Authentik) OR local Forms login (Argon2id password hash) + API key, configurable in Settings.

## Alternatives Considered

- **Go backend:** Strong networking ecosystem and easy cross-compilation, but Rust gives tighter control over zero-copy/bounded I/O buffers, compile-time state-machine/trait safety, and strong pure-Rust TLS/SSH libraries (`rustls`, `russh`).
- **HTMX / server-rendered templates:** Simpler build pipeline, but less ergonomic for rich interactive UIs (live chunk-map visualizations, drag-and-drop rule builders, responsive remote explorer) and less familiar than React to the primary maintainer.
- **Separate frontend container / Postgres:** Adds operational complexity unnecessary for a single-instance homelab daemon.

## Consequences

- **Positive:** Single self-contained binary; low idle RAM (~20–40 MB); familiar React developer experience; SSE works cleanly across reverse proxies and VPNs with automatic browser reconnect.
- **Negative:** Two-toolchain build (Node/Vite + Cargo) during development and Docker multi-stage builds. Mitigated by Vite dev proxy during local dev and a clean multi-stage `Dockerfile`.
