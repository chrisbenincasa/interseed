# Discovery Sources

A **Source** discovers candidate releases on your seedbox and reports them as `Item`s to the rule engine.

## qBittorrent Web API v2 (Recommended)

When your seedbox runs qBittorrent, the `qbittorrent` source discovers completed torrents directly from the Web API — including category, tags, tracker metadata, and exact file lists — so you never download half-finished torrents.

| Field | Description |
| :--- | :--- |
| `base_url` | qBittorrent WebUI URL (e.g., `https://user.host.usbx.me/qbittorrent`). |
| `username` / `password` | qBittorrent WebUI credentials. |
| `allowed_states` | Torrent states eligible for discovery (defaults to completed/seeding states). |
| `category_filter` | Optional category filter to scope discovery. |
| `tag_filter` | Optional tag filter to scope discovery. |
| `remote_path_from` | Prefix of qBittorrent's `save_path` on the seedbox (e.g., `/home/user/downloads/qbittorrent`). |
| `remote_path_to` | Corresponding path prefix as seen by your Transport (e.g., `downloads/qbittorrent` for WebDAV). |
| `post_commit_tag` | Optional tag applied to the torrent in qBittorrent after `interseed` commits it locally (e.g., `synced`). |

## Directory Watcher

The `directory` source scans a remote directory via your profile's Transport (`WebDAV` PROPFIND or `SFTP` readdir).

| Field | Description |
| :--- | :--- |
| `remote_root` | Remote directory path relative to the transport root (e.g., `downloads/complete`). |
| `settle_window_secs` | Optional stability window — files whose size or `mtime` changed within this window are skipped until they settle. |
