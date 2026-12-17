set dotenv-load
set shell := ["bash", "-euo", "pipefail", "-c"]

# List available recipes
default:
    @just --list

# Run Rust API server (:8080) and Vite UI dev server (:5173) with live reload
dev:
    #!/usr/bin/env bash
    set -euo pipefail
    trap 'kill 0 2>/dev/null || true' EXIT INT TERM
    echo "Starting interseed-server (:8080) and Vite HMR (:5173)..."
    echo "Open http://localhost:5173 (or http://<host-ip>:5173) for live-reloading UI"
    (CARGO_TERM_COLOR=always INTERSEED_DEV_CORS=true cargo run -p interseed-server 2>&1 | sed -u 's/^/[api] /') &
    (FORCE_COLOR=1 npm --prefix web run dev 2>&1 | sed -u 's/^/[ui]  /') &
    wait -n

# Run only the Rust API server (:8080)
dev-api:
    INTERSEED_DEV_CORS=true cargo run -p interseed-server

# Run only the Vite UI dev server (:5173; override backend with VITE_API_TARGET=http://<host>:8080)
dev-ui:
    npm --prefix web run dev

# Install frontend npm dependencies
ui-install:
    npm --prefix web install

# Build production React SPA into web/dist (embedded by interseed-server)
ui-build:
    npm --prefix web run build

# Build production web assets and release Rust server binary
build: ui-build
    cargo build --release -p interseed-server

# Run frontend typecheck, Rust clippy, and workspace tests
check:
    npm --prefix web run typecheck
    cargo clippy --workspace --all-targets
    cargo test --workspace

# Run Rust workspace tests
test:
    cargo test --workspace
