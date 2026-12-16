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

## Phase 0 Benchmark Findings (2026-12-16)

Benchmarked against Ultra.cc (`spica.usbx.me`) over a **direct connection (not through a VPN)** using a 102.25 MiB `.mkv` sample file. All 19 runs passed post-write disk readback verification against remote SSH `sha256sum` with `0` retries (`b3sum` and `xxhsum` are not preinstalled on Ultra.cc).

| Transport | Best / Representative Config | Throughput (MiB/s) | Notes |
| --- | --- | ---: | --- |
| HTTPS Range (`http1`) | 8 streams × 16 MiB chunk | **75.84** | Peak (~636 Mbps); independent TCP connections per stream |
| HTTPS Range (`http1`) | 8 streams × 8 MiB chunk | 66.06 | 6×8 MiB: 63.57 MiB/s; 4×8 MiB: 63.10 MiB/s |
| HTTPS Range (`http2`) | 8 streams × 8 MiB chunk | 67.04 | 8×16 MiB: 62.21 MiB/s; 6×16 MiB: 56.65 MiB/s |
| Native SFTP (`russh-sftp`) | 4 streams, 64 in-flight × 128 KiB, 4 MiB chunk | **12.18** | 6.2× slower than HTTPS Range |

### Key Takeaways & Operational Caveat

1. **Ultra.cc HTTP Access vs. WebDAV:** Ultra.cc's built-in **HTTP Access** (`https://<user>.<host>.usbx.me/`) is plain nginx serving `downloads/` over `HTTP/1.1` with `HEAD` + `206 Partial Content` (returning `405` on `PROPFIND`), whereas `/webdav` requires installing a separate WebDAV app. `WebDavTransport::probe` now falls back to `HEAD` + `Range: bytes=0-0` on `405` so plain HTTPS Range works out of the box without requiring WebDAV or `PROPFIND`.
2. **Default Transport Profile:** `HTTP/1.1` multi-range (`http1`, 4–8 streams, 8–16 MiB chunks) is confirmed as the v1 primary default.
3. **Provider Guidance & Fair-Use Risk:** Ultra.cc's documentation explicitly advises *"For simple browser downloads, use HTTP Access. For large or long-running transfers, use SFTP, LFTP, or Rclone."* Using HTTPS Range for automated daemon transfers intentionally diverges from that recommendation due to the 6.2× throughput advantage. To minimize the risk of throttling or Fair Usage Policy issues:
   - Keep `max_global_streams` conservative (default `4–8` streams, never unbounded).
   - Strictly honor HTTP `429`/`503` and `Retry-After` headers with exponential backoff.
   - Retain `SftpTransport` as a first-class fallback (and consider tuning `read_size_kib` to `32` to match OpenSSH `sftp-server`'s packet cap if SFTP throughput becomes important).
