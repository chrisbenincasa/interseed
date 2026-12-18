# Security Policy

## Reporting a vulnerability

Report vulnerabilities privately through [GitHub's vulnerability reporting](https://github.com/chrisbenincasa/interseed/security/advisories/new). Do not open a public issue.

Please include:

- The `interseed` version and how it is deployed (Docker, standalone binary, or built from source)
- Steps that reproduce the issue against a real `interseed` build
- What an attacker can achieve and what level of access they need first

## AI and scanner output

You may use AI tools or automated scanners to look for issues. Before reporting one, verify and reproduce it yourself against a running `interseed` build. Reports consisting of unconfirmed AI or scanner output will be closed without a detailed response.

## Supported versions

Only the latest release (and `main` during pre-1.0 development) receives security fixes.

## Security notes for operators

- **Credentials at rest:** Profile secrets (WebDAV, SFTP, SSH, qBittorrent) are encrypted in SQLite using `secret.key` in `INTERSEED_DATA_DIR`. Protect `INTERSEED_DATA_DIR` with restrictive filesystem permissions (`0700` / `0600`).
- **Authentication:** Enable `forms` authentication (or place `interseed` behind a reverse proxy with authentication) before exposing the Web UI outside a trusted local network.
- **Host key verification:** SSH/SFTP host key verification uses `known_hosts` by default. Avoid enabling `insecure_accept_any_host_key` in production.
- **Archive extraction:** Auto-extraction validates archive member paths against Zip-Slip traversal and refuses symlinks, and invokes `unrar`/`7zz` with `--` argument isolation.
