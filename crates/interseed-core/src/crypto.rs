use std::fmt;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use chacha20poly1305::aead::{Aead, AeadCore, KeyInit, OsRng};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};

use crate::error::{TransferError, TransferResult};

const ENVELOPE_PREFIX: &str = "enc:v1:";
const NONCE_LEN: usize = 12;
const KEY_LEN: usize = 32;

/// Authenticated symmetric encryption box for credentials stored at rest in SQLite.
///
/// Uses ChaCha20-Poly1305 with a 32-byte secret key loaded from `INTERSEED_SECRET_KEY`
/// (base64-encoded) or a local `0600` keyfile.
#[derive(Clone)]
pub struct SecretBox {
    key: [u8; KEY_LEN],
}

impl fmt::Debug for SecretBox {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretBox([REDACTED])")
    }
}

impl SecretBox {
    /// Create a [`SecretBox`] directly from a 32-byte key.
    pub fn from_key(key: [u8; KEY_LEN]) -> Self {
        Self { key }
    }

    /// Generate a fresh cryptographically random key.
    pub fn generate() -> Self {
        let key = ChaCha20Poly1305::generate_key(&mut OsRng);
        let mut raw = [0u8; KEY_LEN];
        raw.copy_from_slice(&key);
        Self { key: raw }
    }

    /// Decode a base64-encoded 32-byte key.
    pub fn from_base64(encoded: &str) -> TransferResult<Self> {
        let bytes = BASE64
            .decode(encoded.trim())
            .map_err(|e| TransferError::Protocol(format!("invalid base64 secret key: {e}")))?;
        if bytes.len() != KEY_LEN {
            return Err(TransferError::Protocol(format!(
                "secret key must be {KEY_LEN} bytes, got {}",
                bytes.len()
            )));
        }
        let mut key = [0u8; KEY_LEN];
        key.copy_from_slice(&bytes);
        Ok(Self { key })
    }

    /// Encode this key as base64 (useful for persisting to a keyfile or env var).
    pub fn to_base64(&self) -> String {
        BASE64.encode(self.key)
    }

    /// Load a key from `env_var` if set and non-empty, otherwise load or create `keyfile_path`.
    pub fn from_env_or_keyfile(env_var: &str, keyfile_path: &Path) -> TransferResult<Self> {
        if let Ok(val) = std::env::var(env_var)
            && !val.trim().is_empty()
        {
            return Self::from_base64(&val);
        }
        Self::load_or_create_keyfile(keyfile_path)
    }

    /// Load a base64 key from `path`, or generate and save a new `0600` keyfile if missing.
    pub fn load_or_create_keyfile(path: &Path) -> TransferResult<Self> {
        if path.exists() {
            let contents = fs::read_to_string(path).map_err(|e| {
                TransferError::LocalIo(format!("failed to read keyfile {}: {e}", path.display()))
            })?;
            return Self::from_base64(&contents);
        }

        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                TransferError::LocalIo(format!(
                    "failed to create keyfile directory {}: {e}",
                    parent.display()
                ))
            })?;
        }

        let secret = Self::generate();
        fs::write(path, format!("{}\n", secret.to_base64())).map_err(|e| {
            TransferError::LocalIo(format!("failed to write keyfile {}: {e}", path.display()))
        })?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(|e| {
            TransferError::LocalIo(format!(
                "failed to chmod 0600 keyfile {}: {e}",
                path.display()
            ))
        })?;
        Ok(secret)
    }

    /// Returns `true` if `value` carries the `enc:v1:` ciphertext envelope prefix.
    pub fn is_encrypted(value: &str) -> bool {
        value.starts_with(ENVELOPE_PREFIX)
    }

    /// Encrypt a UTF-8 string into an authenticated `enc:v1:<base64>` envelope.
    pub fn encrypt_str(&self, plaintext: &str) -> TransferResult<String> {
        let cipher = ChaCha20Poly1305::new(Key::from_slice(&self.key));
        let nonce = ChaCha20Poly1305::generate_nonce(&mut OsRng);
        let ciphertext = cipher
            .encrypt(&nonce, plaintext.as_bytes())
            .map_err(|e| TransferError::Protocol(format!("encryption failed: {e}")))?;

        let mut combined = Vec::with_capacity(NONCE_LEN + ciphertext.len());
        combined.extend_from_slice(&nonce);
        combined.extend_from_slice(&ciphertext);

        Ok(format!("{ENVELOPE_PREFIX}{}", BASE64.encode(combined)))
    }

    /// Decrypt an `enc:v1:<base64>` envelope back into UTF-8 plaintext.
    pub fn decrypt_str(&self, envelope: &str) -> TransferResult<String> {
        let encoded = envelope.strip_prefix(ENVELOPE_PREFIX).ok_or_else(|| {
            TransferError::Protocol("ciphertext missing expected enc:v1: prefix".into())
        })?;
        let combined = BASE64
            .decode(encoded)
            .map_err(|e| TransferError::Protocol(format!("invalid ciphertext base64: {e}")))?;
        if combined.len() <= NONCE_LEN {
            return Err(TransferError::Protocol(
                "ciphertext payload too short".into(),
            ));
        }

        let (nonce_bytes, ciphertext) = combined.split_at(NONCE_LEN);
        let cipher = ChaCha20Poly1305::new(Key::from_slice(&self.key));
        let plaintext = cipher
            .decrypt(Nonce::from_slice(nonce_bytes), ciphertext)
            .map_err(|_| {
                TransferError::AuthFailed(
                    "failed to decrypt credential (wrong key or tampered ciphertext)".into(),
                )
            })?;

        String::from_utf8(plaintext)
            .map_err(|e| TransferError::Protocol(format!("decrypted payload is not UTF-8: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_tamper_rejection() {
        let secret = SecretBox::generate();
        let plaintext = r#"{"password":"super-secret-value","token":"abc123"}"#;
        let enc1 = secret.encrypt_str(plaintext).unwrap();
        let enc2 = secret.encrypt_str(plaintext).unwrap();

        assert!(SecretBox::is_encrypted(&enc1));
        assert_ne!(
            enc1, enc2,
            "random nonces must produce distinct ciphertexts"
        );
        assert_eq!(secret.decrypt_str(&enc1).unwrap(), plaintext);
        assert_eq!(secret.decrypt_str(&enc2).unwrap(), plaintext);

        // Wrong key must fail authentication.
        let other = SecretBox::generate();
        assert!(other.decrypt_str(&enc1).is_err());

        // Tampered ciphertext must fail authentication.
        let mut tampered = enc1.clone();
        let last = tampered.pop().unwrap();
        tampered.push(if last == 'A' { 'B' } else { 'A' });
        assert!(secret.decrypt_str(&tampered).is_err());

        // Debug must redact key material.
        assert_eq!(format!("{secret:?}"), "SecretBox([REDACTED])");
    }

    #[test]
    fn keyfile_create_and_reload() {
        let dir = tempfile::tempdir().unwrap();
        let key_path = dir.path().join("keys/master.key");

        let created = SecretBox::load_or_create_keyfile(&key_path).unwrap();
        let mode = fs::metadata(&key_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        let reloaded = SecretBox::load_or_create_keyfile(&key_path).unwrap();
        let enc = created.encrypt_str("hello world").unwrap();
        assert_eq!(reloaded.decrypt_str(&enc).unwrap(), "hello world");
    }
}
