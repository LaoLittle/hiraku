//! Authenticated encryption (`ChaCha20-Poly1305`) and `BLAKE3` key derivation for HDP v2.
//!
//! Design properties:
//! - Compress-then-Encrypt: chunks and index are compressed before AEAD encryption.
//! - Zero nonce-reuse: every encrypted chunk derives a unique 256-bit subkey and 96-bit nonce
//!   from `(master_key, crypto_salt, package_id, flat_chunk_index)` using domain-separated
//!   `blake3::derive_key`.
//! - Tamper & swap resistance: both the index and every chunk bind their structural metadata
//!   into AEAD Associated Data (AAD), preventing chunk reordering or cross-package substitution.

use std::fmt;

use chacha20poly1305::{
    ChaCha20Poly1305, Nonce,
    aead::{Aead, KeyInit, Payload},
};

use crate::{CompressionMethod, EncryptionMethod, HdpError, format::VolumeHeader};

pub const AEAD_TAG_SIZE: usize = 16;
pub const CRYPTO_SALT_SIZE: usize = 16;

/// Stable on-disk identifier for the master-key derivation function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KdfId(u8);

impl KdfId {
    /// No encryption / unencrypted package.
    pub const NONE: Self = Self(0);
    /// Direct 256-bit raw symmetric key mixed with the package salt via `blake3::derive_key`.
    pub const RAW_KEY: Self = Self(1);
    /// Human passphrase stretched with `crypto_salt` via iterated keyed BLAKE3.
    pub const BLAKE3_PASSPHRASE: Self = Self(2);

    pub const fn from_id(id: u8) -> Self {
        Self(id)
    }

    pub const fn id(self) -> u8 {
        self.0
    }
}

/// Portable deterministic iteration count for `KdfId::BLAKE3_PASSPHRASE`.
const PASSPHRASE_KDF_ROUNDS: u32 = 16_384;

/// Secret key material for encrypting or decrypting an HDP v2 package.
///
/// `Debug` intentionally redacts secret bytes so keys cannot leak into logs.
#[derive(Clone, PartialEq, Eq)]
pub enum HdpKey {
    /// Direct 256-bit raw symmetric key (32 bytes).
    Raw([u8; 32]),
    /// UTF-8 passphrase stretched with the package's per-build 16-byte random salt.
    Passphrase(String),
}

impl HdpKey {
    /// Parses a 64-character hexadecimal string (optional `0x` prefix) into `HdpKey::Raw`.
    pub fn from_hex(hex: &str) -> Result<Self, HdpError> {
        let s = hex.trim().strip_prefix("0x").unwrap_or(hex.trim());
        if s.len() != 64 {
            return Err(HdpError::InvalidKey(format!(
                "expected 64 hex characters for 256-bit HDP key, got {}",
                s.len()
            )));
        }
        let mut out = [0u8; 32];
        for (i, slot) in out.iter_mut().enumerate() {
            let hi = hex_nibble(s.as_bytes()[i * 2])?;
            let lo = hex_nibble(s.as_bytes()[i * 2 + 1])?;
            *slot = (hi << 4) | lo;
        }
        Ok(Self::Raw(out))
    }

    pub fn passphrase(pass: impl Into<String>) -> Self {
        Self::Passphrase(pass.into())
    }

    pub(crate) fn kdf_id(&self) -> KdfId {
        match self {
            Self::Raw(_) => KdfId::RAW_KEY,
            Self::Passphrase(_) => KdfId::BLAKE3_PASSPHRASE,
        }
    }
}

impl fmt::Debug for HdpKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Raw(_) => f.write_str("HdpKey::Raw([REDACTED])"),
            Self::Passphrase(_) => f.write_str("HdpKey::Passphrase([REDACTED])"),
        }
    }
}

/// Package-level encryption configuration passed to `PackOptions`.
#[derive(Clone, Debug)]
pub struct EncryptionOptions {
    pub method: EncryptionMethod,
    pub key: HdpKey,
    /// Optional explicit 16-byte salt (mainly for deterministic builds/tests).
    /// When `None`, a fresh OS CSPRNG salt is generated automatically.
    pub salt: Option<[u8; CRYPTO_SALT_SIZE]>,
}

impl EncryptionOptions {
    pub fn chacha20_poly1305(key: HdpKey) -> Self {
        Self {
            method: EncryptionMethod::CHACHA20_POLY1305,
            key,
            salt: None,
        }
    }

    pub fn with_salt(mut self, salt: [u8; CRYPTO_SALT_SIZE]) -> Self {
        self.salt = Some(salt);
        self
    }
}

fn hex_nibble(b: u8) -> Result<u8, HdpError> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(HdpError::InvalidKey("invalid hexadecimal character in key".into())),
    }
}

/// Generates a fresh 16-byte salt using OS CSPRNG on native targets.
pub(crate) fn generate_salt() -> Result<[u8; CRYPTO_SALT_SIZE], HdpError> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut salt = [0u8; CRYPTO_SALT_SIZE];
        getrandom::fill(&mut salt)
            .map_err(|err| HdpError::InvalidFormat(format!("CSPRNG salt failure: {err}")))?;
        Ok(salt)
    }
    #[cfg(target_arch = "wasm32")]
    {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(1);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let digest = blake3::derive_key("hiraku-hdp-v2-wasm-fallback-salt", &n.to_le_bytes());
        let mut salt = [0u8; CRYPTO_SALT_SIZE];
        salt.copy_from_slice(&digest[..CRYPTO_SALT_SIZE]);
        Ok(salt)
    }
}

/// Derives the 256-bit package master key from user key material, salt, and wire KDF id.
pub(crate) fn derive_master_key(
    key: &HdpKey,
    salt: &[u8; CRYPTO_SALT_SIZE],
    kdf: KdfId,
) -> Result<[u8; 32], HdpError> {
    match (kdf, key) {
        (KdfId::RAW_KEY, HdpKey::Raw(raw)) => {
            let mut input = [0u8; 32 + CRYPTO_SALT_SIZE];
            input[..32].copy_from_slice(raw);
            input[32..].copy_from_slice(salt);
            Ok(blake3::derive_key("hiraku-hdp-v2-raw-master-key", &input))
        }
        (KdfId::BLAKE3_PASSPHRASE, HdpKey::Passphrase(pass)) => {
            // Domain-separated iterated BLAKE3 stretching (portable across native & wasm32).
            let mut init_input = Vec::with_capacity(CRYPTO_SALT_SIZE + pass.len());
            init_input.extend_from_slice(salt);
            init_input.extend_from_slice(pass.as_bytes());
            let mut state = blake3::derive_key("hiraku-hdp-v2-passphrase-kdf", &init_input);
            for round in 0..PASSPHRASE_KDF_ROUNDS {
                let mut hasher = blake3::Hasher::new_keyed(&state);
                hasher.update(salt);
                hasher.update(&round.to_le_bytes());
                state = *hasher.finalize().as_bytes();
            }
            Ok(state)
        }
        (KdfId::RAW_KEY, HdpKey::Passphrase(_)) => Err(HdpError::DecryptionFailed(
            "package expects a raw 256-bit key, not a passphrase".into(),
        )),
        (KdfId::BLAKE3_PASSPHRASE, HdpKey::Raw(_)) => Err(HdpError::DecryptionFailed(
            "package expects a passphrase, not a raw 256-bit key".into(),
        )),
        (other, _) => Err(HdpError::InvalidFormat(format!(
            "unsupported HDP KDF id {}",
            other.id()
        ))),
    }
}

fn index_aad(header: &VolumeHeader) -> Vec<u8> {
    let mut aad = Vec::with_capacity(76);
    aad.extend_from_slice(&crate::MAGIC);
    aad.extend_from_slice(&crate::FORMAT_VERSION.to_le_bytes());
    aad.extend_from_slice(&header.flags.to_le_bytes());
    aad.push(header.index_compression.id());
    aad.push(header.index_encryption.id());
    aad.push(header.kdf_id.id());
    aad.extend_from_slice(&header.volume_count.to_le_bytes());
    aad.extend_from_slice(&header.index_decoded_size.to_le_bytes());
    aad.extend_from_slice(&header.package_id);
    aad.extend_from_slice(&header.crypto_salt);
    aad
}

fn index_cipher_and_nonce(
    master_key: &[u8; 32],
    salt: &[u8; CRYPTO_SALT_SIZE],
    package_id: &[u8; 32],
) -> (ChaCha20Poly1305, Nonce) {
    let mut material = [0u8; 32 + CRYPTO_SALT_SIZE + 32];
    material[..32].copy_from_slice(master_key);
    material[32..48].copy_from_slice(salt);
    material[48..80].copy_from_slice(package_id);
    let subkey = blake3::derive_key("hiraku-hdp-v2-index-key", &material);
    let nonce_full = blake3::derive_key("hiraku-hdp-v2-index-nonce", &material);
    let mut nonce_bytes = [0u8; 12];
    nonce_bytes.copy_from_slice(&nonce_full[..12]);
    (
        ChaCha20Poly1305::new((&subkey).into()),
        Nonce::from(nonce_bytes),
    )
}

pub(crate) fn encrypt_index(
    method: EncryptionMethod,
    master_key: &[u8; 32],
    header: &VolumeHeader,
    compressed_index: &[u8],
) -> Result<Vec<u8>, HdpError> {
    match method {
        EncryptionMethod::NONE => Ok(compressed_index.to_vec()),
        EncryptionMethod::CHACHA20_POLY1305 => {
            let (cipher, nonce) =
                index_cipher_and_nonce(master_key, &header.crypto_salt, &header.package_id);
            let aad = index_aad(header);
            cipher
                .encrypt(
                    &nonce,
                    Payload {
                        msg: compressed_index,
                        aad: &aad,
                    },
                )
                .map_err(|_| HdpError::InvalidFormat("index AEAD encryption failed".into()))
        }
        other => Err(HdpError::UnsupportedEncryption(other.id())),
    }
}

pub(crate) fn decrypt_index(
    method: EncryptionMethod,
    master_key: &[u8; 32],
    header: &VolumeHeader,
    stored_index: &[u8],
) -> Result<Vec<u8>, HdpError> {
    match method {
        EncryptionMethod::NONE => Ok(stored_index.to_vec()),
        EncryptionMethod::CHACHA20_POLY1305 => {
            let (cipher, nonce) =
                index_cipher_and_nonce(master_key, &header.crypto_salt, &header.package_id);
            let aad = index_aad(header);
            cipher
                .decrypt(
                    &nonce,
                    Payload {
                        msg: stored_index,
                        aad: &aad,
                    },
                )
                .map_err(|_| {
                    HdpError::DecryptionFailed(
                        "index authentication failed (wrong key/passphrase or corrupted package)"
                            .into(),
                    )
                })
        }
        other => Err(HdpError::UnsupportedEncryption(other.id())),
    }
}

fn chunk_aad(
    package_id: &[u8; 32],
    volume: u32,
    flat_chunk_index: u32,
    compression: CompressionMethod,
    decoded_size: u32,
) -> [u8; 45] {
    let mut aad = [0u8; 45];
    aad[0..32].copy_from_slice(package_id);
    aad[32..36].copy_from_slice(&volume.to_le_bytes());
    aad[36..40].copy_from_slice(&flat_chunk_index.to_le_bytes());
    aad[40] = compression.id();
    aad[41..45].copy_from_slice(&decoded_size.to_le_bytes());
    aad
}

fn chunk_cipher_and_nonce(
    master_key: &[u8; 32],
    salt: &[u8; CRYPTO_SALT_SIZE],
    package_id: &[u8; 32],
    flat_chunk_index: u32,
) -> (ChaCha20Poly1305, Nonce) {
    let mut material = [0u8; 32 + CRYPTO_SALT_SIZE + 32 + 4];
    material[..32].copy_from_slice(master_key);
    material[32..48].copy_from_slice(salt);
    material[48..80].copy_from_slice(package_id);
    material[80..84].copy_from_slice(&flat_chunk_index.to_le_bytes());
    let subkey = blake3::derive_key("hiraku-hdp-v2-chunk-key", &material);
    let nonce_full = blake3::derive_key("hiraku-hdp-v2-chunk-nonce", &material);
    let mut nonce_bytes = [0u8; 12];
    nonce_bytes.copy_from_slice(&nonce_full[..12]);
    (
        ChaCha20Poly1305::new((&subkey).into()),
        Nonce::from(nonce_bytes),
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn encrypt_chunk(
    method: EncryptionMethod,
    master_key: &[u8; 32],
    salt: &[u8; CRYPTO_SALT_SIZE],
    package_id: &[u8; 32],
    volume: u32,
    flat_chunk_index: u32,
    compression: CompressionMethod,
    decoded_size: u32,
    compressed_payload: &[u8],
) -> Result<Vec<u8>, HdpError> {
    match method {
        EncryptionMethod::NONE => Ok(compressed_payload.to_vec()),
        EncryptionMethod::CHACHA20_POLY1305 => {
            let (cipher, nonce) =
                chunk_cipher_and_nonce(master_key, salt, package_id, flat_chunk_index);
            let aad = chunk_aad(
                package_id,
                volume,
                flat_chunk_index,
                compression,
                decoded_size,
            );
            cipher
                .encrypt(
                    &nonce,
                    Payload {
                        msg: compressed_payload,
                        aad: &aad,
                    },
                )
                .map_err(|_| HdpError::InvalidFormat("chunk AEAD encryption failed".into()))
        }
        other => Err(HdpError::UnsupportedEncryption(other.id())),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn decrypt_chunk(
    method: EncryptionMethod,
    master_key: &[u8; 32],
    salt: &[u8; CRYPTO_SALT_SIZE],
    package_id: &[u8; 32],
    volume: u32,
    flat_chunk_index: u32,
    compression: CompressionMethod,
    decoded_size: u32,
    stored_payload: &[u8],
) -> Result<Vec<u8>, HdpError> {
    match method {
        EncryptionMethod::NONE => Ok(stored_payload.to_vec()),
        EncryptionMethod::CHACHA20_POLY1305 => {
            let (cipher, nonce) =
                chunk_cipher_and_nonce(master_key, salt, package_id, flat_chunk_index);
            let aad = chunk_aad(
                package_id,
                volume,
                flat_chunk_index,
                compression,
                decoded_size,
            );
            cipher
                .decrypt(
                    &nonce,
                    Payload {
                        msg: stored_payload,
                        aad: &aad,
                    },
                )
                .map_err(|_| {
                    HdpError::DecryptionFailed(format!(
                        "chunk {flat_chunk_index} authentication failed"
                    ))
                })
        }
        other => Err(HdpError::UnsupportedEncryption(other.id())),
    }
}
