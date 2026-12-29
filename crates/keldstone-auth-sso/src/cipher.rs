//! AES-256-GCM encryption for stored client secrets and pending-login data.

use std::fmt;

use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};

use crate::error::{SsoError, SsoResult};
use crate::model::EncryptedSsoSecret;
use crate::random::random_array;

const NONCE_LEN: usize = 12;
const SECRET_AAD_DOMAIN: &[u8] = b"keldstone-auth-sso:connection-secret:v1:";
const PENDING_AAD_DOMAIN: &[u8] = b"keldstone-auth-sso:pending-login:v1:";

/// AES-256-GCM cipher for OIDC client secrets and pending-login values.
///
/// The caller provides a stable 32-byte key, normally loaded from a secret
/// manager. Every encryption operation uses a fresh random 96-bit nonce.
/// Associated data binds a client secret to its organization and connection,
/// and binds pending state to its connection and state hash, so ciphertext
/// cannot be moved between records.
///
/// The key is redacted from `Debug` output and is never logged by this crate.
/// Losing the key makes stored client secrets unreadable; multi-instance
/// deployments must share the same key.
#[derive(Clone)]
pub struct ClientSecretCipher {
    key: [u8; 32],
}

impl ClientSecretCipher {
    /// Create a cipher from a caller-provided 32-byte key.
    pub fn new(key: [u8; 32]) -> Self {
        Self { key }
    }

    /// Generate a fresh 32-byte key suitable for [`ClientSecretCipher::new`].
    ///
    /// Persist the result in the application's secret store rather than in the
    /// SSO database or source code.
    pub fn generate_key() -> [u8; 32] {
        random_array()
    }

    /// Encrypt a client secret for one connection.
    ///
    /// `organization_id` and `connection_id` are authenticated as associated
    /// data. The plaintext is not retained by the cipher, but callers should
    /// still avoid logging it.
    pub fn encrypt_client_secret(
        &self,
        organization_id: &str,
        connection_id: &str,
        secret: &str,
    ) -> SsoResult<EncryptedSsoSecret> {
        let mut aad = Vec::with_capacity(
            SECRET_AAD_DOMAIN.len() + organization_id.len() + connection_id.len() + 2,
        );
        aad.extend_from_slice(SECRET_AAD_DOMAIN);
        aad.extend_from_slice(organization_id.as_bytes());
        aad.push(0);
        aad.extend_from_slice(connection_id.as_bytes());
        self.seal(&aad, secret.as_bytes())
    }

    /// Decrypt a stored client secret for one connection.
    pub fn decrypt_client_secret(
        &self,
        organization_id: &str,
        connection_id: &str,
        encrypted: &EncryptedSsoSecret,
    ) -> SsoResult<String> {
        let mut aad = Vec::with_capacity(
            SECRET_AAD_DOMAIN.len() + organization_id.len() + connection_id.len() + 2,
        );
        aad.extend_from_slice(SECRET_AAD_DOMAIN);
        aad.extend_from_slice(organization_id.as_bytes());
        aad.push(0);
        aad.extend_from_slice(connection_id.as_bytes());
        let plaintext = self.open(&aad, encrypted)?;
        String::from_utf8(plaintext)
            .map_err(|_| SsoError::internal("SSO client secret is not valid UTF-8"))
    }

    pub(crate) fn seal_pending(
        &self,
        connection_id: &str,
        state_hash: &str,
        nonce: &str,
        pkce_verifier: &str,
    ) -> SsoResult<EncryptedSsoSecret> {
        let aad = pending_aad(connection_id, state_hash);
        let mut plaintext = Vec::with_capacity(nonce.len() + 1 + pkce_verifier.len());
        plaintext.extend_from_slice(nonce.as_bytes());
        plaintext.push(b'\n');
        plaintext.extend_from_slice(pkce_verifier.as_bytes());
        self.seal(&aad, &plaintext)
    }

    pub(crate) fn open_pending(
        &self,
        connection_id: &str,
        state_hash: &str,
        sealed: &EncryptedSsoSecret,
    ) -> SsoResult<(String, String)> {
        let aad = pending_aad(connection_id, state_hash);
        let plaintext = self.open(&aad, sealed)?;
        let plaintext = String::from_utf8(plaintext)
            .map_err(|_| SsoError::internal("SSO pending state is not valid UTF-8"))?;
        let (nonce, verifier) = plaintext
            .split_once('\n')
            .ok_or_else(|| SsoError::internal("SSO pending state is invalid"))?;
        if nonce.is_empty() || verifier.is_empty() {
            return Err(SsoError::internal("SSO pending state is invalid"));
        }
        Ok((nonce.to_owned(), verifier.to_owned()))
    }

    fn seal(&self, aad: &[u8], plaintext: &[u8]) -> SsoResult<EncryptedSsoSecret> {
        let nonce = random_array::<NONCE_LEN>();
        let cipher = Aes256Gcm::new_from_slice(&self.key)
            .map_err(|_| SsoError::internal("SSO secret encryption failed"))?;
        let ciphertext = cipher
            .encrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: plaintext,
                    aad,
                },
            )
            .map_err(|_| SsoError::internal("SSO secret encryption failed"))?;
        Ok(EncryptedSsoSecret { ciphertext, nonce })
    }

    fn open(&self, aad: &[u8], encrypted: &EncryptedSsoSecret) -> SsoResult<Vec<u8>> {
        let cipher = Aes256Gcm::new_from_slice(&self.key)
            .map_err(|_| SsoError::internal("SSO secret decryption failed"))?;
        cipher
            .decrypt(
                Nonce::from_slice(&encrypted.nonce),
                Payload {
                    msg: &encrypted.ciphertext,
                    aad,
                },
            )
            .map_err(|_| SsoError::internal("SSO secret decryption failed"))
    }
}

impl fmt::Debug for ClientSecretCipher {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ClientSecretCipher")
            .field("key", &"<redacted>")
            .finish()
    }
}

fn pending_aad(connection_id: &str, state_hash: &str) -> Vec<u8> {
    let mut aad =
        Vec::with_capacity(PENDING_AAD_DOMAIN.len() + connection_id.len() + state_hash.len() + 2);
    aad.extend_from_slice(PENDING_AAD_DOMAIN);
    aad.extend_from_slice(connection_id.as_bytes());
    aad.push(0);
    aad.extend_from_slice(state_hash.as_bytes());
    aad
}
