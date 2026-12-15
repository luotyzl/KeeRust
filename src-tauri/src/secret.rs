//! Encryption for secrets saved in the app's config files (the WebDAV password).
//!
//! The key is derived from the app name, so this keeps the password from being
//! stored as readable plain text; it does not protect against someone who has
//! this program and the config file.

use base64::prelude::*;
use chacha20poly1305::aead::Aead;
use chacha20poly1305::{ChaCha20Poly1305, KeyInit, Nonce};
use sha2::{Digest, Sha256};

/// Marks a value written by `encrypt`, so older plain-text configs still load.
const PREFIX: &str = "enc:v1:";
const NONCE_LEN: usize = 12;

fn cipher() -> ChaCha20Poly1305 {
    let key = Sha256::digest(b"KeeRust");
    ChaCha20Poly1305::new_from_slice(&key).expect("SHA-256 output is a valid 32-byte key")
}

/// True if `value` is in the encrypted format.
pub fn is_encrypted(value: &str) -> bool {
    value.starts_with(PREFIX)
}

/// Encrypt `plain` as `enc:v1:<base64(nonce || ciphertext)>`.
pub fn encrypt(plain: &str) -> Result<String, String> {
    let mut nonce = [0u8; NONCE_LEN];
    getrandom::fill(&mut nonce).map_err(|e| format!("Random generator failed: {e}"))?;
    let ct = cipher()
        .encrypt(&Nonce::from(nonce), plain.as_bytes())
        .map_err(|_| "Failed to encrypt secret".to_string())?;
    let mut out = nonce.to_vec();
    out.extend_from_slice(&ct);
    Ok(format!("{PREFIX}{}", BASE64_STANDARD.encode(out)))
}

/// Decrypt a value from `encrypt`. A value without the prefix is returned
/// unchanged (plain text saved by an older version).
pub fn decrypt(value: &str) -> Result<String, String> {
    let Some(b64) = value.strip_prefix(PREFIX) else {
        return Ok(value.to_string());
    };
    let raw = BASE64_STANDARD
        .decode(b64)
        .map_err(|_| "Saved password is corrupted".to_string())?;
    if raw.len() < NONCE_LEN {
        return Err("Saved password is corrupted".to_string());
    }
    let (nonce, ct) = raw.split_at(NONCE_LEN);
    let nonce: [u8; NONCE_LEN] = nonce.try_into().expect("split at NONCE_LEN");
    let plain = cipher()
        .decrypt(&Nonce::from(nonce), ct)
        .map_err(|_| "Saved password could not be decrypted".to_string())?;
    String::from_utf8(plain).map_err(|_| "Saved password is corrupted".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let enc = encrypt("hunter2 ✓").unwrap();
        assert!(is_encrypted(&enc));
        assert!(!enc.contains("hunter2"));
        assert_eq!(decrypt(&enc).unwrap(), "hunter2 ✓");
    }

    #[test]
    fn plain_text_passes_through() {
        assert_eq!(decrypt("old-plain").unwrap(), "old-plain");
    }

    #[test]
    fn tampered_value_fails() {
        let mut enc = encrypt("secret").unwrap();
        enc.pop();
        enc.push(if enc.ends_with('A') { 'B' } else { 'A' });
        assert!(decrypt(&enc).is_err());
    }
}
