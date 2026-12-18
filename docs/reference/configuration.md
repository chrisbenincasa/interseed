# Configuration & Environment

`interseed-server` is configured via CLI flags or environment variables for bootstrap settings, while Sync Profiles, Auto-Queue Rules, Bandwidth Schedules, and Authentication are managed in the Web UI and persisted in SQLite (`interseed.db`).

## CLI Flags & Environment Variables

| CLI Flag | Environment Variable | Default | Description |
| :--- | :--- | :--- | :--- |
| `--data-dir` | `INTERSEED_DATA_DIR` | `./data` | Directory storing `interseed.db` and the local encryption key `secret.key`. |
| `--host` | `INTERSEED_HOST` | `0.0.0.0` | Network interface bind address. |
| `--port` | `INTERSEED_PORT` | `8080` | HTTP listen port for the Web UI and REST/SSE API. |
| `--dev-cors` | `INTERSEED_DEV_CORS` | `false` | Enables permissive CORS headers for local Vite development. |
| — | `RUST_LOG` | `info` | Standard `tracing-subscriber` log filter (e.g., `interseed_server=debug,interseed_core=info`). |

## Data Directory Layout

Inside `INTERSEED_DATA_DIR`:

- `interseed.db` (plus `-wal` / `-shm`) — SQLite database holding profiles, items, chunk ledgers, rules, settings, and transfer events.
- `secret.key` — Local symmetric encryption key used to encrypt stored profile credentials at rest (ChaCha20-Poly1305).

!!! warning "Back up `secret.key` with `interseed.db`"
    If you move or restore `interseed.db`, keep the matching `secret.key` with it (or use **Settings → Security & Backup → Export** for portable JSON backups).

## Authentication & API Access

Under **Settings → Security & Backup**, you can choose between:

- `none` — Open access (suitable only for localhost or behind an authenticating reverse proxy).
- `forms` — Username/password login (Argon2id password hashing + HttpOnly session cookie) plus a rotatable API key for programmatic REST/SSE calls (`X-Api-Key` header).
