use std::fmt;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use sha2::{Digest as Sha2Digest, Sha256};
use xxhash_rust::xxh64::Xxh64;

use crate::error::{TransferError, TransferResult};

/// Cryptographic or fast integrity hash algorithms supported by `interseed`
/// (ordered by preference per ADR-0005: `b3sum` -> `xxhsum` -> `sha256sum`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HashAlgorithm {
    Blake3,
    XxHash64,
    Sha256,
}

impl HashAlgorithm {
    /// Canonical algorithm name.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Blake3 => "blake3",
            Self::XxHash64 => "xxh64",
            Self::Sha256 => "sha256",
        }
    }

    /// Corresponding remote CLI binary name.
    pub fn remote_binary(&self) -> &'static str {
        match self {
            Self::Blake3 => "b3sum",
            Self::XxHash64 => "xxhsum",
            Self::Sha256 => "sha256sum",
        }
    }
}

impl fmt::Display for HashAlgorithm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for HashAlgorithm {
    type Err = TransferError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "blake3" | "b3" | "b3sum" => Ok(Self::Blake3),
            "xxh64" | "xxhash" | "xxhash64" | "xxhsum" => Ok(Self::XxHash64),
            "sha256" | "sha-256" | "sha256sum" => Ok(Self::Sha256),
            other => Err(TransferError::Protocol(format!(
                "unsupported hash algorithm: {other}"
            ))),
        }
    }
}

/// Compute a lowercase hex digest of an in-memory byte slice.
pub fn hash_bytes(data: &[u8], algorithm: HashAlgorithm) -> String {
    match algorithm {
        HashAlgorithm::Blake3 => blake3::hash(data).to_hex().to_string(),
        HashAlgorithm::XxHash64 => {
            let mut hasher = Xxh64::new(0);
            hasher.update(data);
            format!("{:016x}", hasher.digest())
        }
        HashAlgorithm::Sha256 => {
            let mut hasher = Sha256::new();
            hasher.update(data);
            hex::encode(hasher.finalize())
        }
    }
}

/// Sequentially read a file back from disk and compute its lowercase hex digest.
///
/// Per ADR-0005, reading back from disk after writing deliberately validates
/// both network transfer integrity and local storage persistence.
pub async fn hash_file_sequential(path: &Path, algorithm: HashAlgorithm) -> TransferResult<String> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || hash_file_sync(&path, algorithm))
        .await
        .map_err(|e| TransferError::LocalIo(format!("hash task join error: {e}")))?
}

fn hash_file_sync(path: &Path, algorithm: HashAlgorithm) -> TransferResult<String> {
    const READ_BUF_SIZE: usize = 1024 * 1024; // 1 MiB sequential read buffer

    let file = File::open(path).map_err(|e| {
        TransferError::LocalIo(format!(
            "failed to open {} for hashing: {e}",
            path.display()
        ))
    })?;
    let mut reader = BufReader::with_capacity(READ_BUF_SIZE, file);
    let mut buf = vec![0u8; READ_BUF_SIZE];

    match algorithm {
        HashAlgorithm::Blake3 => {
            let mut hasher = blake3::Hasher::new();
            loop {
                let n = reader.read(&mut buf).map_err(|e| {
                    TransferError::LocalIo(format!(
                        "read error while hashing {}: {e}",
                        path.display()
                    ))
                })?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
            }
            Ok(hasher.finalize().to_hex().to_string())
        }
        HashAlgorithm::XxHash64 => {
            let mut hasher = Xxh64::new(0);
            loop {
                let n = reader.read(&mut buf).map_err(|e| {
                    TransferError::LocalIo(format!(
                        "read error while hashing {}: {e}",
                        path.display()
                    ))
                })?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
            }
            Ok(format!("{:016x}", hasher.digest()))
        }
        HashAlgorithm::Sha256 => {
            let mut hasher = Sha256::new();
            loop {
                let n = reader.read(&mut buf).map_err(|e| {
                    TransferError::LocalIo(format!(
                        "read error while hashing {}: {e}",
                        path.display()
                    ))
                })?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
            }
            Ok(hex::encode(hasher.finalize()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::NamedTempFile;

    #[tokio::test]
    async fn sequential_file_hashing_matches_in_memory_digests() {
        let payload = b"interseed zero silent corruption test payload";
        let mut tmp = NamedTempFile::new().unwrap();
        tmp.write_all(payload).unwrap();
        tmp.flush().unwrap();

        for algo in [
            HashAlgorithm::Blake3,
            HashAlgorithm::XxHash64,
            HashAlgorithm::Sha256,
        ] {
            let expected = hash_bytes(payload, algo);
            let actual = hash_file_sequential(tmp.path(), algo).await.unwrap();
            assert_eq!(actual, expected, "mismatch for {algo}");
        }
    }
}
