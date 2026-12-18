# Transports (WebDAV & SFTP)

`interseed` decouples bulk data transfer (**Transport**) from release discovery (**Source**) and integrity verification (**Verifier**). For example, you can discover torrents via qBittorrent's Web API, pull bulk bytes over multi-range HTTPS/WebDAV, and verify hashes over SSH — all in a single profile.

## WebDAV / HTTPS (Recommended)

WebDAV over HTTPS is the primary high-throughput transport. It fetches fixed-size byte ranges (`Range: bytes=...`) in parallel using `reqwest` with `rustls`.

| Field | Description |
| :--- | :--- |
| `base_url` | Root WebDAV URL (e.g., `https://user.host.usbx.me/webdav`). |
| `username` / `password` | HTTP Basic authentication credentials. |
| `bearer_token` | Optional Bearer token (used instead of Basic auth if provided). |
| `http_version` | `auto` (default), `http1_only`, or `http2_adaptive`. Some seedbox Nginx proxies deliver higher parallel range throughput with `http1_only`. |
| `accept_invalid_certs` | Skip TLS certificate verification (default `false`; only enable for self-signed LAN endpoints). |

## Native SFTP (`russh`)

When WebDAV is unavailable, `interseed` includes a pure-Rust pooled SFTP transport built on `russh` and `russh-sftp` with deep read pipelining — no `lftp` or external `ssh` subprocesses required.

| Field | Description |
| :--- | :--- |
| `host` / `port` | Seedbox SSH hostname and port (default `22`). |
| `username` | SSH login username. |
| `password` or `private_key_path` | Authenticate with password or private key file (+ optional `passphrase`). |
| `root_dir` | Remote base directory prefix (e.g., `/home/username`). |
| `max_sessions` | Maximum pooled SSH sessions (default `4`). Keep within your seedbox's `MaxStartups` limit. |
| `max_in_flight` | Pipelined SFTP read requests per session (default `64`). |
| `read_size_kib` | SFTP read packet size in KiB (default `128`). |
| `insecure_accept_any_host_key` | Opt out of `~/.ssh/known_hosts` host key checking (default `false`). |

!!! warning "SSH Host Keys in Docker"
    By default, `interseed` verifies SSH host keys against `~/.ssh/known_hosts`. When running in Docker, mount your `known_hosts` file read-only to `/home/interseed/.ssh/known_hosts` (or pre-populate it with `ssh-keyscan`).
