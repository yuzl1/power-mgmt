use std::fs;
use std::io::Write;
use std::path::Path;

use aes_gcm::aead::{Aead, KeyInit, OsRng};
use aes_gcm::{AeadCore, Aes256Gcm, Nonce};
use rand::RngCore;

use crate::error::StoreError;

const KEY_LEN: usize = 32;
const NONCE_LEN: usize = 12;

pub struct SecretCipher {
    key: [u8; KEY_LEN],
}

impl SecretCipher {
    pub fn generate() -> Self {
        let mut key = [0u8; KEY_LEN];
        OsRng.fill_bytes(&mut key);
        Self { key }
    }

    pub fn from_key_bytes(bytes: &[u8]) -> Result<Self, StoreError> {
        if bytes.len() == KEY_LEN {
            let mut key = [0u8; KEY_LEN];
            key.copy_from_slice(bytes);
            return Ok(Self { key });
        }
        if bytes.len() == KEY_LEN * 2 {
            if let Ok(decoded) = hex::decode(bytes) {
                if decoded.len() == KEY_LEN {
                    let mut key = [0u8; KEY_LEN];
                    key.copy_from_slice(&decoded);
                    return Ok(Self { key });
                }
            }
        }
        Err(StoreError::Crypto(format!(
            "master key must be {KEY_LEN} raw bytes or {} hex characters",
            KEY_LEN * 2
        )))
    }

    pub fn load_or_create(path: &Path) -> Result<Self, StoreError> {
        if path.exists() {
            let content = fs::read_to_string(path)?;
            return Self::from_key_bytes(content.trim().as_bytes());
        }
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let cipher = Self::generate();
        let hex_key = hex::encode(cipher.key);
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(path)?;
        file.write_all(hex_key.as_bytes())?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        Ok(cipher)
    }

    fn aad(secret_id: &str, kind: &str) -> String {
        format!("{secret_id}|{kind}")
    }

    pub fn encrypt(
        &self,
        secret_id: &str,
        kind: &str,
        plaintext: &str,
    ) -> Result<(Vec<u8>, Vec<u8>), StoreError> {
        let cipher = Aes256Gcm::new_from_slice(&self.key)
            .map_err(|_| StoreError::Crypto("invalid key length".into()))?;
        let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
        let aad = Self::aad(secret_id, kind);
        let ciphertext = cipher
            .encrypt(
                &nonce,
                aes_gcm::aead::Payload {
                    msg: plaintext.as_bytes(),
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| StoreError::Crypto("encryption failed".into()))?;
        Ok((ciphertext, nonce.to_vec()))
    }

    pub fn decrypt(
        &self,
        secret_id: &str,
        kind: &str,
        ciphertext: &[u8],
        nonce: &[u8],
    ) -> Result<String, StoreError> {
        if nonce.len() != NONCE_LEN {
            return Err(StoreError::Crypto("invalid nonce length".into()));
        }
        let cipher = Aes256Gcm::new_from_slice(&self.key)
            .map_err(|_| StoreError::Crypto("invalid key length".into()))?;
        let aad = Self::aad(secret_id, kind);
        let plaintext = cipher
            .decrypt(
                Nonce::from_slice(nonce),
                aes_gcm::aead::Payload {
                    msg: ciphertext,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| {
                StoreError::Crypto("decryption failed (wrong key, AAD, or tampered data)".into())
            })?;
        String::from_utf8(plaintext)
            .map_err(|_| StoreError::Crypto("decrypted secret is not valid UTF-8".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_tamper_detection() {
        let cipher = SecretCipher::generate();
        let (ct, nonce) = cipher
            .encrypt("id-1", "token", "super-secret-token")
            .unwrap();
        assert_ne!(ct, b"super-secret-token");
        assert_eq!(
            cipher.decrypt("id-1", "token", &ct, &nonce).unwrap(),
            "super-secret-token"
        );
        assert!(cipher.decrypt("id-2", "token", &ct, &nonce).is_err());
        assert!(cipher.decrypt("id-1", "password", &ct, &nonce).is_err());
        let mut tampered = ct.clone();
        tampered[0] ^= 0x01;
        assert!(cipher.decrypt("id-1", "token", &tampered, &nonce).is_err());
        let mut bad_nonce = nonce.clone();
        bad_nonce[0] ^= 0x01;
        assert!(cipher.decrypt("id-1", "token", &ct, &bad_nonce).is_err());
    }

    #[test]
    fn load_or_create_is_stable_and_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("master.key");
        let first = SecretCipher::load_or_create(&path).unwrap();
        let second = SecretCipher::load_or_create(&path).unwrap();
        let (ct, nonce) = first.encrypt("a", "token", "hello").unwrap();
        assert_eq!(second.decrypt("a", "token", &ct, &nonce).unwrap(), "hello");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }
}
