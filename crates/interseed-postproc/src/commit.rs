use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use tracing::{debug, warn};

use interseed_core::{TransferError, TransferResult};

/// Linux `FUSE_SUPER_MAGIC` (`0x65735546`, e.g. `mergerfs`).
pub const FUSE_SUPER_MAGIC: u64 = 0x6573_5546;

/// Hidden staging-to-destination cross-filesystem copy directory (ADR-0003).
const COMMIT_TMP_DIR: &str = ".interseed-commit";

/// Hidden trash directory for hardlink-safe directory replacement (ADR-0003).
const TRASH_DIR: &str = ".interseed-trash";

/// Sequential copy buffer size (1 MiB) for cross-filesystem commits.
const COPY_BUF_SIZE: usize = 1024 * 1024;

/// Result of a pre-flight free-space check (ADR-0003).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum DiskSpaceCheck {
    Sufficient {
        available_bytes: u64,
    },
    Insufficient {
        required_bytes: u64,
        available_bytes: u64,
        buffer_bytes: u64,
    },
}

impl DiskSpaceCheck {
    pub fn is_sufficient(&self) -> bool {
        matches!(self, Self::Sufficient { .. })
    }
}

/// Strategy used by [`Committer`] to publish an item into `destination_dir`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommitMode {
    SameFsRename,
    CrossFsCopyThenRename,
}

/// Result of committing a staged item into `destination_dir`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitOutcome {
    pub final_path: PathBuf,
    pub mode: CommitMode,
    pub bytes_copied: u64,
    pub replaced_existing: bool,
}

/// Resolve `path` or its nearest existing ancestor so `statfs` works even if a
/// target subdirectory has not been created yet.
fn nearest_existing_path(path: &Path) -> TransferResult<PathBuf> {
    let mut current = path.to_path_buf();
    loop {
        if current.exists() {
            return Ok(current);
        }
        match current.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => {
                current = parent.to_path_buf();
            }
            _ => {
                return Err(TransferError::LocalIo(format!(
                    "no existing ancestor found for path {}",
                    path.display()
                )));
            }
        }
    }
}

/// Inspect the filesystem hosting `path` via safe `rustix::fs::statfs` and report
/// whether it is a FUSE mount (`FUSE_SUPER_MAGIC`, e.g. `mergerfs`).
pub fn is_fuse_fs(path: &Path) -> TransferResult<bool> {
    let target = nearest_existing_path(path)?;
    let stat = rustix::fs::statfs(&target).map_err(|e| {
        TransferError::LocalIo(format!("statfs failed for {}: {e}", target.display()))
    })?;
    Ok(stat.f_type as u64 == FUSE_SUPER_MAGIC)
}

/// Return the number of unprivileged available bytes on the filesystem hosting `path`
/// via safe `rustix::fs::statfs`.
pub fn available_bytes(path: &Path) -> TransferResult<u64> {
    let target = nearest_existing_path(path)?;
    let stat = rustix::fs::statfs(&target).map_err(|e| {
        TransferError::LocalIo(format!("statfs failed for {}: {e}", target.display()))
    })?;
    let block_size = if stat.f_frsize > 0 {
        stat.f_frsize as u64
    } else {
        stat.f_bsize as u64
    };
    Ok(stat.f_bavail.saturating_mul(block_size))
}

/// Verify that `available_bytes(path) >= required_bytes + min_buffer_bytes` (ADR-0003).
pub fn check_free_space(
    path: &Path,
    required_bytes: u64,
    min_buffer_bytes: u64,
) -> TransferResult<DiskSpaceCheck> {
    let available = available_bytes(path)?;
    let total_needed = required_bytes.saturating_add(min_buffer_bytes);
    if available >= total_needed {
        Ok(DiskSpaceCheck::Sufficient {
            available_bytes: available,
        })
    } else {
        Ok(DiskSpaceCheck::Insufficient {
            required_bytes,
            available_bytes: available,
            buffer_bytes: min_buffer_bytes,
        })
    }
}

/// Validate a relative commit target path (rejects empty paths, root/prefix, or `..`).
pub fn validate_relative_target(relative_target: &Path) -> TransferResult<PathBuf> {
    let mut sanitized = PathBuf::new();
    for component in relative_target.components() {
        match component {
            Component::Normal(part) => sanitized.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(TransferError::Protocol(format!(
                    "invalid relative commit target (must not contain root or '..'): {}",
                    relative_target.display()
                )));
            }
        }
    }
    if sanitized.as_os_str().is_empty() {
        return Err(TransferError::Protocol(
            "relative commit target must not be empty".to_string(),
        ));
    }
    Ok(sanitized)
}

fn validate_item_id(item_id: &str) -> TransferResult<()> {
    if item_id.is_empty()
        || item_id == "."
        || item_id == ".."
        || item_id.contains('/')
        || item_id.contains('\\')
        || item_id.contains('\0')
    {
        return Err(TransferError::Protocol(format!(
            "invalid item_id for commit path: '{item_id}'"
        )));
    }
    Ok(())
}

/// Atomic staging-to-destination committer implementing ADR-0003:
/// - Same-FS: hardlink-safe atomic `rename(2)`.
/// - Cross-FS (`EXDEV` or differing `dev()`): single-stream sequential copy into
///   `destination_dir/.interseed-commit/<item_id>/<name>`, `sync_all()`, then
///   same-FS hardlink-safe atomic `rename(2)`.
#[derive(Debug, Default, Clone, Copy)]
pub struct Committer;

impl Committer {
    pub fn new() -> Self {
        Self
    }

    /// Commit `staged_path` (file or directory) into `destination_dir/<relative_target>`.
    pub async fn commit_item(
        &self,
        item_id: &str,
        staged_path: &Path,
        destination_dir: &Path,
        relative_target: &Path,
    ) -> TransferResult<CommitOutcome> {
        validate_item_id(item_id)?;
        let sanitized_rel = validate_relative_target(relative_target)?;

        let item_id = item_id.to_string();
        let staged_path = staged_path.to_path_buf();
        let destination_dir = destination_dir.to_path_buf();

        tokio::task::spawn_blocking(move || {
            commit_item_sync(&item_id, &staged_path, &destination_dir, &sanitized_rel)
        })
        .await
        .map_err(|e| TransferError::LocalIo(format!("commit task join error: {e}")))?
    }

    /// Force the cross-filesystem sequential-copy + `sync_all()` + same-FS atomic-rename
    /// commit path (also used directly by unit tests on a single test filesystem).
    pub async fn commit_via_cross_fs_copy(
        &self,
        item_id: &str,
        staged_path: &Path,
        destination_dir: &Path,
        relative_target: &Path,
    ) -> TransferResult<CommitOutcome> {
        validate_item_id(item_id)?;
        let sanitized_rel = validate_relative_target(relative_target)?;

        let item_id = item_id.to_string();
        let staged_path = staged_path.to_path_buf();
        let destination_dir = destination_dir.to_path_buf();

        tokio::task::spawn_blocking(move || {
            commit_via_cross_fs_copy_sync(&item_id, &staged_path, &destination_dir, &sanitized_rel)
        })
        .await
        .map_err(|e| TransferError::LocalIo(format!("cross-fs commit task join error: {e}")))?
    }
}

fn commit_item_sync(
    item_id: &str,
    staged_path: &Path,
    destination_dir: &Path,
    sanitized_rel: &Path,
) -> TransferResult<CommitOutcome> {
    if !staged_path.exists() {
        return Err(TransferError::LocalIo(format!(
            "staged path does not exist: {}",
            staged_path.display()
        )));
    }

    let final_path = destination_dir.join(sanitized_rel);
    let final_parent = final_path.parent().ok_or_else(|| {
        TransferError::LocalIo(format!(
            "final commit path has no parent: {}",
            final_path.display()
        ))
    })?;
    fs::create_dir_all(final_parent).map_err(|e| {
        TransferError::LocalIo(format!(
            "failed to create destination parent {}: {e}",
            final_parent.display()
        ))
    })?;

    let staged_parent = staged_path.parent().unwrap_or(staged_path);
    let staged_dev = fs::metadata(staged_parent)
        .map_err(|e| {
            TransferError::LocalIo(format!(
                "failed to stat staging parent {}: {e}",
                staged_parent.display()
            ))
        })?
        .dev();
    let dest_dev = fs::metadata(final_parent)
        .map_err(|e| {
            TransferError::LocalIo(format!(
                "failed to stat destination parent {}: {e}",
                final_parent.display()
            ))
        })?
        .dev();

    if staged_dev != dest_dev {
        debug!(
            item_id,
            staged_dev,
            dest_dev,
            "staging and destination reside on different filesystems; using sequential cross-FS copy"
        );
        return commit_via_cross_fs_copy_sync(item_id, staged_path, destination_dir, sanitized_rel);
    }

    match replace_target_same_fs(item_id, staged_path, destination_dir, &final_path) {
        Ok(replaced_existing) => Ok(CommitOutcome {
            final_path,
            mode: CommitMode::SameFsRename,
            bytes_copied: 0,
            replaced_existing,
        }),
        Err(ReplaceError::CrossDevice) => {
            debug!(
                item_id,
                "same-FS rename returned EXDEV; falling back to sequential cross-FS copy"
            );
            commit_via_cross_fs_copy_sync(item_id, staged_path, destination_dir, sanitized_rel)
        }
        Err(ReplaceError::Other(err)) => Err(err),
    }
}

fn commit_via_cross_fs_copy_sync(
    item_id: &str,
    staged_path: &Path,
    destination_dir: &Path,
    sanitized_rel: &Path,
) -> TransferResult<CommitOutcome> {
    let staged_meta = fs::symlink_metadata(staged_path).map_err(|e| {
        TransferError::LocalIo(format!(
            "failed to stat staged path {}: {e}",
            staged_path.display()
        ))
    })?;

    let final_path = destination_dir.join(sanitized_rel);
    let final_parent = final_path.parent().ok_or_else(|| {
        TransferError::LocalIo(format!(
            "final commit path has no parent: {}",
            final_path.display()
        ))
    })?;
    fs::create_dir_all(final_parent).map_err(|e| {
        TransferError::LocalIo(format!(
            "failed to create destination parent {}: {e}",
            final_parent.display()
        ))
    })?;

    let target_name = final_path.file_name().ok_or_else(|| {
        TransferError::Protocol(format!(
            "final commit path has no file name: {}",
            final_path.display()
        ))
    })?;

    let commit_dir = destination_dir.join(COMMIT_TMP_DIR).join(item_id);
    if commit_dir.exists() {
        fs::remove_dir_all(&commit_dir).map_err(|e| {
            TransferError::LocalIo(format!(
                "failed to clean stale commit temp dir {}: {e}",
                commit_dir.display()
            ))
        })?;
    }
    fs::create_dir_all(&commit_dir).map_err(|e| {
        TransferError::LocalIo(format!(
            "failed to create commit temp dir {}: {e}",
            commit_dir.display()
        ))
    })?;

    let temp_target = commit_dir.join(target_name);
    let copy_result = copy_path_sequential(staged_path, &temp_target);
    let bytes_copied = match copy_result {
        Ok(bytes) => bytes,
        Err(err) => {
            let _ = fs::remove_dir_all(&commit_dir);
            return Err(err);
        }
    };

    let replaced_existing =
        match replace_target_same_fs(item_id, &temp_target, destination_dir, &final_path) {
            Ok(replaced) => replaced,
            Err(ReplaceError::CrossDevice) => {
                let _ = fs::remove_dir_all(&commit_dir);
                return Err(TransferError::LocalIo(format!(
                    "unexpected EXDEV when renaming within destination filesystem: {} -> {}",
                    temp_target.display(),
                    final_path.display()
                )));
            }
            Err(ReplaceError::Other(err)) => {
                let _ = fs::remove_dir_all(&commit_dir);
                return Err(err);
            }
        };

    // Clean up temporary commit directory and original staged payload.
    if let Err(err) = fs::remove_dir_all(&commit_dir) {
        warn!(
            path = %commit_dir.display(),
            error = %err,
            "failed to remove temporary commit directory after successful rename"
        );
    }
    let stage_cleanup = if staged_meta.is_dir() {
        fs::remove_dir_all(staged_path)
    } else {
        fs::remove_file(staged_path)
    };
    if let Err(err) = stage_cleanup {
        warn!(
            path = %staged_path.display(),
            error = %err,
            "failed to remove staged payload after cross-FS commit"
        );
    }

    Ok(CommitOutcome {
        final_path,
        mode: CommitMode::CrossFsCopyThenRename,
        bytes_copied,
        replaced_existing,
    })
}

enum ReplaceError {
    CrossDevice,
    Other(TransferError),
}

fn is_exdev(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::CrossesDevices || err.raw_os_error() == Some(18)
}

/// Hardlink-safe same-filesystem replacement (ADR-0003):
/// - Existing file/symlink: `unlink` target first (leaving any external hardlinks intact),
///   then atomic `rename(2)`.
/// - Existing directory: move target aside into `destination_dir/.interseed-trash/<item_id>`,
///   atomic `rename(2)` new dir into place, then remove trashed directory.
fn replace_target_same_fs(
    item_id: &str,
    source_path: &Path,
    destination_dir: &Path,
    final_path: &Path,
) -> Result<bool, ReplaceError> {
    let existing_meta = match fs::symlink_metadata(final_path) {
        Ok(meta) => Some(meta),
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        Err(err) => {
            return Err(ReplaceError::Other(TransferError::LocalIo(format!(
                "failed to stat existing destination {}: {err}",
                final_path.display()
            ))));
        }
    };

    match existing_meta {
        None => {
            fs::rename(source_path, final_path).map_err(|e| {
                if is_exdev(&e) {
                    ReplaceError::CrossDevice
                } else {
                    ReplaceError::Other(TransferError::LocalIo(format!(
                        "failed to rename {} -> {}: {e}",
                        source_path.display(),
                        final_path.display()
                    )))
                }
            })?;
            Ok(false)
        }
        Some(meta) if meta.is_dir() => {
            let trash_root = destination_dir.join(TRASH_DIR);
            fs::create_dir_all(&trash_root).map_err(|e| {
                ReplaceError::Other(TransferError::LocalIo(format!(
                    "failed to create trash directory {}: {e}",
                    trash_root.display()
                )))
            })?;
            let trash_path = trash_root.join(item_id);
            if trash_path.exists() {
                fs::remove_dir_all(&trash_path).map_err(|e| {
                    ReplaceError::Other(TransferError::LocalIo(format!(
                        "failed to clear stale trash path {}: {e}",
                        trash_path.display()
                    )))
                })?;
            }

            fs::rename(final_path, &trash_path).map_err(|e| {
                ReplaceError::Other(TransferError::LocalIo(format!(
                    "failed to move existing destination dir {} to trash {}: {e}",
                    final_path.display(),
                    trash_path.display()
                )))
            })?;

            if let Err(err) = fs::rename(source_path, final_path) {
                // Attempt rollback of previous destination directory before failing or falling back.
                let _ = fs::rename(&trash_path, final_path);
                if is_exdev(&err) {
                    return Err(ReplaceError::CrossDevice);
                }
                return Err(ReplaceError::Other(TransferError::LocalIo(format!(
                    "failed to rename {} -> {}: {err}",
                    source_path.display(),
                    final_path.display()
                ))));
            }

            if let Err(err) = fs::remove_dir_all(&trash_path) {
                warn!(
                    path = %trash_path.display(),
                    error = %err,
                    "failed to remove trashed destination directory after replacement"
                );
            }
            Ok(true)
        }
        Some(_) => {
            // Existing regular file or symlink: unlink first so any hardlink pointing to
            // the old inode (e.g. Sonarr/Radarr media library) is never mutated in place.
            // Note: we first check if source & dest are on the same device (already checked
            // by caller), and if rename fails with EXDEV we don't want to leave target unlinked.
            fs::remove_file(final_path).map_err(|e| {
                ReplaceError::Other(TransferError::LocalIo(format!(
                    "failed to unlink existing destination file {}: {e}",
                    final_path.display()
                )))
            })?;

            fs::rename(source_path, final_path).map_err(|e| {
                if is_exdev(&e) {
                    ReplaceError::CrossDevice
                } else {
                    ReplaceError::Other(TransferError::LocalIo(format!(
                        "failed to rename {} -> {}: {e}",
                        source_path.display(),
                        final_path.display()
                    )))
                }
            })?;
            Ok(true)
        }
    }
}

/// Single-stream sequential copy of a file or directory tree, calling `sync_all()`
/// on every copied file before returning.
fn copy_path_sequential(src: &Path, dst: &Path) -> TransferResult<u64> {
    let meta = fs::symlink_metadata(src).map_err(|e| {
        TransferError::LocalIo(format!("failed to stat {}: {e}", src.display()))
    })?;

    if meta.is_file() {
        return copy_single_file_sync(src, dst);
    }

    if meta.is_dir() {
        fs::create_dir_all(dst).map_err(|e| {
            TransferError::LocalIo(format!("failed to create dir {}: {e}", dst.display()))
        })?;
        let mut entries: Vec<PathBuf> = fs::read_dir(src)
            .map_err(|e| {
                TransferError::LocalIo(format!("failed to read dir {}: {e}", src.display()))
            })?
            .map(|res| {
                res.map(|entry| entry.path()).map_err(|e| {
                    TransferError::LocalIo(format!(
                        "failed to read dir entry in {}: {e}",
                        src.display()
                    ))
                })
            })
            .collect::<TransferResult<Vec<_>>>()?;
        entries.sort();

        let mut total_bytes = 0u64;
        for entry_src in entries {
            let name = entry_src.file_name().ok_or_else(|| {
                TransferError::LocalIo(format!(
                    "directory entry has no file name: {}",
                    entry_src.display()
                ))
            })?;
            let entry_dst = dst.join(name);
            total_bytes = total_bytes.saturating_add(copy_path_sequential(&entry_src, &entry_dst)?);
        }
        return Ok(total_bytes);
    }

    Err(TransferError::Protocol(format!(
        "unsupported filesystem entry type during commit: {}",
        src.display()
    )))
}

fn copy_single_file_sync(src: &Path, dst: &Path) -> TransferResult<u64> {
    let mut reader = File::open(src).map_err(|e| {
        TransferError::LocalIo(format!(
            "failed to open staged file {} for sequential copy: {e}",
            src.display()
        ))
    })?;
    let mut writer = File::create(dst).map_err(|e| {
        TransferError::LocalIo(format!(
            "failed to create destination temp file {}: {e}",
            dst.display()
        ))
    })?;

    let mut buf = vec![0u8; COPY_BUF_SIZE];
    let mut total = 0u64;
    loop {
        let n = reader.read(&mut buf).map_err(|e| {
            TransferError::LocalIo(format!("read error copying {}: {e}", src.display()))
        })?;
        if n == 0 {
            break;
        }
        writer.write_all(&buf[..n]).map_err(|e| {
            TransferError::LocalIo(format!("write error copying to {}: {e}", dst.display()))
        })?;
        total = total.saturating_add(n as u64);
    }

    writer.sync_all().map_err(|e| {
        TransferError::LocalIo(format!("fsync failed on {}: {e}", dst.display()))
    })?;

    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;
    use tempfile::tempdir;

    #[test]
    fn statfs_reports_available_bytes_and_checks_free_space() {
        let dir = tempdir().unwrap();
        let avail = available_bytes(dir.path()).unwrap();
        assert!(avail > 0, "expected positive available bytes on test fs");

        // FUSE check should succeed cleanly without error.
        let _ = is_fuse_fs(dir.path()).unwrap();

        let sufficient = check_free_space(dir.path(), 1024, 1024).unwrap();
        assert_eq!(
            sufficient,
            DiskSpaceCheck::Sufficient {
                available_bytes: avail
            }
        );
        assert!(sufficient.is_sufficient());

        let insufficient = check_free_space(dir.path(), u64::MAX / 2, u64::MAX / 2).unwrap();
        assert!(!insufficient.is_sufficient());
        match insufficient {
            DiskSpaceCheck::Insufficient {
                required_bytes,
                available_bytes: reported_avail,
                buffer_bytes,
            } => {
                assert_eq!(required_bytes, u64::MAX / 2);
                assert_eq!(buffer_bytes, u64::MAX / 2);
                assert_eq!(reported_avail, avail);
            }
            other => panic!("expected Insufficient, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn same_fs_atomic_commit_moves_file_and_dir() {
        let root = tempdir().unwrap();
        let staging = root.path().join("staging");
        let dest = root.path().join("dest");
        fs::create_dir_all(&staging).unwrap();
        fs::create_dir_all(&dest).unwrap();

        // Single file commit
        let staged_file = staging.join("movie.mkv");
        fs::write(&staged_file, b"movie-v1").unwrap();

        let committer = Committer::new();
        let outcome = committer
            .commit_item("item-1", &staged_file, &dest, Path::new("Movies/movie.mkv"))
            .await
            .unwrap();
        assert_eq!(outcome.mode, CommitMode::SameFsRename);
        assert!(!outcome.replaced_existing);
        assert_eq!(outcome.bytes_copied, 0);
        assert!(!staged_file.exists());
        assert_eq!(fs::read(&outcome.final_path).unwrap(), b"movie-v1");

        // Directory commit
        let staged_dir = staging.join("Season01");
        fs::create_dir_all(&staged_dir).unwrap();
        fs::write(staged_dir.join("ep1.mkv"), b"ep1-v1").unwrap();

        let dir_outcome = committer
            .commit_item("item-2", &staged_dir, &dest, Path::new("Shows/Season01"))
            .await
            .unwrap();
        assert_eq!(dir_outcome.mode, CommitMode::SameFsRename);
        assert!(!dir_outcome.replaced_existing);
        assert!(!staged_dir.exists());
        assert_eq!(
            fs::read(dir_outcome.final_path.join("ep1.mkv")).unwrap(),
            b"ep1-v1"
        );
    }

    #[tokio::test]
    async fn cross_fs_sequential_copy_and_atomic_commit_works() {
        let root = tempdir().unwrap();
        let staging = root.path().join("staging");
        let dest = root.path().join("dest");
        fs::create_dir_all(&staging).unwrap();
        fs::create_dir_all(&dest).unwrap();

        let staged_dir = staging.join("ReleasePack");
        fs::create_dir_all(staged_dir.join("Subs")).unwrap();
        fs::write(staged_dir.join("video.mkv"), b"1234567890").unwrap();
        fs::write(staged_dir.join("Subs/en.srt"), b"subtitle").unwrap();

        let committer = Committer::new();
        let outcome = committer
            .commit_via_cross_fs_copy(
                "item-xfs",
                &staged_dir,
                &dest,
                Path::new("TV/ReleasePack"),
            )
            .await
            .unwrap();

        assert_eq!(outcome.mode, CommitMode::CrossFsCopyThenRename);
        assert_eq!(outcome.bytes_copied, 18);
        assert!(!outcome.replaced_existing);
        assert!(!staged_dir.exists());
        assert_eq!(
            fs::read(outcome.final_path.join("video.mkv")).unwrap(),
            b"1234567890"
        );
        assert_eq!(
            fs::read(outcome.final_path.join("Subs/en.srt")).unwrap(),
            b"subtitle"
        );
        // Temporary commit dir should be cleaned up.
        assert!(!dest.join(COMMIT_TMP_DIR).join("item-xfs").exists());
    }

    #[tokio::test]
    async fn hardlink_safe_replacement_preserves_existing_hardlinked_inode() {
        let root = tempdir().unwrap();
        let staging = root.path().join("staging");
        let dest = root.path().join("dest");
        let library = root.path().join("library");
        fs::create_dir_all(&staging).unwrap();
        fs::create_dir_all(&dest).unwrap();
        fs::create_dir_all(&library).unwrap();

        // Pre-existing destination file + hardlink in Sonarr/Radarr library
        let dest_file = dest.join("movie.mkv");
        fs::write(&dest_file, b"original-v1-content").unwrap();
        let library_hardlink = library.join("Movie (2026).mkv");
        fs::hard_link(&dest_file, &library_hardlink).unwrap();

        let original_inode = fs::metadata(&library_hardlink).unwrap().ino();
        assert_eq!(fs::metadata(&dest_file).unwrap().ino(), original_inode);

        // Commit v2 over the existing destination file
        let staged_v2 = staging.join("movie.mkv");
        fs::write(&staged_v2, b"replaced-v2-content-longer").unwrap();

        let committer = Committer::new();
        let outcome = committer
            .commit_item("item-resync", &staged_v2, &dest, Path::new("movie.mkv"))
            .await
            .unwrap();

        assert!(outcome.replaced_existing);
        assert_eq!(fs::read(&dest_file).unwrap(), b"replaced-v2-content-longer");

        // The hardlinked library file MUST retain its original inode and content!
        let library_meta = fs::metadata(&library_hardlink).unwrap();
        assert_eq!(library_meta.ino(), original_inode);
        assert_eq!(fs::read(&library_hardlink).unwrap(), b"original-v1-content");
        assert_ne!(fs::metadata(&dest_file).unwrap().ino(), original_inode);
    }

    #[tokio::test]
    async fn directory_replacement_replaces_atomically_and_cleans_trash() {
        let root = tempdir().unwrap();
        let staging = root.path().join("staging");
        let dest = root.path().join("dest");
        fs::create_dir_all(&staging).unwrap();
        fs::create_dir_all(dest.join("Release")).unwrap();
        fs::write(dest.join("Release/old.txt"), b"old").unwrap();

        let staged_dir = staging.join("Release");
        fs::create_dir_all(&staged_dir).unwrap();
        fs::write(staged_dir.join("new.txt"), b"new").unwrap();

        let committer = Committer::new();
        let outcome = committer
            .commit_item("item-dir-replace", &staged_dir, &dest, Path::new("Release"))
            .await
            .unwrap();

        assert!(outcome.replaced_existing);
        assert!(!dest.join("Release/old.txt").exists());
        assert_eq!(fs::read(dest.join("Release/new.txt")).unwrap(), b"new");
        assert!(!dest.join(TRASH_DIR).join("item-dir-replace").exists());
    }

    #[tokio::test]
    async fn rejects_traversal_in_relative_target() {
        let root = tempdir().unwrap();
        let staged = root.path().join("file.mkv");
        fs::write(&staged, b"data").unwrap();

        let committer = Committer::new();
        let err = committer
            .commit_item("item-bad", &staged, root.path(), Path::new("../escape.mkv"))
            .await
            .unwrap_err();
        assert!(matches!(err, TransferError::Protocol(_)));

        let err_abs = committer
            .commit_item("item-bad2", &staged, root.path(), Path::new("/etc/passwd"))
            .await
            .unwrap_err();
        assert!(matches!(err_abs, TransferError::Protocol(_)));
    }
}
