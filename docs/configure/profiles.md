# Sync Profiles

A **Sync Profile** defines an independent end-to-end pipeline connecting a remote seedbox source and transport to local staging and destination directories. You can run multiple profiles concurrently (for example, separate profiles for TV vs. Movies, or multiple seedbox providers).

## Core Profile Settings

| Setting | Description |
| :--- | :--- |
| **Staging Directory** | Local working directory where `.interseed.part` files are downloaded, verified, and extracted before commit. Prefer a fast native filesystem (SSD/NVMe) and avoid FUSE mounts (`mergerfs`). |
| **Destination Directory** | Final directory where verified releases are atomically committed. Watched by Sonarr/Radarr or your media pipeline. |
| **Auto-Extract** | Enables staging-first recursive extraction of `.rar`, `.zip`, and `.7z` archives prior to commit. |
| **Archive Retention Policy** | `keep_archives` retains original archive volumes alongside extracted output; `discard_archives` removes archive volumes in staging after successful extraction. |
| **File Excludes** | Glob patterns for files to skip during sync (e.g., `*.nfo`, `Sample/*`, `*.txt`). |
| **Max Streams per File** | Maximum concurrent byte-range streams allocated to a single file. Always bounded by the global `max_global_streams` ceiling. |
| **Chunk Size** | Byte-range chunk size tracked in SQLite (default `8 MiB`). |
| **Min Free Space** | Minimum free-space safety buffer required before starting downloads or archive extraction (default `10 GiB`). If available space drops below this threshold, the scheduler pauses cleanly (`PausedLowDisk`). |

## Global Concurrency & Bandwidth Limits

Under **Settings → Bandwidth & Limits**, you can configure:

- **Max Global Streams** — A hard ceiling on total concurrent connections across all profiles and files, preventing seedbox connection-cap errors (such as OpenSSH `MaxStartups`).
- **Default Bandwidth Limit** — Optional global throughput cap (in bytes/sec, `0` = unlimited).
- **Bandwidth Schedules** — Day-of-week and time-of-day windows (e.g., throttle during daytime work hours, full speed overnight).
- **Poll Interval** — How frequently enabled profiles scan their discovery sources (default `30` seconds).
