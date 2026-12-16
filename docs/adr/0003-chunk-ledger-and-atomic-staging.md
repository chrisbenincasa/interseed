# ADR-0003: SQLite Chunk Ledger, Write Coalescing, and Atomic Staging/Commit

- **Status:** Accepted
- **Date:** 2026-12-16

## Context

In our SeedSync incident, `lftp` `pget` pre-allocated full zero-filled (`0x00`) target files directly on a `mergerfs` FUSE pool and wrote segments concurrently. When SFTP segments dropped or FUSE stalled, unwritten byte ranges stayed `0x00` while the file retained its expected size and `mtime`, causing silent Matroska corruption (Plex deep-seek hangs) and preventing re-downloads.

Additionally, Sonarr/Radarr continuously watch destination folders and can prematurely grab partially transferred files, or re-hardlink stale corrupt copies when download and library paths overlap.

## Decision

1. **Explicit SQLite Chunk Ledger:**
   - Split files above a small threshold (e.g., `> 16 MiB`) into fixed byte ranges (`chunks`, default `8 MiB`, configurable `4–32 MiB`).
   - Track each chunk's state (`Pending`, `InFlight`, `Written`, `Failed`) in SQLite.
   - A chunk is marked `Written` **only after** receiving the exact expected byte count from the transport and completing its write to disk. Completion is never inferred from file size or `mtime`.
2. **Buffered Write Coalescing (Critical for Native HDD Deployments):**
   - Buffer incoming network bytes per worker (e.g., `2–4 MiB` or full `8 MiB` chunk) before issuing positioned writes (`pwrite`) to `.interseed.part`, minimizing random head seeks on single native spinning HDDs (the primary initial deployment) as well as FUSE overhead.
3. **Mandatory Staging, FUSE Detection & Atomic Commit:**
   - All downloads, verifications, and archive extractions happen inside a profile's `staging_dir` (on a single native HDD initially, with seamless support for a dedicated SSD staging disk later).
   - Detect FUSE filesystems (`FUSE_SUPER_MAGIC`) on `staging_dir` at startup/validation and surface a prominent warning in the UI Diagnostics page.
   - On **Commit** to `destination_dir`:
     - **Same filesystem:** single atomic `rename(2)`.
     - **Cross-filesystem (`EXDEV`, e.g., future SSD staging → HDD/`mergerfs`):** single-stream sequential copy into `destination_dir/.interseed-commit/<item_id>/...`, `fsync()`, then same-filesystem atomic `rename(2)` into the visible destination path.
   - **Hardlink-Safe Conflict Replacement (Force Re-sync / Existing Target):** Never overwrite an existing destination file in place (which would mutate a Sonarr/Radarr hardlinked inode). For single files, `unlink()` the existing target then `rename()` the new file into place. For directories, move the existing target aside into `destination_dir/.interseed-trash/<item_id>`, `rename()` the new directory into place, then remove the trashed directory.
4. **Disk-Space Pre-Flight & Queue Auto-Pause:**
   - Before starting a download or archive extraction, verify `available_bytes >= required_bytes + min_free_space_buffer` (default `10 GiB`, configurable).
   - If insufficient space is available, transition the scheduler into a `PausedLowDisk` state with a clear UI alert rather than failing jobs on `ENOSPC`, and resume automatically once free space recovers.
5. **Crash & VPN-Drop Recovery:**
   - On daemon startup or transport reconnect, any `InFlight` chunks reset to `Pending` and resume seamlessly without losing completed chunks.

## Alternatives Considered

- **Sidecar `.meta` files instead of SQLite:** Simpler per file, but harder to query globally for Web UI chunk maps, crash-atomic state transitions, and history/deduplication.
- **Downloading directly to destination with `.part` suffix:** Still exposes `mergerfs`/HDD to multi-stream random offset writes and fails cleanly on multi-file directory releases (season packs) where atomic reveal of the folder is desirable.

## Consequences

- **Positive:** Eliminates `0x00` hole corruption by construction; keeps spinning HDDs and `mergerfs` restricted to clean sequential writes; guarantees Sonarr/Radarr only ever see complete, verified files; resumable across VPN drops and restarts.
- **Negative:** Cross-filesystem staging requires extra temporary disk space (equal to active/extracting items) and one local sequential copy at commit time. Considered an essential trade-off for data integrity and HDD health; pre-flight disk-space checks will prevent staging exhaustion.
