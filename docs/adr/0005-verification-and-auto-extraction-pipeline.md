# ADR-0005: Post-Transfer Verification and Staging-First Auto-Extraction

- **Status:** Accepted
- **Date:** 2026-12-16

## Context

Two operational needs must sit cleanly between download completion and atomic commit to the `*arr` destination:
1. **End-to-End Integrity Verification:** Even with a chunk ledger preventing unwritten byte ranges, hardware faults, upstream truncation, or proxy glitches can still corrupt data. On Ultra.cc (and most seedboxes), SSH shell access is available to compute remote cryptographic hashes.
2. **Auto-Extraction:** Many scene releases arrive as multi-volume `.rar` (`.rar`/`.r00` or `.part01.rar`), `.zip`, or `.7z` archives. SeedSync's built-in auto-extraction is heavily relied upon so Sonarr/Radarr can import unpacked media automatically without manual intervention.

## Decision

1. **Pluggable `Verifier` Pipeline (Pre-Extraction, Pre-Commit):**
   - **Base (always on):** Chunk ledger completeness + exact byte length match.
   - **Default when SSH is configured (`SshHashVerifier`):** Enabled by default whenever a profile provides SSH credentials (toggleable per profile). On connection probe, detects and caches the fastest available remote hasher (`b3sum` → `xxhsum` → `sha256sum`), runs it over a pooled SSH exec channel, and compares against a sequential disk read hash of the staged local file. Reading back from disk intentionally validates local storage persistence in addition to network transfer.
   - **Optional fallbacks:** `.sfv` CRC32 check when present; optional media sanity check hook (e.g., `mkvmerge`/`ffprobe`) for WebDAV-only seedboxes without SSH.
   - On verification failure: purge staged file + chunk ledger and automatically re-queue (bounded by `max_verify_retries`).
2. **Staging-First Auto-Extraction:**
   - Runs **inside `staging_dir`** after verification passes and **before** `Commit`, so Sonarr/Radarr never sees half-extracted media.
   - Supports `.rar` (legacy + RAR5, multi-volume), `.zip`, and `.7z`.
   - Walks the staged item tree recursively (up to depth 2), handling top-level release archives, per-episode subfolder archives, and `Subs/*.rar` by extracting each archive into its parent directory.
   - Uses `unrar` / `7zz` binaries (bundled in the official Docker image, runtime-detected on bare metal) for RAR5/7z and pure-Rust `zip` (or `7zz`) for ZIP.
   - Enforces **disk-space pre-flight checks** and **path traversal (Zip-Slip) validation** before extracting.
   - Configurable **Archive Retention Policy**: **`KeepArchives` by default** (commits both extracted media and original archive volumes), with `DiscardArchives` selectable per profile.
   - **Extraction Failure Handling:** On failure (e.g., password-protected archive, corrupt upstream RAR, or missing `unrar`), marks the item `Failed`, surfaces extractor stderr in the UI, preserves staged files, and provides explicit **Retry Extract** and **Commit As-Is (Unextracted)** recovery actions.

## Alternatives Considered

- **In-memory hashing during chunk download:** Cannot hash standard `SHA-256` across out-of-order parallel chunks, and wouldn't catch local disk write errors. Sequential post-write readback on staging SSD/disk is fast and verifies actual persisted bytes.
- **Pure-Rust RAR extraction:** RAR5 is proprietary with no mature, battle-tested pure-Rust decoder; delegating to `unrar`/`7zz` inside a controlled subprocess with argument isolation is far more reliable for scene releases.
- **Extracting in-place in `destination_dir`:** Causes Sonarr/Radarr to detect and fail on partially extracted `.mkv` files.

## Consequences

- **Positive:** Cryptographic proof of bit-for-bit parity before media enters the library; seamless handling of RAR/ZIP/7z scene releases without racing `*arr` imports; safe against disk exhaustion and zip-slip attacks.
- **Negative:** Adds runtime dependency on `unrar`/`7zz` for RAR/7z extraction on bare-metal installs (handled cleanly by bundling in Docker and surfacing tool availability clearly in the UI Diagnostics page). Remote SSH hashing also consumes a few seconds of seedbox disk read I/O per large file, so it will be configurable per profile (e.g., enabled for media files or all files > threshold).
