# Sonarr & Radarr Integration

`interseed` is designed specifically to feed `*arr` media stacks (Sonarr, Radarr, Plex/Jellyfin) cleanly without partial imports, corrupt files, or broken hardlinks.

## Recommended Storage Layout

```text
/mnt/nvme/interseed-staging/   ← Staging (fast native SSD/NVMe; NEVER FUSE/mergerfs)
/mnt/media/downloads/complete/ ← Destination (watched by Sonarr / Radarr)
/mnt/media/movies/             ← Final media library (same filesystem as Destination for instant hardlinks)
/mnt/media/tv/                 ← Final media library
```

### Why Separate Staging from FUSE / mergerfs?

Parallel multi-stream downloads write out-of-order byte ranges. Writing directly to a FUSE mount (`mergerfs`) or a single spinning HDD causes heavy seek amplification and FUSE overhead.

- `interseed` automatically detects if your `staging_dir` is on a FUSE filesystem and displays a warning in the UI and `/api/v1/status`.
- Keeping `staging_dir` on a local NVMe/SSD and committing sequentially into your HDD/mergerfs `destination_dir` gives you full WAN download speeds with sequential disk writes.

## Atomic Visibility & Hardlink Safety

1. **Zero partial imports:** Sonarr and Radarr never see `.interseed.part` files or half-extracted `.rar` archives because all assembly, hashing, and extraction occur in `staging_dir`.
2. **Hardlink preservation:** When replacing an existing destination path (for example during a Force Re-sync), `interseed` unlinks/swaps the target path via atomic `rename(2)` instead of overwriting an in-use hardlinked inode that Plex or your torrent client may still reference.
3. **Idempotent post-import history:** After Sonarr/Radarr imports or moves a release out of `destination_dir`, `interseed` remembers the item as `Committed` in SQLite and will not re-download it from the seedbox.
4. **Optional qBittorrent post-commit tagging:** Set `post_commit_tag` (e.g., `synced`) on your qBittorrent source profile so you can see at a glance which seedbox torrents have already been pulled home.
