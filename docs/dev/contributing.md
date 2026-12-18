# Contributing

Contributions, bug reports, and architecture discussions are welcome!

## Workspace Layout

```text
crates/
  interseed-core/       # Domain model, SQLite persistence, chunk runner, scheduler, crypto
  interseed-transport/  # WebDAV/HTTPS & native russh SFTP transports + SSH remote hasher
  interseed-source/     # Directory watcher, qBittorrent Web API v2, ordered rule engine
  interseed-postproc/   # Verifiers, staging auto-extractor (zip/unrar/7zz), atomic commit
  interseed-server/     # Axum REST/SSE API, auth, embedded React SPA (rust-embed)
  interseed-bench/      # Transport benchmark & live read-only smoke CLI
web/                    # React 19 + TypeScript + Vite + Tailwind v4 SPA
docker/                 # Multi-stage Dockerfile & docker-compose.yml
docs/                   # MkDocs Material documentation, design.md, and ADRs
```

## Local Development

Prerequisites: Rust 1.85+, Node.js 22+, and [`just`](https://github.com/casey/just).

```bash
# Install frontend dependencies
just ui-install

# Run Rust API server (:8080) + Vite HMR dev server (:5173)
just dev
```

Open `http://localhost:5173` for the hot-reloading UI proxied to the Rust backend on `:8080`.

## Running Checks

Before opening a pull request, run the full check suite:

```bash
just check
```

This runs:

1. `npm --prefix web run typecheck`
2. `cargo clippy --workspace --all-targets`
3. `cargo test --workspace`

Also ensure Rust formatting passes `cargo fmt --all -- --check`.

## Documentation Preview

To preview this MkDocs Material site locally:

```bash
pip install mkdocs-material mkdocs-glightbox
mkdocs serve
```

To verify there are no broken links or warnings (matching CI):

```bash
mkdocs build --strict
```
