use std::time::Duration;

use thiserror::Error;

/// Classification of a [`TransferError`] per ADR-0002.
///
/// Transient errors enter capped exponential backoff and resume from the chunk
/// ledger without failing items permanently; permanent errors transition an
/// item directly to `Failed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorClass {
    Transient,
    Permanent,
}

/// Errors produced by transports, the chunk runner, and integrity verification.
#[derive(Debug, Error)]
pub enum TransferError {
    // --- Transient errors (retryable with backoff) ---
    #[error("transport operation timed out: {0}")]
    Timeout(String),

    #[error("connection reset or dropped: {0}")]
    ConnectionReset(String),

    #[error("remote server rate-limited request (HTTP 429)")]
    RateLimited { retry_after: Option<Duration> },

    #[error("remote server temporarily unavailable (status {status}): {message}")]
    ServerUnavailable { status: u16, message: String },

    #[error("truncated byte stream: expected {expected} bytes, received {actual} bytes")]
    TruncatedStream { expected: u64, actual: u64 },

    #[error("transient I/O or network error: {0}")]
    IoTransient(String),

    // --- Permanent errors (fail cleanly, do not retry blindly) ---
    #[error("authentication or authorization failed: {0}")]
    AuthFailed(String),

    #[error("remote path not found: {0}")]
    NotFound(String),

    #[error("remote server does not support HTTP Range / 206 Partial Content: {0}")]
    RangeNotSupported(String),

    #[error("protocol or configuration error: {0}")]
    Protocol(String),

    #[error("checksum mismatch ({algorithm}): expected {expected}, got {actual}")]
    ChecksumMismatch {
        algorithm: String,
        expected: String,
        actual: String,
    },

    #[error("local filesystem error: {0}")]
    LocalIo(String),
}

impl TransferError {
    /// Returns whether this error is [`ErrorClass::Transient`] or [`ErrorClass::Permanent`].
    pub fn class(&self) -> ErrorClass {
        match self {
            Self::Timeout(_)
            | Self::ConnectionReset(_)
            | Self::RateLimited { .. }
            | Self::ServerUnavailable { .. }
            | Self::TruncatedStream { .. }
            | Self::IoTransient(_) => ErrorClass::Transient,

            Self::AuthFailed(_)
            | Self::NotFound(_)
            | Self::RangeNotSupported(_)
            | Self::Protocol(_)
            | Self::ChecksumMismatch { .. }
            | Self::LocalIo(_) => ErrorClass::Permanent,
        }
    }

    /// Convenience check for transient errors.
    pub fn is_transient(&self) -> bool {
        self.class() == ErrorClass::Transient
    }

    /// Convenience check for permanent errors.
    pub fn is_permanent(&self) -> bool {
        self.class() == ErrorClass::Permanent
    }

    /// Optional server-provided retry hint (e.g. from HTTP `Retry-After`).
    pub fn retry_after(&self) -> Option<Duration> {
        match self {
            Self::RateLimited { retry_after } => *retry_after,
            _ => None,
        }
    }

    /// Classify an HTTP status code into the appropriate [`TransferError`].
    pub fn from_http_status(
        status: u16,
        context: impl Into<String>,
        retry_after: Option<Duration>,
    ) -> Self {
        let context = context.into();
        match status {
            401 | 403 => Self::AuthFailed(format!("HTTP {status}: {context}")),
            404 => Self::NotFound(context),
            408 => Self::Timeout(format!("HTTP 408: {context}")),
            429 => Self::RateLimited { retry_after },
            500 | 502 | 503 | 504 => Self::ServerUnavailable {
                status,
                message: context,
            },
            _ => Self::Protocol(format!("unexpected HTTP {status}: {context}")),
        }
    }
}

pub type TransferResult<T> = Result<T, TransferError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_transient_and_permanent_errors() {
        assert!(TransferError::Timeout("x".into()).is_transient());
        assert!(TransferError::ConnectionReset("x".into()).is_transient());
        assert!(TransferError::RateLimited { retry_after: None }.is_transient());
        assert!(
            TransferError::ServerUnavailable {
                status: 503,
                message: "busy".into()
            }
            .is_transient()
        );
        assert!(
            TransferError::TruncatedStream {
                expected: 100,
                actual: 50
            }
            .is_transient()
        );

        assert!(TransferError::AuthFailed("bad creds".into()).is_permanent());
        assert!(TransferError::NotFound("/missing".into()).is_permanent());
        assert!(TransferError::RangeNotSupported("200 OK".into()).is_permanent());
        assert!(TransferError::Protocol("bad xml".into()).is_permanent());
        assert!(TransferError::LocalIo("disk full".into()).is_permanent());
    }

    #[test]
    fn maps_http_statuses_per_adr_0002() {
        assert!(TransferError::from_http_status(401, "auth", None).is_permanent());
        assert!(TransferError::from_http_status(403, "forbidden", None).is_permanent());
        assert!(TransferError::from_http_status(404, "/file", None).is_permanent());
        assert!(
            TransferError::from_http_status(429, "slow down", Some(Duration::from_secs(5)))
                .is_transient()
        );
        assert!(TransferError::from_http_status(502, "bad gateway", None).is_transient());
        assert!(TransferError::from_http_status(503, "unavailable", None).is_transient());
        assert!(TransferError::from_http_status(504, "gateway timeout", None).is_transient());
    }
}
