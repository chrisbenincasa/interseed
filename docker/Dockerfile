# syntax=docker/dockerfile:1

# ------------------------------------------------------------------------------
# Stage 1: Build the React/TypeScript/Tailwind SPA into web/dist
# ------------------------------------------------------------------------------
FROM node:22-alpine AS web-builder
WORKDIR /src/web

COPY web/package.json web/package-lock.json ./
RUN npm ci

COPY web/ ./
RUN npm run build

# ------------------------------------------------------------------------------
# Stage 2: Build the release Rust binary with embedded SPA assets
# ------------------------------------------------------------------------------
FROM rust:1-bookworm AS rust-builder
WORKDIR /src

# Copy workspace manifests and source
COPY Cargo.toml Cargo.lock ./
COPY crates/ ./crates/
# Copy compiled SPA so rust-embed bundles it into interseed-server
COPY --from=web-builder /src/web/dist ./web/dist

RUN cargo build --release --locked --bin interseed-server \
    && strip /src/target/release/interseed-server

# ------------------------------------------------------------------------------
# Stage 3: Minimal runtime image with unrar & 7zz for staging auto-extraction
# ------------------------------------------------------------------------------
FROM debian:bookworm-slim AS runtime

RUN sed -i 's/^Components: main$/Components: main non-free/' /etc/apt/sources.list.d/debian.sources \
    && apt-get update \
    && apt-get install -y --no-install-recommends \
        ca-certificates \
        curl \
        tzdata \
        7zip \
        unrar \
    && rm -rf /var/lib/apt/lists/*

RUN groupadd --gid 1000 interseed \
    && useradd --uid 1000 --gid interseed --shell /usr/sbin/nologin --create-home interseed \
    && mkdir -p /config /staging /downloads \
    && chown -R interseed:interseed /config /staging /downloads

COPY --from=rust-builder /src/target/release/interseed-server /usr/local/bin/interseed-server

ENV INTERSEED_DATA_DIR=/config \
    INTERSEED_HOST=0.0.0.0 \
    INTERSEED_PORT=8080 \
    RUST_LOG=interseed_server=info,interseed_core=info

EXPOSE 8080

VOLUME ["/config", "/staging", "/downloads"]

USER interseed:interseed

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD curl -fsS http://127.0.0.1:${INTERSEED_PORT}/api/v1/auth/status >/dev/null || exit 1

ENTRYPOINT ["/usr/local/bin/interseed-server"]
