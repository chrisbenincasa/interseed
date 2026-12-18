# Verification, Extraction & Atomic Commit

Every `Item` progresses through an explicit state machine persisted in SQLite:

```mermaid
flowchart LR
    Discovered --> Queued --> Downloading --> Verifying
    Verifying --> Extracting --> Committing --> Committed
    Verifying -->|no archives| Committing
    Verifying -.->|hash mismatch| Downloading
    Downloading -.-> Paused
```

## Persistent Chunk Ledger

Every `FileTask` is divided into fixed-size chunks (default `8 MiB`) tracked individually in SQLite (`Pending`, `InFlight`, `Written`, `Failed`).

- If the daemon restarts or the WAN/VPN connection drops, `interseed` resumes from the exact unwritten chunks without re-downloading completed ranges.
- A file is never marked complete based on byte size or `mtime` alone.

## Remote SSH Hash Verification

When a profile is configured with the `ssh_hash` verifier, `interseed` computes a local hash of the staged file and compares it against the remote file's hash over SSH, automatically probing for the fastest available tool on the seedbox:

1. `b3sum` (BLAKE3 — fastest)
2. `xxhsum` (xxHash64)
3. `sha256sum` (SHA-256 — universally available)

If a mismatch is detected, `interseed` retries the affected transfer rather than committing corrupted bytes.

## Staging-First Auto-Extraction

If **Auto-Extract** is enabled on the profile (or overridden by a Queue Rule), `interseed` extracts archives inside the staging directory before commit:

- **`.zip`** — Pure Rust extraction (`zip` crate), zero external dependencies.
- **`.rar` / multi-volume `.part01.rar` / `.r00`..`.r99`** — Invokes `unrar` with strict `--` argument isolation and `-p-` (non-interactive).
- **`.7z`** — Invokes `7zz` with strict `--` argument isolation.
- **Security & Disk Safety** — Every archive member path is validated against Zip-Slip (`..`, absolute paths, Windows drive prefixes, symlinks) and checked against `min_free_space_bytes` before extracting a single byte.

## Atomic Commit

Once verification and extraction succeed, `interseed` commits the staging output into `destination_dir`:

- **Same filesystem:** Instant atomic `rename(2)`.
- **Cross-filesystem (e.g., NVMe staging → HDD/mergerfs destination):** Sequential copy to a hidden temporary path in the destination directory, `fsync`, and atomic `rename(2)` into the final path.

Once an `Item` reaches `Committed`, its identity is recorded in SQLite so moving or importing files via Sonarr/Radarr will never trigger a re-download unless you explicitly choose **Force Re-sync**.
