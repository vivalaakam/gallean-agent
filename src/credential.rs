use core::result::Result;
use ring::digest::{digest, SHA256};
use ring::signature::{Ed25519KeyPair, KeyPair};

use crate::utils::hex;

pub struct Credential {
    id: String,
    key: Ed25519KeyPair,
}

#[derive(Debug, thiserror::Error)]
pub enum CredentialError {
    #[error("the Ed25519 private key must be a 32-byte seed encoded as 64 hex characters")]
    InvalidKey,
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl Credential {
    pub fn from_seed(hex: &str) -> Result<Self, CredentialError> {
        if hex.len() != 64 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(CredentialError::InvalidKey);
        }
        let mut seed = [0; 32];
        for (index, byte) in seed.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16)
                .map_err(|_| CredentialError::InvalidKey)?;
        }

        Self::from_u8(&seed)
    }

    pub fn from_u8(data: &[u8]) -> Result<Self, CredentialError> {
        let key =
            Ed25519KeyPair::from_seed_unchecked(data).map_err(|_| CredentialError::InvalidKey)?;
        Ok(Self::new(key))
    }

    pub fn new(key: Ed25519KeyPair) -> Self {
        let id = hex(&digest(&SHA256, key.public_key().as_ref()).as_ref()[..16]);
        Self { id, key }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn public_key(&self) -> &[u8] {
        self.key.public_key().as_ref()
    }

    pub fn sign(&self, message: &[u8]) -> ring::signature::Signature {
        self.key.sign(message)
    }
}
