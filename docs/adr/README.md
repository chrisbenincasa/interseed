# Architecture Decision Records (ADRs)

This directory tracks significant architectural decisions made for `interseed`, including context, considered alternatives, trade-offs, and consequences.

## Status Conventions
- **Proposed:** Initial decision captured during design; open for revision before implementation.
- **Accepted:** Agreed upon and actively guiding implementation.
- **Superseded:** Replaced by a newer ADR (linked in header).

## Index

| ADR | Title | Status |
| :--- | :--- | :--- |
| [ADR-0001](0001-rust-backend-embedded-react-ui.md) | Rust Backend with Embedded React SPA & SQLite | Accepted |
| [ADR-0002](0002-pluggable-transport-webdav-sftp.md) | Pluggable Transport Layer (WebDAV/HTTPS Primary, Native SFTP Fallback) | Accepted |
| [ADR-0003](0003-chunk-ledger-and-atomic-staging.md) | SQLite Chunk Ledger, Write Coalescing, and Atomic Staging/Commit | Accepted |
| [ADR-0004](0004-dual-source-discovery-and-pattern-rules.md) | Dual Source Discovery (Directory + Torrent Client API) & Pattern Auto-Queue | Accepted |
| [ADR-0005](0005-verification-and-auto-extraction-pipeline.md) | Post-Transfer Verification and Staging-First Auto-Extraction | Accepted |
