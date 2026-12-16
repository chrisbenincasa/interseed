use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tracing::{debug, warn};

use interseed_core::{
    FileTask, HashAlgorithm, TransferError, TransferResult, hash_file_sequential,
};
use interseed_transport::RemoteSshHasher;

/// Outcome of running a [`Verifier`] against a staged file (design.md Section 4.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum VerifyOutcome {
    /// Integrity check succeeded.
    Passed {
        algorithm: String,
        digest: Option<String>,
    },
    /// Integrity check failed (e.g. size or hash mismatch).
    Failed { reason: String, retryable: bool },
    /// Verifier intentionally skipped this file (e.g. below size threshold).
    Skipped { reason: String },
}

impl VerifyOutcome {
    pub fn is_passed(&self) -> bool {
        matches!(self, Self::Passed { .. })
    }

    pub fn is_failed(&self) -> bool {
        matches!(self, Self::Failed { .. })
    }

    pub fn is_skipped(&self) -> bool {
        matches!(self, Self::Skipped { .. })
    }
}

/// Pluggable post-transfer integrity verifier (ADR-0005, design.md Section 4.3).
#[async_trait]
pub trait Verifier: Send + Sync {
    /// Short identifier for this verifier implementation (e.g. `"size_only"`, `"ssh_hash"`).
    fn kind(&self) -> &'static str;

    /// Verify a staged local file against its expected [`FileTask`] metadata and/or remote source.
    async fn verify(&self, file: &FileTask, staged_path: &Path) -> TransferResult<VerifyOutcome>;
}

/// Tier 0 baseline verifier: confirms the staged file exists on disk and its exact
/// byte length matches `file.size`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SizeOnlyVerifier;

impl SizeOnlyVerifier {
    pub fn new() -> Self {
        Self
    }
}

async fn check_staged_file_size(
    file: &FileTask,
    staged_path: &Path,
) -> TransferResult<Result<u64, VerifyOutcome>> {
    match tokio::fs::metadata(staged_path).await {
        Ok(meta) => {
            if !meta.is_file() {
                return Ok(Err(VerifyOutcome::Failed {
                    reason: format!(
                        "staged path {} is not a regular file",
                        staged_path.display()
                    ),
                    retryable: true,
                }));
            }
            let actual = meta.len();
            if actual != file.size {
                return Ok(Err(VerifyOutcome::Failed {
                    reason: format!(
                        "size mismatch for {}: expected {} bytes, got {} bytes",
                        file.relative_path, file.size, actual
                    ),
                    retryable: true,
                }));
            }
            Ok(Ok(actual))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Err(VerifyOutcome::Failed {
            reason: format!("staged file not found: {}", staged_path.display()),
            retryable: true,
        })),
        Err(err) => Err(TransferError::LocalIo(format!(
            "failed to stat staged file {}: {err}",
            staged_path.display()
        ))),
    }
}

#[async_trait]
impl Verifier for SizeOnlyVerifier {
    fn kind(&self) -> &'static str {
        "size_only"
    }

    async fn verify(&self, file: &FileTask, staged_path: &Path) -> TransferResult<VerifyOutcome> {
        match check_staged_file_size(file, staged_path).await? {
            Ok(_) => Ok(VerifyOutcome::Passed {
                algorithm: "size".to_string(),
                digest: None,
            }),
            Err(failed) => Ok(failed),
        }
    }
}

/// Tier 1 remote SSH hash verifier (ADR-0005).
///
/// Auto-detects the fastest available remote hasher (`b3sum` -> `xxhsum` -> `sha256sum`)
/// via [`RemoteSshHasher`], computes a sequential disk readback hash of the staged local
/// file via [`hash_file_sequential`], and compares both digests.
pub struct SshHashVerifier {
    hasher: Arc<RemoteSshHasher>,
    min_file_size: Option<u64>,
    preferred_algorithm: Option<HashAlgorithm>,
}

impl SshHashVerifier {
    pub fn new(hasher: Arc<RemoteSshHasher>) -> Self {
        Self {
            hasher,
            min_file_size: None,
            preferred_algorithm: None,
        }
    }

    /// Skip remote SSH hashing for files strictly smaller than `min_bytes`.
    pub fn with_min_file_size(mut self, min_bytes: u64) -> Self {
        self.min_file_size = Some(min_bytes);
        self
    }

    /// Force a specific hash algorithm instead of auto-detecting on the remote host.
    pub fn with_preferred_algorithm(mut self, algorithm: HashAlgorithm) -> Self {
        self.preferred_algorithm = Some(algorithm);
        self
    }

    pub fn min_file_size(&self) -> Option<u64> {
        self.min_file_size
    }

    pub fn preferred_algorithm(&self) -> Option<HashAlgorithm> {
        self.preferred_algorithm
    }
}

#[async_trait]
impl Verifier for SshHashVerifier {
    fn kind(&self) -> &'static str {
        "ssh_hash"
    }

    async fn verify(&self, file: &FileTask, staged_path: &Path) -> TransferResult<VerifyOutcome> {
        // Always check local file existence and exact byte length first before spending SSH I/O.
        if let Err(failed) = check_staged_file_size(file, staged_path).await? {
            return Ok(failed);
        }

        if let Some(min_size) = self.min_file_size
            && file.size < min_size
        {
            debug!(
                file = %file.relative_path,
                size = file.size,
                min_file_size = min_size,
                "skipping SSH hash verification for file below min_file_size threshold"
            );
            return Ok(VerifyOutcome::Skipped {
                reason: format!(
                    "file size {} bytes is below min_file_size threshold ({} bytes)",
                    file.size, min_size
                ),
            });
        }

        let (algorithm, remote_digest) = self
            .hasher
            .hash_remote_file(&file.remote_path, self.preferred_algorithm)
            .await?;

        let local_digest = hash_file_sequential(staged_path, algorithm).await?;

        if local_digest.eq_ignore_ascii_case(&remote_digest) {
            debug!(
                file = %file.relative_path,
                algorithm = algorithm.as_str(),
                digest = %local_digest,
                "SSH hash verification passed"
            );
            Ok(VerifyOutcome::Passed {
                algorithm: algorithm.as_str().to_string(),
                digest: Some(local_digest),
            })
        } else {
            warn!(
                file = %file.relative_path,
                algorithm = algorithm.as_str(),
                remote_digest = %remote_digest,
                local_digest = %local_digest,
                "SSH hash verification failed: digest mismatch"
            );
            Ok(VerifyOutcome::Failed {
                reason: format!(
                    "{} digest mismatch for {}: remote {}, local {}",
                    algorithm.as_str(),
                    file.relative_path,
                    remote_digest,
                    local_digest
                ),
                retryable: true,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use interseed_core::FileTaskState;
    use std::io::Write;
    use tempfile::NamedTempFile;

    fn sample_file_task(size: u64) -> FileTask {
        FileTask {
            id: "ft-1".to_string(),
            item_id: "item-1".to_string(),
            relative_path: "Release/movie.mkv".to_string(),
            remote_path: "/downloads/Release/movie.mkv".to_string(),
            size,
            remote_mtime: None,
            remote_etag: None,
            chunk_size: 8 * 1024 * 1024,
            state: FileTaskState::Downloaded,
            local_hash: None,
            remote_hash: None,
            hash_algorithm: None,
            verify_attempts: 0,
            error_message: None,
            verified_at: None,
        }
    }

    #[tokio::test]
    async fn size_only_verifier_passes_when_length_matches() {
        let mut tmp = NamedTempFile::new().unwrap();
        let payload = b"verified-media-bytes";
        tmp.write_all(payload).unwrap();
        tmp.flush().unwrap();

        let task = sample_file_task(payload.len() as u64);
        let verifier = SizeOnlyVerifier::new();
        assert_eq!(verifier.kind(), "size_only");

        let outcome = verifier.verify(&task, tmp.path()).await.unwrap();
        assert_eq!(
            outcome,
            VerifyOutcome::Passed {
                algorithm: "size".to_string(),
                digest: None,
            }
        );
    }

    #[tokio::test]
    async fn size_only_verifier_fails_on_size_mismatch_and_missing_file() {
        let mut tmp = NamedTempFile::new().unwrap();
        tmp.write_all(b"short").unwrap();
        tmp.flush().unwrap();

        let verifier = SizeOnlyVerifier::new();
        let task = sample_file_task(1024);

        let mismatch = verifier.verify(&task, tmp.path()).await.unwrap();
        match mismatch {
            VerifyOutcome::Failed { reason, retryable } => {
                assert!(retryable);
                assert!(reason.contains("size mismatch"));
                assert!(reason.contains("1024"));
                assert!(reason.contains('5'));
            }
            other => panic!("expected Failed on size mismatch, got {other:?}"),
        }

        let missing_path = tmp.path().with_extension("does-not-exist");
        let missing = verifier.verify(&task, &missing_path).await.unwrap();
        match missing {
            VerifyOutcome::Failed { reason, retryable } => {
                assert!(retryable);
                assert!(reason.contains("not found"));
            }
            other => panic!("expected Failed on missing file, got {other:?}"),
        }
    }
}
