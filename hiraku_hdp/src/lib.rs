//! Hiraku Data Package (HDP v2) container support.
//!
//! Features:
//! - Full 256-bit `BLAKE3` content identity and integrity checksums.
//! - Orthogonal `Zstd` / `Stored` compression and `ChaCha20-Poly1305` authenticated encryption
//!   (Compress-then-Encrypt, encrypting both the index and chunk payloads).
//! - Compressed flat binary index (single contiguous chunk table, zero duplicate paths).
//! - Automatic cross-file `BLAKE3` chunk deduplication (unencrypted packages).
//! - Lock-free `pread` handle caching and chunk-granular `read_file_range`.

mod codec;
mod crypto;
pub mod dependencies;
mod error;
mod format;
mod platform;
mod reader;
mod writer;

pub use codec::{CompressionMethod, CompressionOptions, EncryptionMethod};
pub use crypto::{AEAD_TAG_SIZE, CRYPTO_SALT_SIZE, EncryptionOptions, HdpKey, KdfId};
pub use error::HdpError;
pub use format::{
    ChunkDescriptor, FILE_FLAG_BOOTSTRAP, FILE_FLAG_SOLID, FORMAT_VERSION, FileEntry,
    HEADER_FLAG_ENCRYPTED, HEADER_SIZE, MAGIC, PackageIndex,
};
pub use reader::Archive;
pub use writer::{
    DEFAULT_SOLID_BLOCK_SIZE, DEFAULT_SOLID_FILE_THRESHOLD, FileOptions, PackOptions,
    PackageBuilder, PackageOutput, StreamPackageBuilder, WrittenPackage, pack_directory,
    pack_directory_to, pack_directory_to_with, pack_directory_with, write_package,
};
