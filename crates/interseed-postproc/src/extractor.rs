use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use tokio::process::Command;
use tracing::{debug, info};
use zip::ZipArchive;

use interseed_core::{ArchiveRetentionPolicy, TransferError, TransferResult};

use crate::commit::{DiskSpaceCheck, check_free_space};

/// Default free-space safety buffer (10 GiB per ADR-0003).
pub const DEFAULT_MIN_FREE_SPACE_BYTES: u64 = 10 * 1024 * 1024 * 1024;

/// Configuration for [`AutoExtractor`] (ADR-0005, design.md Section 6.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoExtractConfig {
    /// Maximum directory recursion and nested archive depth (default: `2`).
    pub max_depth: usize,
    /// Whether to keep or discard archive volumes after successful extraction.
    pub retention: ArchiveRetentionPolicy,
    /// Minimum free space buffer required on the staging filesystem after extraction.
    pub min_free_space_bytes: u64,
    /// Path or binary name for `unrar`.
    pub unrar_bin: PathBuf,
    /// Path or binary name for `7zz` (7-Zip).
    pub seven_zip_bin: PathBuf,
}

impl Default for AutoExtractConfig {
    fn default() -> Self {
        Self {
            max_depth: 2,
            retention: ArchiveRetentionPolicy::KeepArchives,
            min_free_space_bytes: DEFAULT_MIN_FREE_SPACE_BYTES,
            unrar_bin: PathBuf::from("unrar"),
            seven_zip_bin: PathBuf::from("7zz"),
        }
    }
}

/// Runtime availability of external extraction binaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolAvailability {
    pub unrar: bool,
    pub seven_zip: bool,
}

/// Detect whether default `unrar` and `7zz` binaries are executable on `PATH`.
pub fn detect_tools() -> ToolAvailability {
    detect_tools_with(Path::new("unrar"), Path::new("7zz"))
}

/// Detect whether the configured `unrar` and `7zz` binaries are executable.
pub fn detect_tools_with(unrar_bin: &Path, seven_zip_bin: &Path) -> ToolAvailability {
    ToolAvailability {
        unrar: is_executable_available(unrar_bin),
        seven_zip: is_executable_available(seven_zip_bin),
    }
}

fn is_executable_available(bin: &Path) -> bool {
    if bin.as_os_str().is_empty() {
        return false;
    }
    if bin.components().count() > 1 {
        return is_executable_file(bin);
    }
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    for dir in std::env::split_paths(&path_var) {
        if is_executable_file(&dir.join(bin)) {
            return true;
        }
    }
    false
}

fn is_executable_file(path: &Path) -> bool {
    match fs::metadata(path) {
        Ok(meta) if meta.is_file() => (meta.permissions().mode() & 0o111) != 0,
        _ => false,
    }
}

/// Supported archive container formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchiveKind {
    Zip,
    SevenZip,
    Rar,
}

/// A discovered archive entry point along with all sibling volume files belonging to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredArchive {
    pub kind: ArchiveKind,
    /// Primary archive file passed to the extractor (e.g. `release.rar` or `release.part01.rar`).
    pub entry_path: PathBuf,
    /// All volume files belonging to this archive (including `entry_path`), used for
    /// [`ArchiveRetentionPolicy::DiscardArchives`] cleanup and disk-space estimation.
    pub volume_paths: Vec<PathBuf>,
}

/// Summary returned after running [`AutoExtractor::extract_staging_tree`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractReport {
    pub archives_extracted: usize,
    pub files_extracted: usize,
    pub archives_discarded: usize,
}

/// Strict Zip-Slip path traversal guard for archive member names.
///
/// Rejects empty paths, NUL bytes, Windows drive prefixes, absolute paths, and any `..`
/// parent directory components.
pub fn validate_archive_member_path(member: &str) -> TransferResult<PathBuf> {
    if member.is_empty() || member.contains('\0') {
        return Err(TransferError::Protocol(format!(
            "invalid archive member path (empty or NUL): '{member}'"
        )));
    }

    // Normalize backslashes so Windows-created archives cannot smuggle `..\` traversal.
    let normalized = member.replace('\\', "/");

    // Reject Windows drive-letter prefixes like `C:/foo` or `C:foo`.
    let bytes = normalized.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(TransferError::Protocol(format!(
            "archive member path contains drive prefix (zip-slip): '{member}'"
        )));
    }

    if normalized.starts_with('/') {
        return Err(TransferError::Protocol(format!(
            "archive member path is absolute (zip-slip): '{member}'"
        )));
    }

    let mut sanitized = PathBuf::new();
    for component in Path::new(&normalized).components() {
        match component {
            Component::Normal(part) => sanitized.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(TransferError::Protocol(format!(
                    "archive member path escapes target directory (zip-slip): '{member}'"
                )));
            }
        }
    }

    if sanitized.as_os_str().is_empty() {
        return Err(TransferError::Protocol(format!(
            "archive member path resolves to empty path: '{member}'"
        )));
    }

    Ok(sanitized)
}

/// Parse a filename for modern multi-volume RAR naming (`<stem>.part<N>.rar`).
/// Returns `(lowercase_stem, part_number)` if matched.
fn parse_part_rar(file_name: &str) -> Option<(String, u32)> {
    let lower = file_name.to_ascii_lowercase();
    let without_rar = lower.strip_suffix(".rar")?;
    let (stem, part_tag) = without_rar.rsplit_once(".part")?;
    if stem.is_empty() || part_tag.is_empty() || !part_tag.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let part_num = part_tag.parse::<u32>().ok()?;
    Some((stem.to_string(), part_num))
}

/// Parse a filename for legacy secondary RAR volumes (`<stem>.r00`..`<stem>.r99`).
/// Returns `lowercase_stem` if matched.
fn parse_legacy_rar_volume(file_name: &str) -> Option<String> {
    let lower = file_name.to_ascii_lowercase();
    let (stem, ext) = lower.rsplit_once('.')?;
    if stem.is_empty() {
        return None;
    }
    let ext_bytes = ext.as_bytes();
    if ext_bytes.len() == 3
        && ext_bytes[0] == b'r'
        && ext_bytes[1].is_ascii_digit()
        && ext_bytes[2].is_ascii_digit()
    {
        return Some(stem.to_string());
    }
    None
}

/// Discover all extractable archives in a single directory (non-recursive), grouping
/// multi-volume RAR sets so secondary volumes (`.part02.rar`, `.r00`..`.r99`) are never
/// extracted twice while all sibling volume paths are collected for cleanup.
pub fn discover_archives_in_dir(dir: &Path) -> TransferResult<Vec<DiscoveredArchive>> {
    let mut files: Vec<PathBuf> = Vec::new();
    for entry_res in fs::read_dir(dir).map_err(|e| {
        TransferError::LocalIo(format!("failed to read directory {}: {e}", dir.display()))
    })? {
        let entry = entry_res.map_err(|e| {
            TransferError::LocalIo(format!("failed to read entry in {}: {e}", dir.display()))
        })?;
        let path = entry.path();
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        if meta.is_file() {
            files.push(path);
        }
    }
    files.sort();

    let mut discovered: Vec<DiscoveredArchive> = Vec::new();

    // Multi-volume `.partN.rar` groups keyed by lowercase stem.
    // Value: (entry_volume_part_1, all_volume_paths).
    let mut part_rar_groups: BTreeMap<String, (Option<PathBuf>, Vec<PathBuf>)> = BTreeMap::new();

    // Legacy `.rar` + `.r00`..`.r99` groups keyed by lowercase stem.
    let mut legacy_rar_groups: BTreeMap<String, (Option<PathBuf>, Vec<PathBuf>)> = BTreeMap::new();

    for path in files {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();

        if lower.ends_with(".zip") {
            discovered.push(DiscoveredArchive {
                kind: ArchiveKind::Zip,
                entry_path: path.clone(),
                volume_paths: vec![path],
            });
        } else if lower.ends_with(".7z") {
            discovered.push(DiscoveredArchive {
                kind: ArchiveKind::SevenZip,
                entry_path: path.clone(),
                volume_paths: vec![path],
            });
        } else if let Some((stem, part_num)) = parse_part_rar(name) {
            let group = part_rar_groups.entry(stem).or_default();
            if part_num == 1 && group.0.is_none() {
                group.0 = Some(path.clone());
            }
            group.1.push(path);
        } else if let Some(stem) = lower.strip_suffix(".rar") {
            if !stem.is_empty() {
                let group = legacy_rar_groups.entry(stem.to_string()).or_default();
                group.0 = Some(path.clone());
                group.1.push(path);
            }
        } else if let Some(stem) = parse_legacy_rar_volume(name) {
            let group = legacy_rar_groups.entry(stem).or_default();
            group.1.push(path);
        }
    }

    for (_stem, (entry_opt, mut volumes)) in part_rar_groups {
        if let Some(entry_path) = entry_opt {
            volumes.sort();
            discovered.push(DiscoveredArchive {
                kind: ArchiveKind::Rar,
                entry_path,
                volume_paths: volumes,
            });
        }
    }

    for (_stem, (entry_opt, mut volumes)) in legacy_rar_groups {
        if let Some(entry_path) = entry_opt {
            volumes.sort();
            discovered.push(DiscoveredArchive {
                kind: ArchiveKind::Rar,
                entry_path,
                volume_paths: volumes,
            });
        }
    }

    discovered.sort_by(|a, b| a.entry_path.cmp(&b.entry_path));
    Ok(discovered)
}

/// Recursively discover directories up to `max_depth` below `root_dir` (0 = `root_dir` only).
fn collect_dirs_up_to_depth(root_dir: &Path, max_depth: usize) -> TransferResult<Vec<PathBuf>> {
    let mut dirs = Vec::new();
    let mut stack = vec![(root_dir.to_path_buf(), 0usize)];

    while let Some((dir, depth)) = stack.pop() {
        dirs.push(dir.clone());
        if depth >= max_depth {
            continue;
        }
        let mut children: Vec<PathBuf> = Vec::new();
        for entry_res in fs::read_dir(&dir).map_err(|e| {
            TransferError::LocalIo(format!("failed to read directory {}: {e}", dir.display()))
        })? {
            let entry = entry_res.map_err(|e| {
                TransferError::LocalIo(format!("failed to read entry in {}: {e}", dir.display()))
            })?;
            let path = entry.path();
            let meta = match fs::symlink_metadata(&path) {
                Ok(m) => m,
                Err(_) => continue,
            };
            // Never follow symlinks during staging tree walk.
            if meta.is_dir() {
                children.push(path);
            }
        }
        children.sort();
        // Push in reverse so stack pops in deterministic sorted order.
        for child in children.into_iter().rev() {
            stack.push((child, depth + 1));
        }
    }

    Ok(dirs)
}

/// Staging-first recursive auto-extractor supporting `.zip` (pure Rust), `.rar`, and `.7z`
/// (subprocess `unrar` / `7zz` with strict `--` argument isolation and Zip-Slip checks).
#[derive(Debug, Clone)]
pub struct AutoExtractor {
    config: AutoExtractConfig,
}

impl AutoExtractor {
    pub fn new(config: AutoExtractConfig) -> Self {
        Self { config }
    }

    pub fn config(&self) -> &AutoExtractConfig {
        &self.config
    }

    /// Recursively discover and extract archives under `root_dir` up to `config.max_depth`.
    ///
    /// Each archive is extracted into its own parent directory. Both directory depth and
    /// nested-archive extraction passes are bounded by `config.max_depth`.
    pub async fn extract_staging_tree(&self, root_dir: &Path) -> TransferResult<ExtractReport> {
        if !root_dir.is_dir() {
            return Err(TransferError::LocalIo(format!(
                "extraction root is not a directory: {}",
                root_dir.display()
            )));
        }

        let mut report = ExtractReport::default();
        let mut processed_archives: HashSet<PathBuf> = HashSet::new();

        for pass in 0..=self.config.max_depth {
            let root = root_dir.to_path_buf();
            let max_depth = self.config.max_depth;
            let archives =
                tokio::task::spawn_blocking(move || -> TransferResult<Vec<DiscoveredArchive>> {
                    let dirs = collect_dirs_up_to_depth(&root, max_depth)?;
                    let mut found = Vec::new();
                    for dir in dirs {
                        found.extend(discover_archives_in_dir(&dir)?);
                    }
                    Ok(found)
                })
                .await
                .map_err(|e| {
                    TransferError::LocalIo(format!("archive discovery join error: {e}"))
                })??;

            let mut extracted_this_pass = 0usize;
            for archive in archives {
                if !processed_archives.insert(archive.entry_path.clone()) {
                    continue;
                }

                let target_dir = archive.entry_path.parent().ok_or_else(|| {
                    TransferError::LocalIo(format!(
                        "archive has no parent directory: {}",
                        archive.entry_path.display()
                    ))
                })?;

                debug!(
                    pass,
                    kind = ?archive.kind,
                    archive = %archive.entry_path.display(),
                    target = %target_dir.display(),
                    "extracting archive in staging"
                );

                let files_extracted = match archive.kind {
                    ArchiveKind::Zip => self.extract_zip(&archive.entry_path, target_dir).await?,
                    ArchiveKind::Rar => self.extract_rar(&archive, target_dir).await?,
                    ArchiveKind::SevenZip => self.extract_seven_zip(&archive, target_dir).await?,
                };

                report.archives_extracted += 1;
                report.files_extracted += files_extracted;
                extracted_this_pass += 1;

                if self.config.retention == ArchiveRetentionPolicy::DiscardArchives {
                    for vol in &archive.volume_paths {
                        tokio::fs::remove_file(vol).await.map_err(|e| {
                            TransferError::LocalIo(format!(
                                "failed to discard archive volume {}: {e}",
                                vol.display()
                            ))
                        })?;
                    }
                    report.archives_discarded += 1;
                }
            }

            if extracted_this_pass == 0 {
                break;
            }
        }

        info!(
            root = %root_dir.display(),
            archives_extracted = report.archives_extracted,
            files_extracted = report.files_extracted,
            archives_discarded = report.archives_discarded,
            "staging auto-extraction finished"
        );
        Ok(report)
    }

    async fn extract_zip(&self, archive_path: &Path, target_dir: &Path) -> TransferResult<usize> {
        let archive_path = archive_path.to_path_buf();
        let target_dir = target_dir.to_path_buf();
        let min_free_space = self.config.min_free_space_bytes;

        tokio::task::spawn_blocking(move || {
            extract_zip_sync(&archive_path, &target_dir, min_free_space)
        })
        .await
        .map_err(|e| TransferError::LocalIo(format!("zip extraction task join error: {e}")))?
    }

    async fn extract_rar(
        &self,
        archive: &DiscoveredArchive,
        target_dir: &Path,
    ) -> TransferResult<usize> {
        let bin = &self.config.unrar_bin;

        // 1. List archive members with strict `--` argument isolation and `-p-` (no interactive prompt).
        let list_out = Command::new(bin)
            .args(["lb", "-p-", "--"])
            .arg(&archive.entry_path)
            .output()
            .await
            .map_err(|e| {
                TransferError::LocalIo(format!(
                    "failed to invoke {} for listing {}: {e}",
                    bin.display(),
                    archive.entry_path.display()
                ))
            })?;

        if !list_out.status.success() {
            let stderr = String::from_utf8_lossy(&list_out.stderr);
            return Err(TransferError::LocalIo(format!(
                "{} list failed for {} (exit {:?}): {}",
                bin.display(),
                archive.entry_path.display(),
                list_out.status.code(),
                stderr.trim()
            )));
        }

        // 2. Validate every listed member for Zip-Slip before extracting a single byte.
        let stdout = String::from_utf8_lossy(&list_out.stdout);
        let mut member_count = 0usize;
        for line in stdout.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            validate_archive_member_path(trimmed)?;
            member_count += 1;
        }

        // 3. Pre-flight disk-space check using total volume size as lower bound.
        let estimated_size = total_volume_bytes(&archive.volume_paths)?;
        ensure_free_space(target_dir, estimated_size, self.config.min_free_space_bytes)?;

        // 4. Extract with strict `--` argument isolation inside `target_dir`.
        let extract_out = Command::new(bin)
            .args(["x", "-o+", "-p-", "-y", "--"])
            .arg(&archive.entry_path)
            .current_dir(target_dir)
            .output()
            .await
            .map_err(|e| {
                TransferError::LocalIo(format!(
                    "failed to invoke {} for extracting {}: {e}",
                    bin.display(),
                    archive.entry_path.display()
                ))
            })?;

        if !extract_out.status.success() {
            let stderr = String::from_utf8_lossy(&extract_out.stderr);
            return Err(TransferError::LocalIo(format!(
                "{} extract failed for {} (exit {:?}): {}",
                bin.display(),
                archive.entry_path.display(),
                extract_out.status.code(),
                stderr.trim()
            )));
        }

        Ok(member_count)
    }

    async fn extract_seven_zip(
        &self,
        archive: &DiscoveredArchive,
        target_dir: &Path,
    ) -> TransferResult<usize> {
        let bin = &self.config.seven_zip_bin;

        // 1. List archive members in technical key-value format (`-slt`) with `--` isolation.
        let list_out = Command::new(bin)
            .args(["l", "-slt", "-p", "--"])
            .arg(&archive.entry_path)
            .output()
            .await
            .map_err(|e| {
                TransferError::LocalIo(format!(
                    "failed to invoke {} for listing {}: {e}",
                    bin.display(),
                    archive.entry_path.display()
                ))
            })?;

        if !list_out.status.success() {
            let stderr = String::from_utf8_lossy(&list_out.stderr);
            return Err(TransferError::LocalIo(format!(
                "{} list failed for {} (exit {:?}): {}",
                bin.display(),
                archive.entry_path.display(),
                list_out.status.code(),
                stderr.trim()
            )));
        }

        // 2. Parse members & uncompressed sizes and validate every path for Zip-Slip.
        let stdout = String::from_utf8_lossy(&list_out.stdout);
        let (file_count, total_uncompressed) = parse_and_validate_7z_listing(&stdout)?;

        // 3. Pre-flight disk-space check.
        ensure_free_space(
            target_dir,
            total_uncompressed,
            self.config.min_free_space_bytes,
        )?;

        // 4. Extract with strict `--` argument isolation inside `target_dir`.
        let extract_out = Command::new(bin)
            .args(["x", "-y", "-p", "--"])
            .arg(&archive.entry_path)
            .current_dir(target_dir)
            .output()
            .await
            .map_err(|e| {
                TransferError::LocalIo(format!(
                    "failed to invoke {} for extracting {}: {e}",
                    bin.display(),
                    archive.entry_path.display()
                ))
            })?;

        if !extract_out.status.success() {
            let stderr = String::from_utf8_lossy(&extract_out.stderr);
            return Err(TransferError::LocalIo(format!(
                "{} extract failed for {} (exit {:?}): {}",
                bin.display(),
                archive.entry_path.display(),
                extract_out.status.code(),
                stderr.trim()
            )));
        }

        Ok(file_count)
    }
}

fn ensure_free_space(
    target_dir: &Path,
    required_bytes: u64,
    min_free_space_bytes: u64,
) -> TransferResult<()> {
    match check_free_space(target_dir, required_bytes, min_free_space_bytes)? {
        DiskSpaceCheck::Sufficient { .. } => Ok(()),
        DiskSpaceCheck::Insufficient {
            required_bytes,
            available_bytes,
            buffer_bytes,
        } => Err(TransferError::LocalIo(format!(
            "insufficient disk space in {} for extraction: need {} bytes (+ {} buffer), only {} bytes available",
            target_dir.display(),
            required_bytes,
            buffer_bytes,
            available_bytes
        ))),
    }
}

fn total_volume_bytes(volume_paths: &[PathBuf]) -> TransferResult<u64> {
    let mut total = 0u64;
    for path in volume_paths {
        let meta = fs::metadata(path).map_err(|e| {
            TransferError::LocalIo(format!("failed to stat archive {}: {e}", path.display()))
        })?;
        total = total.saturating_add(meta.len());
    }
    Ok(total)
}

fn parse_and_validate_7z_listing(stdout: &str) -> TransferResult<(usize, u64)> {
    let mut in_entries = false;
    let mut file_count = 0usize;
    let mut total_size = 0u64;
    let mut current_is_dir = false;

    for line in stdout.lines() {
        let trimmed = line.trim();
        if !in_entries {
            if trimmed.starts_with("----------") {
                in_entries = true;
            }
            continue;
        }
        if trimmed.is_empty() {
            current_is_dir = false;
            continue;
        }
        if let Some(member) = trimmed.strip_prefix("Path = ") {
            validate_archive_member_path(member)?;
            file_count += 1;
        } else if let Some(folder) = trimmed.strip_prefix("Folder = ") {
            if folder == "+" {
                current_is_dir = true;
                file_count = file_count.saturating_sub(1);
            }
        } else if let Some(size_str) = trimmed.strip_prefix("Size = ")
            && !current_is_dir
            && let Ok(sz) = size_str.parse::<u64>()
        {
            total_size = total_size.saturating_add(sz);
        }
    }

    Ok((file_count, total_size))
}

fn extract_zip_sync(
    archive_path: &Path,
    target_dir: &Path,
    min_free_space_bytes: u64,
) -> TransferResult<usize> {
    let file = File::open(archive_path).map_err(|e| {
        TransferError::LocalIo(format!(
            "failed to open zip archive {}: {e}",
            archive_path.display()
        ))
    })?;
    let mut archive = ZipArchive::new(file).map_err(|e| {
        TransferError::Protocol(format!(
            "invalid zip archive {}: {e}",
            archive_path.display()
        ))
    })?;

    // Pass 1: Validate every member for Zip-Slip & symlinks and sum uncompressed bytes.
    let mut sanitized_paths: Vec<(usize, PathBuf, bool)> = Vec::with_capacity(archive.len());
    let mut total_uncompressed: u64 = 0;

    for i in 0..archive.len() {
        let entry = archive.by_index(i).map_err(|e| {
            TransferError::Protocol(format!(
                "failed to read zip entry {i} in {}: {e}",
                archive_path.display()
            ))
        })?;

        let raw_name = entry.name();
        let is_symlink = entry.is_symlink()
            || entry
                .unix_mode()
                .is_some_and(|mode| (mode & 0o170_000) == 0o120_000);
        if is_symlink {
            return Err(TransferError::Protocol(format!(
                "refusing to extract symlink entry from zip archive (zip-slip protection): '{raw_name}'"
            )));
        }

        let rel_path = validate_archive_member_path(raw_name)?;
        let is_dir = entry.is_dir();
        if !is_dir {
            total_uncompressed = total_uncompressed.saturating_add(entry.size());
        }
        sanitized_paths.push((i, rel_path, is_dir));
    }

    // Pass 2: Pre-flight disk-space check before writing any extracted bytes.
    ensure_free_space(target_dir, total_uncompressed, min_free_space_bytes)?;

    // Pass 3: Extract entries into `target_dir`, ensuring no intermediate symlink escape.
    let mut files_extracted = 0usize;
    for (idx, rel_path, is_dir) in sanitized_paths {
        ensure_no_symlink_components(target_dir, &rel_path)?;
        let out_path = target_dir.join(&rel_path);

        if is_dir {
            fs::create_dir_all(&out_path).map_err(|e| {
                TransferError::LocalIo(format!(
                    "failed to create extracted dir {}: {e}",
                    out_path.display()
                ))
            })?;
            continue;
        }

        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                TransferError::LocalIo(format!(
                    "failed to create parent dir {}: {e}",
                    parent.display()
                ))
            })?;
        }

        let mut entry = archive.by_index(idx).map_err(|e| {
            TransferError::Protocol(format!(
                "failed to open zip entry {idx} in {}: {e}",
                archive_path.display()
            ))
        })?;
        let mut out_file = File::create(&out_path).map_err(|e| {
            TransferError::LocalIo(format!(
                "failed to create extracted file {}: {e}",
                out_path.display()
            ))
        })?;
        io::copy(&mut entry, &mut out_file).map_err(|e| {
            TransferError::LocalIo(format!(
                "failed to extract zip entry to {}: {e}",
                out_path.display()
            ))
        })?;
        files_extracted += 1;
    }

    Ok(files_extracted)
}

fn ensure_no_symlink_components(base_dir: &Path, rel_path: &Path) -> TransferResult<()> {
    let mut current = base_dir.to_path_buf();
    for component in rel_path.components() {
        current.push(component);
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(TransferError::Protocol(format!(
                    "refusing to extract through symlink component: {}",
                    current.display()
                )));
            }
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => break,
            Err(err) => {
                return Err(TransferError::LocalIo(format!(
                    "failed to inspect extraction target {}: {err}",
                    current.display()
                )));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::tempdir;
    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    fn create_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let file = File::create(path).unwrap();
        let mut writer = ZipWriter::new(file);
        let opts = SimpleFileOptions::default();
        for (name, data) in entries {
            writer.start_file(*name, opts).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap();
    }

    fn zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut cursor = io::Cursor::new(Vec::new());
        {
            let mut writer = ZipWriter::new(&mut cursor);
            let opts = SimpleFileOptions::default();
            for (name, data) in entries {
                writer.start_file(*name, opts).unwrap();
                writer.write_all(data).unwrap();
            }
            writer.finish().unwrap();
        }
        cursor.into_inner()
    }

    #[tokio::test]
    async fn rejects_zip_slip_traversal() {
        let dir = tempdir().unwrap();
        let zip_path = dir.path().join("evil.zip");
        create_zip(&zip_path, &[("../evil.txt", b"pwned")]);

        let extractor = AutoExtractor::new(AutoExtractConfig {
            min_free_space_bytes: 0,
            ..AutoExtractConfig::default()
        });

        let err = extractor
            .extract_staging_tree(dir.path())
            .await
            .unwrap_err();
        assert!(matches!(err, TransferError::Protocol(_)));
        assert!(!dir.path().join("../evil.txt").exists());
    }

    #[test]
    fn validate_member_path_rejects_absolute_parent_and_backslash_traversal() {
        assert!(validate_archive_member_path("../evil.txt").is_err());
        assert!(validate_archive_member_path("sub/../../evil.txt").is_err());
        assert!(validate_archive_member_path("..\\evil.txt").is_err());
        assert!(validate_archive_member_path("/etc/passwd").is_err());
        assert!(validate_archive_member_path("C:\\Windows\\system32").is_err());
        assert_eq!(
            validate_archive_member_path("Subs/en.srt").unwrap(),
            PathBuf::from("Subs/en.srt")
        );
    }

    #[tokio::test]
    async fn zip_extraction_respects_keep_and_discard_retention_policies() {
        // KeepArchives (default)
        let dir_keep = tempdir().unwrap();
        let zip_keep = dir_keep.path().join("release.zip");
        create_zip(
            &zip_keep,
            &[("movie.mkv", b"mkv-bytes"), ("Subs/en.srt", b"srt-bytes")],
        );

        let keep_extractor = AutoExtractor::new(AutoExtractConfig {
            retention: ArchiveRetentionPolicy::KeepArchives,
            min_free_space_bytes: 0,
            ..AutoExtractConfig::default()
        });
        let report_keep = keep_extractor
            .extract_staging_tree(dir_keep.path())
            .await
            .unwrap();
        assert_eq!(report_keep.archives_extracted, 1);
        assert_eq!(report_keep.files_extracted, 2);
        assert_eq!(report_keep.archives_discarded, 0);
        assert!(zip_keep.exists(), "KeepArchives must preserve archive file");
        assert_eq!(
            fs::read(dir_keep.path().join("movie.mkv")).unwrap(),
            b"mkv-bytes"
        );
        assert_eq!(
            fs::read(dir_keep.path().join("Subs/en.srt")).unwrap(),
            b"srt-bytes"
        );

        // DiscardArchives
        let dir_discard = tempdir().unwrap();
        let zip_discard = dir_discard.path().join("release.zip");
        create_zip(&zip_discard, &[("movie.mkv", b"mkv-bytes")]);

        let discard_extractor = AutoExtractor::new(AutoExtractConfig {
            retention: ArchiveRetentionPolicy::DiscardArchives,
            min_free_space_bytes: 0,
            ..AutoExtractConfig::default()
        });
        let report_discard = discard_extractor
            .extract_staging_tree(dir_discard.path())
            .await
            .unwrap();
        assert_eq!(report_discard.archives_extracted, 1);
        assert_eq!(report_discard.files_extracted, 1);
        assert_eq!(report_discard.archives_discarded, 1);
        assert!(
            !zip_discard.exists(),
            "DiscardArchives must delete archive after extraction"
        );
        assert_eq!(
            fs::read(dir_discard.path().join("movie.mkv")).unwrap(),
            b"mkv-bytes"
        );
    }

    #[tokio::test]
    async fn recursive_extraction_extracts_up_to_depth_2_and_stops() {
        let dir = tempdir().unwrap();

        // Test 1: Nested archives (outer -> level1 -> level2 -> level3_too_deep)
        let level3 = zip_bytes(&[("too_deep.txt", b"should-not-extract")]);
        let level2 = zip_bytes(&[("level3.zip", &level3), ("depth2.txt", b"ok-depth-2")]);
        let level1 = zip_bytes(&[("level2.zip", &level2), ("depth1.txt", b"ok-depth-1")]);
        create_zip(
            &dir.path().join("outer.zip"),
            &[("level1.zip", &level1), ("depth0.txt", b"ok-depth-0")],
        );

        // Test 2: Subdirectory depth walk (depth 2 extracted, depth 3 skipped)
        let d2 = dir.path().join("s1/s2");
        let d3 = d2.join("s3");
        fs::create_dir_all(&d3).unwrap();
        create_zip(&d2.join("sub_d2.zip"), &[("d2_file.txt", b"d2")]);
        create_zip(&d3.join("sub_d3.zip"), &[("d3_file.txt", b"d3")]);

        let extractor = AutoExtractor::new(AutoExtractConfig {
            max_depth: 2,
            retention: ArchiveRetentionPolicy::KeepArchives,
            min_free_space_bytes: 0,
            ..AutoExtractConfig::default()
        });

        let report = extractor.extract_staging_tree(dir.path()).await.unwrap();
        // Extracted: outer.zip (pass 0), sub_d2.zip (pass 0), level1.zip (pass 1), level2.zip (pass 2)
        assert_eq!(report.archives_extracted, 4);
        assert_eq!(
            fs::read(dir.path().join("depth0.txt")).unwrap(),
            b"ok-depth-0"
        );
        assert_eq!(
            fs::read(dir.path().join("depth1.txt")).unwrap(),
            b"ok-depth-1"
        );
        assert_eq!(
            fs::read(dir.path().join("depth2.txt")).unwrap(),
            b"ok-depth-2"
        );
        // level3.zip was extracted by level2.zip, but pass 3 > max_depth(2), so too_deep.txt is NOT extracted.
        assert!(dir.path().join("level3.zip").exists());
        assert!(!dir.path().join("too_deep.txt").exists());

        // Subdirectory depth 2 extracted, depth 3 skipped.
        assert_eq!(fs::read(d2.join("d2_file.txt")).unwrap(), b"d2");
        assert!(!d3.join("d3_file.txt").exists());
    }

    #[test]
    fn multi_volume_rar_discovery_groups_volumes_and_skips_secondary_entries() {
        let dir = tempdir().unwrap();

        // Modern `.partNN.rar` set
        for name in ["Movie.part01.rar", "Movie.part02.rar", "Movie.part03.rar"] {
            fs::write(dir.path().join(name), b"rar").unwrap();
        }

        // Legacy `.rar` + `.r00`..`.r02` set
        for name in ["Show.rar", "Show.r00", "Show.r01", "Show.r02"] {
            fs::write(dir.path().join(name), b"rar").unwrap();
        }

        // Orphan secondary volume without entry volume should be ignored
        fs::write(dir.path().join("Orphan.part02.rar"), b"rar").unwrap();
        fs::write(dir.path().join("OrphanLegacy.r00"), b"rar").unwrap();

        // Standard .zip and .7z
        fs::write(dir.path().join("Subs.zip"), b"zip").unwrap();
        fs::write(dir.path().join("Extras.7z"), b"7z").unwrap();

        let archives = discover_archives_in_dir(dir.path()).unwrap();
        assert_eq!(archives.len(), 4);

        let movie = archives
            .iter()
            .find(|a| a.entry_path.ends_with("Movie.part01.rar"))
            .expect("Movie.part01.rar should be discovered");
        assert_eq!(movie.kind, ArchiveKind::Rar);
        assert_eq!(movie.volume_paths.len(), 3);

        let show = archives
            .iter()
            .find(|a| a.entry_path.ends_with("Show.rar"))
            .expect("Show.rar should be discovered");
        assert_eq!(show.kind, ArchiveKind::Rar);
        assert_eq!(show.volume_paths.len(), 4);

        assert!(
            !archives
                .iter()
                .any(|a| a.entry_path.ends_with("Movie.part02.rar")
                    || a.entry_path.ends_with("Show.r00"))
        );
    }

    #[test]
    fn detect_tools_runs_cleanly() {
        let _avail = detect_tools();
        let missing = detect_tools_with(
            Path::new("/nonexistent/unrar-bin"),
            Path::new("/nonexistent/7zz-bin"),
        );
        assert!(!missing.unrar);
        assert!(!missing.seven_zip);
    }
}
