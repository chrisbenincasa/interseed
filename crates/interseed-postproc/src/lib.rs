//! Post-transfer verification (SSH hash, size-only), staging-first auto-extraction,
//! and atomic commit for `interseed`.

pub mod commit;
pub mod extractor;
pub mod verifier;

pub use commit::{
    CommitMode, CommitOutcome, Committer, DiskSpaceCheck, FUSE_SUPER_MAGIC, available_bytes,
    check_free_space, is_fuse_fs, validate_relative_target,
};
pub use extractor::{
    ArchiveKind, AutoExtractConfig, AutoExtractor, DEFAULT_MIN_FREE_SPACE_BYTES, DiscoveredArchive,
    ExtractReport, ToolAvailability, detect_tools, detect_tools_with, discover_archives_in_dir,
    validate_archive_member_path,
};
pub use verifier::{SizeOnlyVerifier, SshHashVerifier, Verifier, VerifyOutcome};
