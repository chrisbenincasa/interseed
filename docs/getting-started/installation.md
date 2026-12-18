# Installation

`interseed` ships as a multi-architecture Docker image (`linux/amd64`, `linux/arm64`) and can also be compiled as a single standalone Rust binary with the Web UI embedded.

## Docker Compose (Recommended)

The Docker image bundles `interseed-server` alongside `unrar` and `7zz` for staging-first archive extraction.

Create a `docker-compose.yml`:

```yaml
services:
  interseed:
    image: ghcr.io/chrisbenincasa/interseed:latest
    container_name: interseed
    restart: unless-stopped
    ports:
      - "8080:8080"
    environment:
      - TZ=America/New_York
      - INTERSEED_DATA_DIR=/config
      - INTERSEED_HOST=0.0.0.0
      - INTERSEED_PORT=8080
      - RUST_LOG=interseed_server=info,interseed_core=info
    volumes:
      # SQLite database (interseed.db) and encryption key (secret.key)
      - ./config:/config
      # Fast local native disk / NVMe staging (avoid FUSE/mergerfs)
      - /mnt/nvme/interseed-staging:/staging
      # Final atomic commit destination watched by Sonarr / Radarr
      - /mnt/media/downloads/complete:/downloads
      # Optional: SSH known_hosts and private keys for SFTP / SSH hash verification
      # - ~/.ssh:/home/interseed/.ssh:ro
```

Start the container:

```bash
docker compose up -d
```

Open `http://localhost:8080` in your browser.

!!! tip "Permissions"
    The container runs as non-root user `interseed` (`UID 1000`, `GID 1000`). Ensure the host directories mounted to `/config`, `/staging`, and `/downloads` are writable by UID/GID `1000`, or set `user: "<uid>:<gid>"` in your Compose service.

## Building the Docker Image Locally

From the repository root:

```bash
docker build -f docker/Dockerfile -t interseed:local .
```

## Building from Source

### Prerequisites

- **Rust 1.85+** (edition 2024)
- **Node.js 22+** (for building the embedded React SPA)
- **Optional extraction tools on `PATH`:**
  - `unrar` (RARLAB `unrar` for `.rar` / multi-volume `.partN.rar` archives)
  - `7zz` (7-Zip for `.7z` archives)
  - `.zip` extraction is built in pure Rust with no external binary required.

### Compile & Run

```bash
git clone https://github.com/chrisbenincasa/interseed.git
cd interseed

# Build the frontend SPA and release Rust server binary
npm --prefix web ci
npm --prefix web run build
cargo build --release -p interseed-server

# Run the daemon
./target/release/interseed-server --data-dir ./data --host 0.0.0.0 --port 8080
```

If you have [`just`](https://github.com/casey/just) installed, `just ui-install && just build` runs the full frontend + release binary build automatically.
