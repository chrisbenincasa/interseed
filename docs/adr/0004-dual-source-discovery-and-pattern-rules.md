# ADR-0004: Dual Source Discovery (Directory + Torrent Client API) & Pattern Auto-Queue

- **Status:** Accepted
- **Date:** 2026-12-16

## Context

SeedSync discovers items solely by scanning a remote directory via `lftp` and queuing matches against user-defined patterns. While directory scanning works on any seedbox, it has a classic race condition: if a torrent client writes or moves files directly into the watched folder, a directory poller can start syncing incomplete files.

The primary user runs **qBittorrent** on Ultra.cc and relies on SeedSync's **pattern-based auto-queue** to automatically pull desired releases while skipping unwanted content.

## Decision

1. **Decouple Discovery (`Source`) from Transfer (`Transport`):**
   - A Profile configures a `Source` to discover `DiscoveredItem`s and a `Transport` to fetch their bytes.
2. **Support Two v1 `Source` Implementations:**
   - **`DirectorySource`:** Polls a remote directory using any list-capable `Transport` (WebDAV/SFTP), with an optional **settle window** (requiring size/`mtime` stability across polls before auto-queuing).
   - **`QBittorrentSource`:** Polls qBittorrent Web API v2, surfacing only 100% completed torrents (`progress == 1.0`, configurable states/categories/tags), mapping remote torrent `save_path` to the configured `Transport` path, and optionally applying a post-commit tag (e.g., `interseed-synced`).
3. **Ordered Pattern-Based Auto-Queue Rules (`QueueRule`):**
   - First-match-wins ordered rule list per Profile supporting glob and regex matching on item name/path, plus optional qBittorrent category/tag and size matchers.
   - Actions: `AutoQueue` (with optional priority, destination override, and extraction toggle), `Ignore`, or `Manual`.
   - Separate file-level exclude patterns (e.g., `**/Sample/**`) applied per item.
   - Web UI includes a live **Rule Preview / Tester** against currently discovered items.
4. **Relative Path Preservation & `*arr` Handoff:**
   - Preserve the exact relative path from the configured remote root into `destination_dir` (e.g. `tv/Show.S01/...` → `<destination_dir>/tv/Show.S01/...`) so Sonarr/Radarr Remote Path Mappings work out of the box, while still supporting explicit `destination_override` per `QueueRule`.
   - Rely on passive atomic commit for Sonarr/Radarr pickup in v1 (plus optional post-commit tagging in qBittorrent, e.g., `interseed-synced`). Direct Sonarr/Radarr refresh API webhooks are deferred to post-v1.
5. **Idempotent History & Safe Local Cleanup:**
   - Track committed items in SQLite by stable `external_id` (torrent infohash for qBittorrent; normalized remote root path for `DirectorySource`) so removing local files after `*arr` import never triggers unintended re-downloads.
   - Provide explicit **Delete Local** and **Force Re-sync** actions in the UI, with no automatic deletion of local committed files in v1 (preventing races against unimported `*arr` items).

## Alternatives Considered

- **Directory scanning only:** Simpler, but loses qBittorrent completion guarantees, category/tag routing, and post-sync tagging.
- **qBittorrent API only:** Locks out users of rTorrent, Deluge, Usenet, or generic remote folders.

## Consequences

- **Positive:** Zero-race torrent discovery on Ultra.cc; preserves and upgrades SeedSync's beloved pattern-based auto-queue; cleanly extensible to rTorrent/Deluge/Transmission later.
- **Negative:** `QBittorrentSource` requires a remote path mapping config (translating qBit's filesystem path to WebDAV/SFTP path). Mitigated by a guided UI setup + connection test that verifies mapped paths exist via `Transport::stat`.
