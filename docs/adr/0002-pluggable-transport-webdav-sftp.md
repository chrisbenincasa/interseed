# ADR-0002: Pluggable Transport Layer (WebDAV/HTTPS Primary, Native SFTP Fallback)

- **Status:** Accepted
- **Date:** 2026-12-16

## Context

SeedSync hardcodes `lftp` subprocesses (typically over SFTP). Debugging real-world transfers from Ultra.cc through a VPN revealed two major limitations:
1. **SFTP WAN/VPN ceiling:** OpenSSH's ~2 MiB channel window and SFTP request/response pipelining bottleneck per-stream speed over high-latency/lower-MTU VPN links. Opening 16–32 parallel SSH connections to compensate trips OpenSSH `MaxStartups` (>10) and causes connection drops.
2. **Protocol diversity across seedboxes:** Ultra.cc natively exposes **Nginx WebDAV** (`https://<user>.<host>.usbx.me/webdav`) and **Nginx HTTP Access** (`~/www`), as well as SFTP (port 22) and FTPS (port 21). Other providers vary. Meanwhile, FTPS's dynamic passive data ports (`PASV`) are often problematic over VPNs/NAT.

## Decision

1. **Eliminate `lftp` subprocesses** and define an async `Transport` trait in `interseed-core` supporting byte-range streaming (`fetch_range`), `stat`, `probe`, and optional `list_dir`.
2. **Primary v1 Transport — `WebDavTransport` (HTTPS Multi-Range):**
   - Built on `reqwest` (`rustls-tls`) using HTTP `Range` requests (`206 Partial Content`) and WebDAV `PROPFIND`.
   - Avoids SSH channel window caps and `MaxStartups` entirely and uses single port `443` (clean behind container/OS-level VPN routing such as Gluetun or a NordVPN-routed LXC).
   - Note: Prefer native Nginx WebDAV over third-party web UIs like Filebrowser to avoid extra proxy overhead and Fair Usage Policy issues on Ultra.cc.
3. **Universal Fallback v1 Transport — `SftpTransport` (Native Rust):**
   - Built on `russh` + `russh-sftp` with a **bounded persistent SSH session pool** (reusing authenticated connections instead of spawning per-file handshakes) and deep async read pipelining.
   - Guarantees out-of-the-box compatibility with any SSH/SFTP-only seedbox.
4. **VPN Routing Boundary (v1):**
   - Rely on container/OS-level VPN routing (`network_mode: service:gluetun` or VPN-routed LXC) in v1; defer in-app `SOCKS5h`/`HTTP` proxy support to post-v1 to keep transport implementations lean.
5. **Centralized Concurrency, Error Taxonomy & Fair-Use Guardrails:**
   - Enforce a hard global stream ceiling (`max_global_streams`) across all profiles/files.
   - Distinguish **transient transport errors** (VPN drops, socket resets, timeouts, HTTP `429`/`502`/`503`/`504`) from **permanent errors** (`401`/`403`/`404`, auth failure). Transient errors enter capped exponential backoff (`5s → 60s`) and resume automatically from the chunk ledger without failing items; permanent errors transition items cleanly to `Failed`.
6. **Validate Defaults Empirically (Phase 0):**
   - Run `interseed-bench` against Ultra.cc over VPN (WebDAV HTTP/1.1 vs HTTP/2 vs native SFTP vs `lftp`) before finalizing default stream count and chunk size.

## Alternatives Considered

- **Wrapping `lftp` or `rclone` as subprocesses:** Fast to prototype, but loses per-chunk ledger visibility, reliable error classification, exact write-coalescing control, and native UI telemetry.
- **FTPS as primary:** Avoids SSH window caps, but passive data ports complicate VPN/Gluetun routing and directory listing formats vary widely.
- **Requiring a seedbox-side agent:** Maximum theoretical speed (QUIC + BLAKE3 + `inotify`), but raises the barrier to adoption and may violate restrictions on locked-down seedboxes. Deferred as an optional future `AgentTransport`.

## Consequences

- **Positive:** Substantially higher WAN/VPN speeds on Ultra.cc and HTTPS-capable seedboxes; universal SSH fallback; clean proxy/VPN compatibility; extensible to `HttpIndexTransport`, `FtpsTransport`, and `AgentTransport`.
- **Negative:** Maintaining two protocol implementations in v1 (`WebDavTransport` and `SftpTransport`). Mitigated by a small, strict `Transport` trait and shared chunk-scheduler logic in `interseed-core`.
