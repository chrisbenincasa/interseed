# Quick Start

Once `interseed` is running on `http://localhost:8080`, follow these steps to set up your first sync pipeline.

## 1. Secure the Web UI (Optional)

If `interseed` is reachable beyond `localhost`, navigate to **Settings → Security & Backup** and enable **Forms Authentication** with a username and password.

## 2. Create a Sync Profile

Go to **Settings → Sync Profiles** and click **+ Add Profile**.

![Sync Profiles & Settings](../assets/screenshot-settings.png)

A **Profile** binds together:

- **Transport** — How bulk bytes are downloaded (`WebDAV / HTTPS` is recommended for maximum WAN/VPN speed; native `SFTP` is available as a fallback).
- **Discovery Source** — How new releases are found (`qBittorrent Web API v2` or `Remote Directory Watcher`).
- **Verifier** — How integrity is checked after download (`SSH Hash` using `b3sum` / `xxhsum` / `sha256sum`, or `Size Only` if SSH is unavailable).
- **Local Paths** — A fast native **Staging** directory (e.g. `/staging`) and your **Destination** directory (e.g. `/downloads`).

## 3. Run "Test Connection & Probe"

Click **Test Connection & Probe** on your new profile. `interseed` will verify:

- Remote reachability and authentication
- HTTP Range request support (for WebDAV)
- Remote SSH hash tool detection (`b3sum` → `xxhsum` → `sha256sum`)
- Local disk free space and whether the staging path is on a FUSE filesystem

## 4. Browse or Configure Auto-Queue Rules

- **Manual queueing:** Open **Remote Explorer**, browse your seedbox or scan your profile, and queue items with a single click.
- **Automated syncing:** Open **Auto-Queue Rules** to create ordered rules (first match wins) and click **Test Rules (Preview)** to dry-run them against discovered items before enabling automation.

![Remote Explorer](../assets/screenshot-explorer.png)

## 5. Monitor Live Transfers

Switch to **Activity & Queue** to watch aggregate throughput, active stream usage, per-file chunk maps (`Written`, `In-Flight`, `Pending`, `Failed`), and recent transfer events over live SSE.
