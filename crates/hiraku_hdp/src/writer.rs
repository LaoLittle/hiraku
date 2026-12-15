use std::{
    collections::{BTreeMap, HashMap},
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

use rayon::iter::{IntoParallelIterator, ParallelIterator};

mod stream;
pub use stream::StreamPackageBuilder;

use crate::{
    ChunkDescriptor, CompressionMethod, CompressionOptions, EncryptionMethod, EncryptionOptions,
    FILE_FLAG_BOOTSTRAP, FILE_FLAG_SOLID, FileEntry, HEADER_FLAG_ENCRYPTED, HdpError, KdfId,
    PackageIndex,
    codec::{encode, encode_stream},
    crypto::{
        AEAD_TAG_SIZE, CRYPTO_SALT_SIZE, derive_master_key, encrypt_chunk, encrypt_index,
        generate_salt,
    },
    format::{
        HEADER_SIZE, VolumeHeader, blake3_hash, encode_header, encode_index, encoded_index_size,
        validate_path,
    },
};

/// Default target uncompressed size for shared solid blocks packing small files (128 KiB).
pub const DEFAULT_SOLID_BLOCK_SIZE: usize = 128 * 1024;
/// Default maximum individual file size eligible for solid-block packing (32 KiB).
pub const DEFAULT_SOLID_FILE_THRESHOLD: usize = 32 * 1024;

#[derive(Clone, Copy, Debug, Default)]
pub struct FileOptions {
    /// Place this file before non-bootstrap data and require it to remain in volume zero.
    pub bootstrap: bool,
    /// Override the package compression policy for this file.
    pub compression: Option<CompressionOptions>,
}

#[derive(Clone, Debug)]
pub struct PackOptions {
    pub chunk_size: usize,
    /// Target physical volume size. `None` emits one desktop package file.
    pub max_volume_size: Option<usize>,
    pub compression: CompressionOptions,
    /// Optional authenticated encryption (`ChaCha20-Poly1305`) for both index and chunks.
    pub encryption: Option<EncryptionOptions>,
    /// Target uncompressed size for shared solid blocks packing small files together.
    /// Set to `0` to disable solid-block packing.
    pub solid_block_size: usize,
    /// Maximum file size eligible for solid-block packing.
    /// Files larger than this (or empty files) use normal per-file chunking.
    pub solid_file_threshold: usize,
}

impl Default for PackOptions {
    fn default() -> Self {
        Self {
            chunk_size: 1024 * 1024,
            max_volume_size: None,
            compression: CompressionOptions::default(),
            encryption: None,
            solid_block_size: DEFAULT_SOLID_BLOCK_SIZE,
            solid_file_threshold: DEFAULT_SOLID_FILE_THRESHOLD,
        }
    }
}

#[derive(Clone, Debug)]
pub struct PackageOutput {
    pub index: PackageIndex,
    pub volumes: Vec<Vec<u8>>,
}

/// Metadata returned after a package has been streamed directly to disk.
#[derive(Clone, Debug)]
pub struct WrittenPackage {
    pub index: PackageIndex,
    pub volume_sizes: Vec<u64>,
}

impl WrittenPackage {
    pub fn volume_count(&self) -> usize {
        self.volume_sizes.len()
    }

    pub fn stored_size(&self) -> u64 {
        self.volume_sizes.iter().sum()
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ResolvedCrypto {
    pub method: EncryptionMethod,
    pub kdf_id: KdfId,
    pub salt: [u8; CRYPTO_SALT_SIZE],
    pub master_key: [u8; 32],
}

impl ResolvedCrypto {
    pub(crate) fn from_options(opts: Option<&EncryptionOptions>) -> Result<Option<Self>, HdpError> {
        let Some(enc) = opts else {
            return Ok(None);
        };
        if enc.method == EncryptionMethod::NONE {
            return Ok(None);
        }
        if !enc.method.is_supported() {
            return Err(HdpError::UnsupportedEncryption(enc.method.id()));
        }
        let salt = match enc.salt {
            Some(s) => s,
            None => generate_salt()?,
        };
        let kdf_id = enc.key.kdf_id();
        let master_key = derive_master_key(&enc.key, &salt, kdf_id)?;
        Ok(Some(Self {
            method: enc.method,
            kdf_id,
            salt,
            master_key,
        }))
    }

    pub(crate) fn tag_overhead(&self) -> usize {
        match self.method {
            EncryptionMethod::NONE => 0,
            EncryptionMethod::CHACHA20_POLY1305 => AEAD_TAG_SIZE,
            _ => 0,
        }
    }
}

#[derive(Default)]
pub struct PackageBuilder {
    files: BTreeMap<String, SourceFile>,
}

struct SourceFile {
    bytes: Vec<u8>,
    options: FileOptions,
}

struct PreparedFile {
    path: String,
    decoded_size: u64,
    bootstrap: bool,
    chunks: Vec<PreparedChunk>,
}

struct PreparedChunk {
    bytes: Vec<u8>,
    decoded_size: u32,
    checksum: [u8; 32],
    compression: CompressionMethod,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct SolidBucketKey {
    /// `false` for bootstrap files so bootstrap buckets sort strictly before non-bootstrap buckets.
    pub non_bootstrap: bool,
    pub compression_method: u8,
    pub compression_level: i32,
    pub compression_min_savings: usize,
    /// Separates already-compressed media (PNG/OGG/KTX2/WebM) from compressible text/descriptors
    /// so random media bytes do not pollute Zstd's cross-file LZ77 window.
    pub precompressed: bool,
}

impl SolidBucketKey {
    pub(crate) fn for_file(path: &str, bootstrap: bool, compression: CompressionOptions) -> Self {
        Self {
            non_bootstrap: !bootstrap,
            compression_method: compression.method.id(),
            compression_level: compression.level,
            compression_min_savings: compression.min_savings,
            precompressed: is_precompressed_path(path),
        }
    }

    pub(crate) fn bootstrap(&self) -> bool {
        !self.non_bootstrap
    }

    pub(crate) fn compression(&self) -> CompressionOptions {
        CompressionOptions {
            method: CompressionMethod::from_id(self.compression_method),
            level: self.compression_level,
            min_savings: self.compression_min_savings,
        }
    }
}

pub(crate) fn is_precompressed_path(path: &str) -> bool {
    let Some(ext) = Path::new(path).extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png"
            | "jpg"
            | "jpeg"
            | "webp"
            | "ktx2"
            | "ogg"
            | "opus"
            | "mp3"
            | "m4a"
            | "flac"
            | "webm"
            | "mp4"
            | "m4v"
            | "mkv"
            | "woff2"
            | "zip"
            | "zst"
            | "gz"
            | "7z"
    )
}

/// Sort key placing files with the same extension and parent directory adjacent inside solid blocks
/// to maximize both cross-file Zstd compression and runtime solid-block cache locality.
pub(crate) fn solid_sort_key(path: &str) -> (&str, &str, &str) {
    let ext = path
        .rsplit_once('.')
        .map_or("", |(_, e)| if e.contains('/') { "" } else { e });
    let parent = path.rsplit_once('/').map_or("", |(p, _)| p);
    (ext, parent, path)
}

pub(crate) fn effective_solid_limits(options: &PackOptions, tag_overhead: usize) -> (usize, usize) {
    if options.solid_block_size == 0 || options.solid_file_threshold == 0 {
        return (0, 0);
    }
    let mut block_limit = options.solid_block_size.min(options.chunk_size);
    if let Some(vol_limit) = options.max_volume_size {
        let max_in_vol = vol_limit.saturating_sub(HEADER_SIZE + tag_overhead + 64);
        block_limit = block_limit.min(max_in_vol);
    }
    let file_threshold = options.solid_file_threshold.min(block_limit);
    if file_threshold == 0 {
        (0, 0)
    } else {
        (block_limit, file_threshold)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct SolidMember {
    pub path: String,
    pub bootstrap: bool,
    pub offset: u32,
    pub decoded_size: u32,
}

struct SolidBlockPlan {
    bootstrap: bool,
    compression: CompressionOptions,
    bytes: Vec<u8>,
    members: Vec<SolidMember>,
}

struct PreparedSolidBlock {
    bootstrap: bool,
    chunk: PreparedChunk,
    members: Vec<SolidMember>,
}

#[derive(Clone, Copy)]
struct DedupLocation {
    volume: u32,
    offset: u64,
    stored_size: u32,
    compression: CompressionMethod,
}

impl PackageBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_file(
        &mut self,
        path: impl Into<String>,
        bytes: impl Into<Vec<u8>>,
    ) -> Result<(), HdpError> {
        self.add_file_with_options(path, bytes, FileOptions::default())
    }

    pub fn add_file_with_options(
        &mut self,
        path: impl Into<String>,
        bytes: impl Into<Vec<u8>>,
        options: FileOptions,
    ) -> Result<(), HdpError> {
        let path = path.into();
        validate_path(&path)?;
        if self
            .files
            .insert(
                path.clone(),
                SourceFile {
                    bytes: bytes.into(),
                    options,
                },
            )
            .is_some()
        {
            return Err(HdpError::DuplicatePath(path));
        }
        Ok(())
    }

    pub fn build(self, options: PackOptions) -> Result<PackageOutput, HdpError> {
        validate_pack_options(&options)?;
        let crypto = ResolvedCrypto::from_options(options.encryption.as_ref())?;
        let tag_overhead = crypto.as_ref().map_or(0, ResolvedCrypto::tag_overhead);
        let (solid_block_limit, solid_threshold) = effective_solid_limits(&options, tag_overhead);

        let package_id = package_id(&self.files);

        // Partition into small-file solid buckets vs regular chunked/empty files.
        let mut solid_buckets: BTreeMap<SolidBucketKey, Vec<(String, Vec<u8>)>> = BTreeMap::new();
        let mut regular_sources: Vec<(String, SourceFile)> = Vec::new();
        for (path, source) in self.files {
            if solid_threshold > 0
                && !source.bytes.is_empty()
                && source.bytes.len() <= solid_threshold
            {
                let comp = source.options.compression.unwrap_or(options.compression);
                let bucket = SolidBucketKey::for_file(&path, source.options.bootstrap, comp);
                solid_buckets
                    .entry(bucket)
                    .or_default()
                    .push((path, source.bytes));
            } else {
                regular_sources.push((path, source));
            }
        }

        // Pack each small-file bucket into bounded solid blocks with optional intra-solid dedup.
        let mut solid_plans: Vec<SolidBlockPlan> = Vec::new();
        let mut small_dedup: HashMap<([u8; 32], u32), (usize, u32, bool)> = HashMap::new();
        for (bucket, mut entries) in solid_buckets {
            entries.sort_by(|(a, _), (b, _)| solid_sort_key(a).cmp(&solid_sort_key(b)));
            let bootstrap = bucket.bootstrap();
            let compression = bucket.compression();
            let mut active_idx: Option<usize> = None;

            for (path, bytes) in entries {
                let len = u32::try_from(bytes.len())
                    .map_err(|_| HdpError::InvalidFormat("solid file exceeds 4 GiB limit".into()))?;
                let file_hash = if crypto.is_none() {
                    Some(blake3_hash(&bytes))
                } else {
                    None
                };

                if let Some(h) = file_hash
                    && let Some(&(existing_blk, existing_off, existing_boot)) =
                        small_dedup.get(&(h, len))
                    && (!bootstrap || existing_boot)
                {
                    solid_plans[existing_blk].members.push(SolidMember {
                        path,
                        bootstrap,
                        offset: existing_off,
                        decoded_size: len,
                    });
                    continue;
                }

                let need_new = match active_idx {
                    None => true,
                    Some(idx) => {
                        let cur = &solid_plans[idx];
                        !cur.bytes.is_empty()
                            && cur.bytes.len().saturating_add(bytes.len()) > solid_block_limit
                    }
                };
                if need_new {
                    solid_plans.push(SolidBlockPlan {
                        bootstrap,
                        compression,
                        bytes: Vec::with_capacity(solid_block_limit.min(bytes.len().max(4096))),
                        members: Vec::new(),
                    });
                    active_idx = Some(solid_plans.len() - 1);
                }

                let blk_idx = active_idx.expect("active solid block");
                let blk = &mut solid_plans[blk_idx];
                let offset = u32::try_from(blk.bytes.len())
                    .map_err(|_| HdpError::InvalidFormat("solid block exceeds 4 GiB limit".into()))?;
                blk.bytes.extend_from_slice(&bytes);
                blk.members.push(SolidMember {
                    path,
                    bootstrap,
                    offset,
                    decoded_size: len,
                });
                if let Some(h) = file_hash {
                    small_dedup
                        .entry((h, len))
                        .or_insert((blk_idx, offset, bootstrap));
                }
            }
        }

        let (prepared_solids, prepared_regulars) = rayon::join(
            || {
                solid_plans
                    .into_par_iter()
                    .map(|plan| {
                        let decoded_size = u32::try_from(plan.bytes.len()).map_err(|_| {
                            HdpError::InvalidFormat("solid block exceeds 4 GiB limit".into())
                        })?;
                        let checksum = blake3_hash(&plan.bytes);
                        let (compression, bytes) = encode(&plan.bytes, plan.compression)?;
                        Ok(PreparedSolidBlock {
                            bootstrap: plan.bootstrap,
                            chunk: PreparedChunk {
                                bytes,
                                decoded_size,
                                checksum,
                                compression,
                            },
                            members: plan.members,
                        })
                    })
                    .collect::<Result<Vec<_>, HdpError>>()
            },
            || {
                regular_sources
                    .into_par_iter()
                    .map(|(path, source)| prepare_file(path, source, &options))
                    .collect::<Result<Vec<_>, HdpError>>()
            },
        );
        let prepared_solids = prepared_solids?;
        let mut prepared_regulars = prepared_regulars?;
        prepared_regulars.sort_by(|left, right| {
            (!left.bootstrap, &left.path).cmp(&(!right.bootstrap, &right.path))
        });

        let (boot_solids, normal_solids): (Vec<_>, Vec<_>) =
            prepared_solids.into_iter().partition(|b| b.bootstrap);
        let (boot_regulars, normal_regulars): (Vec<_>, Vec<_>) =
            prepared_regulars.into_iter().partition(|f| f.bootstrap);

        let total_chunks: usize = boot_solids.len()
            + normal_solids.len()
            + boot_regulars.iter().map(|f| f.chunks.len()).sum::<usize>()
            + normal_regulars.iter().map(|f| f.chunks.len()).sum::<usize>();
        let mut index_paths: Vec<(&str, usize)> = Vec::new();
        for b in boot_solids.iter().chain(normal_solids.iter()) {
            for m in &b.members {
                index_paths.push((m.path.as_str(), 1));
            }
        }
        for f in boot_regulars.iter().chain(normal_regulars.iter()) {
            index_paths.push((f.path.as_str(), f.chunks.len()));
        }
        let raw_index_size = encoded_index_size(&index_paths, total_chunks)?;
        let index_reserve =
            estimate_vol0_index_reserve(raw_index_size, tag_overhead, options.max_volume_size);

        let mut volumes = vec![vec![0_u8; HEADER_SIZE]];
        let mut current_volume = 0_usize;
        let mut flat_chunks: Vec<ChunkDescriptor> = Vec::with_capacity(total_chunks);
        let mut file_records: Vec<(String, FileEntry)> = Vec::with_capacity(index_paths.len());
        let mut dedup: HashMap<([u8; 32], u32), DedupLocation> = HashMap::new();

        let emit_chunk = |chunk: PreparedChunk,
                          bootstrap: bool,
                          label: &str,
                          volumes: &mut Vec<Vec<u8>>,
                          current_volume: &mut usize,
                          flat_chunks: &mut Vec<ChunkDescriptor>,
                          dedup: &mut HashMap<([u8; 32], u32), DedupLocation>|
         -> Result<u32, HdpError> {
            let flat_idx = u32::try_from(flat_chunks.len())
                .map_err(|_| HdpError::InvalidFormat("too many chunks".into()))?;

            if crypto.is_none()
                && let Some(&existing) = dedup.get(&(chunk.checksum, chunk.decoded_size))
                && (!bootstrap || existing.volume == 0)
            {
                flat_chunks.push(ChunkDescriptor {
                    volume: existing.volume,
                    offset: existing.offset,
                    stored_size: existing.stored_size,
                    decoded_size: chunk.decoded_size,
                    checksum: chunk.checksum,
                    compression: existing.compression,
                    encryption: EncryptionMethod::NONE,
                });
                return Ok(flat_idx);
            }

            let final_len = chunk.bytes.len().saturating_add(tag_overhead);
            let limit = options.max_volume_size;
            let vol0_reserve = if *current_volume == 0 && !bootstrap {
                index_reserve
            } else {
                0
            };
            let would_exceed = limit.is_some_and(|limit| {
                volumes[*current_volume]
                    .len()
                    .saturating_add(final_len)
                    .saturating_add(vol0_reserve)
                    > limit
            });
            if would_exceed {
                if bootstrap {
                    return Err(HdpError::InvalidFormat(format!(
                        "bootstrap data does not fit in volume zero (`{label}`)"
                    )));
                }
                if *current_volume > 0 && HEADER_SIZE.saturating_add(final_len) > limit.unwrap() {
                    return Err(HdpError::InvalidFormat(
                        "encoded chunk exceeds volume capacity; reduce chunk_size".into(),
                    ));
                }
                *current_volume += 1;
                volumes.push(vec![0_u8; HEADER_SIZE]);
            }

            let volume_u32 = u32::try_from(*current_volume)
                .map_err(|_| HdpError::InvalidFormat("too many volumes".into()))?;
            let offset = volumes[*current_volume].len() as u64;
            let (encryption, stored_bytes) = if let Some(c) = &crypto {
                let encrypted = encrypt_chunk(
                    c.method,
                    &c.master_key,
                    &c.salt,
                    &package_id,
                    volume_u32,
                    flat_idx,
                    chunk.compression,
                    chunk.decoded_size,
                    &chunk.bytes,
                )?;
                (c.method, encrypted)
            } else {
                (EncryptionMethod::NONE, chunk.bytes)
            };
            let stored_size = u32::try_from(stored_bytes.len())
                .map_err(|_| HdpError::InvalidFormat("chunk exceeds 4 GiB limit".into()))?;
            volumes[*current_volume].extend_from_slice(&stored_bytes);

            if crypto.is_none() {
                dedup.entry((chunk.checksum, chunk.decoded_size)).or_insert(
                    DedupLocation {
                        volume: volume_u32,
                        offset,
                        stored_size,
                        compression: chunk.compression,
                    },
                );
            }

            flat_chunks.push(ChunkDescriptor {
                volume: volume_u32,
                offset,
                stored_size,
                decoded_size: chunk.decoded_size,
                checksum: chunk.checksum,
                compression: chunk.compression,
                encryption,
            });
            Ok(flat_idx)
        };

        // Emit all bootstrap data (solid blocks + regular files) before non-bootstrap data.
        for (solids, regulars) in [
            (boot_solids, boot_regulars),
            (normal_solids, normal_regulars),
        ] {
            for block in solids {
                let label = block
                    .members
                    .first()
                    .map_or("solid", |m| m.path.as_str())
                    .to_string();
                let block_decoded_size = block.chunk.decoded_size;
                let flat_idx = emit_chunk(
                    block.chunk,
                    block.bootstrap,
                    &label,
                    &mut volumes,
                    &mut current_volume,
                    &mut flat_chunks,
                    &mut dedup,
                )?;
                let lone_whole = block.members.len() == 1
                    && block.members[0].offset == 0
                    && block.members[0].decoded_size == block_decoded_size;
                for m in block.members {
                    let boot_flag = if m.bootstrap { FILE_FLAG_BOOTSTRAP } else { 0 };
                    let entry = if lone_whole {
                        FileEntry {
                            decoded_size: u64::from(m.decoded_size),
                            chunk_start: flat_idx,
                            chunk_count: 1,
                            flags: boot_flag,
                        }
                    } else {
                        FileEntry {
                            decoded_size: u64::from(m.decoded_size),
                            chunk_start: flat_idx,
                            chunk_count: m.offset,
                            flags: boot_flag | FILE_FLAG_SOLID,
                        }
                    };
                    file_records.push((m.path, entry));
                }
            }

            for file in regulars {
                let chunk_start = u32::try_from(flat_chunks.len())
                    .map_err(|_| HdpError::InvalidFormat("too many chunks".into()))?;
                let chunk_count = u32::try_from(file.chunks.len())
                    .map_err(|_| HdpError::InvalidFormat("too many chunks".into()))?;
                let flags = if file.bootstrap {
                    FILE_FLAG_BOOTSTRAP
                } else {
                    0
                };
                for chunk in file.chunks {
                    emit_chunk(
                        chunk,
                        file.bootstrap,
                        &file.path,
                        &mut volumes,
                        &mut current_volume,
                        &mut flat_chunks,
                        &mut dedup,
                    )?;
                }
                file_records.push((
                    file.path,
                    FileEntry {
                        decoded_size: file.decoded_size,
                        chunk_start,
                        chunk_count,
                        flags,
                    },
                ));
            }
        }

        file_records.sort_by(|(a, _), (b, _)| a.cmp(b));

        // Encode, compress, and optionally encrypt the finalized flat index, appending to Volume 0.
        let volume_count = u32::try_from(volumes.len())
            .map_err(|_| HdpError::InvalidFormat("too many volumes".into()))?;
        let index_offset = volumes[0].len() as u64;
        let (vol0_header, stored_index) = finalize_index_payload(
            &file_records,
            &flat_chunks,
            package_id,
            volume_count,
            index_offset,
            crypto.as_ref(),
        )?;
        if options
            .max_volume_size
            .is_some_and(|limit| volumes[0].len().saturating_add(stored_index.len()) > limit)
        {
            return Err(HdpError::InvalidFormat(
                "volume zero is too small for bootstrap data and HDP index".into(),
            ));
        }
        volumes[0].extend_from_slice(&stored_index);

        for (volume_index, volume) in volumes.iter_mut().enumerate() {
            let header = if volume_index == 0 {
                vol0_header
            } else {
                continuation_header(volume_index as u32, volume_count, package_id, crypto.as_ref())
            };
            let encoded = encode_header(header);
            volume[..HEADER_SIZE].copy_from_slice(&encoded);
        }

        let index = PackageIndex {
            package_id,
            volume_count,
            encrypted: crypto.is_some(),
            files: file_records.into_iter().collect(),
            chunks: flat_chunks,
        };
        Ok(PackageOutput { index, volumes })
    }
}

pub(crate) fn finalize_index_payload(
    file_records: &[(String, FileEntry)],
    flat_chunks: &[ChunkDescriptor],
    package_id: [u8; 32],
    volume_count: u32,
    index_offset: u64,
    crypto: Option<&ResolvedCrypto>,
) -> Result<(VolumeHeader, Vec<u8>), HdpError> {
    let raw_index = encode_index(file_records, flat_chunks)?;
    let index_checksum = blake3_hash(&raw_index);
    let index_decoded_size = raw_index.len() as u64;
    let (index_compression, compressed_index) = encode(&raw_index, CompressionOptions::default())?;

    let (flags, index_encryption, kdf_id, crypto_salt) = match crypto {
        Some(c) => (HEADER_FLAG_ENCRYPTED, c.method, c.kdf_id, c.salt),
        None => (0, EncryptionMethod::NONE, KdfId::NONE, [0u8; CRYPTO_SALT_SIZE]),
    };

    let mut header = VolumeHeader {
        flags,
        index_compression,
        index_encryption,
        kdf_id,
        volume_index: 0,
        volume_count,
        data_offset: HEADER_SIZE as u64,
        index_offset,
        index_stored_size: 0,
        index_decoded_size,
        package_id,
        index_checksum,
        crypto_salt,
    };

    let stored_index = if let Some(c) = crypto {
        encrypt_index(c.method, &c.master_key, &header, &compressed_index)?
    } else {
        compressed_index
    };
    header.index_stored_size = stored_index.len() as u64;
    Ok((header, stored_index))
}

pub(crate) fn continuation_header(
    volume_index: u32,
    volume_count: u32,
    package_id: [u8; 32],
    crypto: Option<&ResolvedCrypto>,
) -> VolumeHeader {
    let (flags, kdf_id, crypto_salt) = match crypto {
        Some(c) => (HEADER_FLAG_ENCRYPTED, c.kdf_id, c.salt),
        None => (0, KdfId::NONE, [0u8; CRYPTO_SALT_SIZE]),
    };
    VolumeHeader {
        flags,
        index_compression: CompressionMethod::STORED,
        index_encryption: EncryptionMethod::NONE,
        kdf_id,
        volume_index,
        volume_count,
        data_offset: HEADER_SIZE as u64,
        index_offset: 0,
        index_stored_size: 0,
        index_decoded_size: 0,
        package_id,
        index_checksum: [0u8; 32],
        crypto_salt,
    }
}

pub(crate) fn estimate_vol0_index_reserve(
    raw_index_size: usize,
    tag_overhead: usize,
    max_volume_size: Option<usize>,
) -> usize {
    let upper = raw_index_size.saturating_add(tag_overhead);
    let Some(limit) = max_volume_size else {
        return upper;
    };
    // Index is Zstd-compressed; reserve full uncompressed size when small, or half + slack
    // when splitting into very tight volumes so non-bootstrap chunks roll cleanly to volume 1.
    if HEADER_SIZE.saturating_add(upper) <= limit {
        upper
    } else {
        (raw_index_size / 2)
            .saturating_add(96)
            .saturating_add(tag_overhead)
            .min(limit.saturating_sub(HEADER_SIZE))
    }
}

fn prepare_file(
    path: String,
    source: SourceFile,
    options: &PackOptions,
) -> Result<PreparedFile, HdpError> {
    let compression = source.options.compression.unwrap_or(options.compression);
    let mut chunks = Vec::new();
    for raw in source.bytes.chunks(options.chunk_size) {
        let (method, bytes) = encode(raw, compression)?;
        let decoded_size = u32::try_from(raw.len())
            .map_err(|_| HdpError::InvalidFormat("chunk exceeds 4 GiB limit".into()))?;
        chunks.push(PreparedChunk {
            bytes,
            decoded_size,
            checksum: blake3_hash(raw),
            compression: method,
        });
    }
    Ok(PreparedFile {
        path,
        decoded_size: source.bytes.len() as u64,
        bootstrap: source.options.bootstrap,
        chunks,
    })
}

fn package_id(files: &BTreeMap<String, SourceFile>) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"hiraku-hdp-v2-package-id");
    for (path, file) in files {
        hasher.update(&(path.len() as u64).to_le_bytes());
        hasher.update(path.as_bytes());
        hasher.update(&(file.bytes.len() as u64).to_le_bytes());
        hasher.update(&file.bytes);
    }
    *hasher.finalize().as_bytes()
}

pub fn pack_directory(
    root: impl AsRef<Path>,
    options: PackOptions,
) -> Result<PackageOutput, HdpError> {
    pack_directory_with(root, options, |_| FileOptions::default())
}

pub fn pack_directory_with(
    root: impl AsRef<Path>,
    options: PackOptions,
    mut file_options: impl FnMut(&str) -> FileOptions,
) -> Result<PackageOutput, HdpError> {
    let root = root.as_ref();
    let mut paths = Vec::new();
    collect_files(root, &mut paths)?;
    paths.sort();
    let mut builder = PackageBuilder::new();
    for path in paths {
        let relative = path
            .strip_prefix(root)
            .map_err(|_| HdpError::InvalidPath(path.display().to_string()))?
            .to_string_lossy()
            .replace('\\', "/");
        let options = file_options(&relative);
        builder.add_file_with_options(relative, fs::read(path)?, options)?;
    }
    builder.build(options)
}

/// Packs a directory directly into one or more HDP v2 files.
///
/// Only the index and one encoded chunk are retained in memory. Volume headers
/// are reserved up front, chunks stream directly to disk (with optional AEAD
/// encryption and BLAKE3 chunk dedup), and the compressed+encrypted index is
/// appended cleanly to volume zero.
pub fn pack_directory_to(
    root: impl AsRef<Path>,
    output: impl AsRef<Path>,
    options: PackOptions,
) -> Result<WrittenPackage, HdpError> {
    pack_directory_to_with(root, output, options, |_| FileOptions::default())
}

pub fn pack_directory_to_with(
    root: impl AsRef<Path>,
    output: impl AsRef<Path>,
    options: PackOptions,
    mut file_options: impl FnMut(&str) -> FileOptions,
) -> Result<WrittenPackage, HdpError> {
    validate_pack_options(&options)?;
    let crypto = ResolvedCrypto::from_options(options.encryption.as_ref())?;
    let tag_overhead = crypto.as_ref().map_or(0, ResolvedCrypto::tag_overhead);
    let (solid_block_limit, solid_threshold) = effective_solid_limits(&options, tag_overhead);

    let root = root.as_ref();
    let output = output.as_ref();
    let mut source_paths = Vec::new();
    collect_files(root, &mut source_paths)?;
    source_paths.sort();

    let mut files = Vec::with_capacity(source_paths.len());
    for source_path in source_paths {
        let path = source_path
            .strip_prefix(root)
            .map_err(|_| HdpError::InvalidPath(source_path.display().to_string()))?
            .to_string_lossy()
            .replace('\\', "/");
        validate_path(&path)?;
        let decoded_size = source_path.metadata()?.len();
        let chunk_count = chunk_count(decoded_size, options.chunk_size)?;
        files.push(DirectoryFile {
            source_path,
            options: file_options(&path),
            path,
            decoded_size,
            chunk_count,
        });
    }

    let package_id = package_id_from_paths(&files)?;

    // Partition into small-file solid buckets vs regular/empty files.
    let mut boot_solid_buckets: BTreeMap<SolidBucketKey, Vec<DirectoryFile>> = BTreeMap::new();
    let mut normal_solid_buckets: BTreeMap<SolidBucketKey, Vec<DirectoryFile>> = BTreeMap::new();
    let mut boot_regulars: Vec<DirectoryFile> = Vec::new();
    let mut normal_regulars: Vec<DirectoryFile> = Vec::new();
    let mut all_paths: Vec<(&str, usize)> = Vec::with_capacity(files.len());
    let mut est_total_chunks = 0_usize;

    for file in files {
        let is_solid_candidate = solid_threshold > 0
            && file.decoded_size > 0
            && file.decoded_size <= solid_threshold as u64;
        if is_solid_candidate {
            let comp = file.options.compression.unwrap_or(options.compression);
            let bucket = SolidBucketKey::for_file(&file.path, file.options.bootstrap, comp);
            if file.options.bootstrap {
                boot_solid_buckets.entry(bucket).or_default().push(file);
            } else {
                normal_solid_buckets.entry(bucket).or_default().push(file);
            }
        } else if file.options.bootstrap {
            boot_regulars.push(file);
        } else {
            normal_regulars.push(file);
        }
    }
    boot_regulars.sort_by(|a, b| a.path.cmp(&b.path));
    normal_regulars.sort_by(|a, b| a.path.cmp(&b.path));

    // Estimate index size upper bound for Volume 0 reservation.
    for bucket_map in [&boot_solid_buckets, &normal_solid_buckets] {
        for entries in bucket_map.values() {
            let bytes: u64 = entries.iter().map(|f| f.decoded_size).sum();
            let blocks = if solid_block_limit > 0 && bytes > 0 {
                ((bytes as usize) / solid_block_limit) + 1
            } else {
                entries.len()
            };
            est_total_chunks += blocks;
            for f in entries {
                all_paths.push((f.path.as_str(), 1));
            }
        }
    }
    for f in boot_regulars.iter().chain(normal_regulars.iter()) {
        est_total_chunks += f.chunk_count;
        all_paths.push((f.path.as_str(), f.chunk_count));
    }
    let raw_index_size = encoded_index_size(&all_paths, est_total_chunks)?;
    let index_reserve =
        estimate_vol0_index_reserve(raw_index_size, tag_overhead, options.max_volume_size);

    let mut volume = create_volume(output, 0, HEADER_SIZE as u64)?;
    let mut volume_sizes = vec![HEADER_SIZE as u64];
    let mut file_records: Vec<(String, FileEntry)> = Vec::with_capacity(all_paths.len());
    let mut flat_chunks: Vec<ChunkDescriptor> = Vec::with_capacity(est_total_chunks);
    let mut dedup: HashMap<([u8; 32], u32), DedupLocation> = HashMap::new();
    let mut flushed_small_dedup: HashMap<([u8; 32], u32), (u32, u32, bool)> = HashMap::new();
    let mut encoded_chunk = Vec::new();
    let mut raw_chunk_buf = Vec::new();
    let mut copy_buffer = vec![0_u8; 64 * 1024];
    let mut solid_buf = Vec::new();
    let mut small_file_buf = Vec::new();

    // Helper to flush one solid block directly to disk.
    let flush_solid_block = |solid_buf: &mut Vec<u8>,
                                 members: &mut Vec<SolidMember>,
                                 cur_dedup: &mut HashMap<([u8; 32], u32), u32>,
                                 bootstrap: bool,
                                 compression: CompressionOptions,
                                 volume: &mut File,
                                 volume_sizes: &mut Vec<u64>,
                                 flat_chunks: &mut Vec<ChunkDescriptor>,
                                 file_records: &mut Vec<(String, FileEntry)>,
                                 dedup: &mut HashMap<([u8; 32], u32), DedupLocation>,
                                 flushed_small_dedup: &mut HashMap<
        ([u8; 32], u32),
        (u32, u32, bool),
    >|
     -> Result<(), HdpError> {
        if solid_buf.is_empty() {
            return Ok(());
        }
        let decoded_size = u32::try_from(solid_buf.len())
            .map_err(|_| HdpError::InvalidFormat("solid block exceeds 4 GiB limit".into()))?;
        let checksum = blake3_hash(solid_buf);
        let (method, compressed_bytes) = encode(solid_buf, compression)?;
        let label = members
            .first()
            .map_or("solid", |m| m.path.as_str())
            .to_string();

        let flat_idx = u32::try_from(flat_chunks.len())
            .map_err(|_| HdpError::InvalidFormat("too many chunks".into()))?;

        if crypto.is_none()
            && let Some(&existing) = dedup.get(&(checksum, decoded_size))
            && (!bootstrap || existing.volume == 0)
        {
            flat_chunks.push(ChunkDescriptor {
                volume: existing.volume,
                offset: existing.offset,
                stored_size: existing.stored_size,
                decoded_size,
                checksum,
                compression: existing.compression,
                encryption: EncryptionMethod::NONE,
            });
        } else {
            let final_stored_len = compressed_bytes.len().saturating_add(tag_overhead);
            let mut volume_index = volume_sizes.len() - 1;
            let vol0_reserve = if volume_index == 0 && !bootstrap {
                index_reserve
            } else {
                0
            };
            if options.max_volume_size.is_some_and(|limit| {
                volume_sizes[volume_index]
                    .saturating_add(final_stored_len as u64)
                    .saturating_add(vol0_reserve as u64)
                    > limit as u64
            }) {
                if bootstrap {
                    return Err(HdpError::InvalidFormat(format!(
                        "bootstrap data does not fit in volume zero (`{label}`)"
                    )));
                }
                if volume_index > 0
                    && HEADER_SIZE.saturating_add(final_stored_len)
                        > options.max_volume_size.unwrap()
                {
                    return Err(HdpError::InvalidFormat(
                        "encoded chunk exceeds volume capacity; reduce chunk_size".into(),
                    ));
                }
                volume_index += 1;
                volume.flush()?;
                *volume = create_volume(output, volume_index, HEADER_SIZE as u64)?;
                volume_sizes.push(HEADER_SIZE as u64);
            }

            let volume_u32 = u32::try_from(volume_index)
                .map_err(|_| HdpError::InvalidFormat("too many volumes".into()))?;
            let offset = volume_sizes[volume_index];
            volume.seek(SeekFrom::Start(offset))?;

            let (encryption, stored_size) = if let Some(c) = &crypto {
                let encrypted = encrypt_chunk(
                    c.method,
                    &c.master_key,
                    &c.salt,
                    &package_id,
                    volume_u32,
                    flat_idx,
                    method,
                    decoded_size,
                    &compressed_bytes,
                )?;
                volume.write_all(&encrypted)?;
                let sz = u32::try_from(encrypted.len())
                    .map_err(|_| HdpError::InvalidFormat("chunk exceeds 4 GiB limit".into()))?;
                (c.method, sz)
            } else {
                volume.write_all(&compressed_bytes)?;
                let sz = u32::try_from(compressed_bytes.len())
                    .map_err(|_| HdpError::InvalidFormat("chunk exceeds 4 GiB limit".into()))?;
                dedup.entry((checksum, decoded_size)).or_insert(DedupLocation {
                    volume: volume_u32,
                    offset,
                    stored_size: sz,
                    compression: method,
                });
                (EncryptionMethod::NONE, sz)
            };

            volume_sizes[volume_index] = offset
                .checked_add(stored_size as u64)
                .ok_or_else(|| HdpError::InvalidFormat("volume size overflow".into()))?;
            flat_chunks.push(ChunkDescriptor {
                volume: volume_u32,
                offset,
                stored_size,
                decoded_size,
                checksum,
                compression: method,
                encryption,
            });
        }

        let lone_whole = members.len() == 1
            && members[0].offset == 0
            && members[0].decoded_size == decoded_size;
        for m in members.drain(..) {
            let boot_flag = if m.bootstrap { FILE_FLAG_BOOTSTRAP } else { 0 };
            let entry = if lone_whole {
                FileEntry {
                    decoded_size: u64::from(m.decoded_size),
                    chunk_start: flat_idx,
                    chunk_count: 1,
                    flags: boot_flag,
                }
            } else {
                FileEntry {
                    decoded_size: u64::from(m.decoded_size),
                    chunk_start: flat_idx,
                    chunk_count: m.offset,
                    flags: boot_flag | FILE_FLAG_SOLID,
                }
            };
            file_records.push((m.path, entry));
        }
        for (key, off) in cur_dedup.drain() {
            flushed_small_dedup
                .entry(key)
                .or_insert((flat_idx, off, bootstrap));
        }
        solid_buf.clear();
        Ok(())
    };

    // Write bootstrap solid blocks + bootstrap regular files first, then non-bootstrap.
    for (solid_buckets, regular_files) in [
        (boot_solid_buckets, boot_regulars),
        (normal_solid_buckets, normal_regulars),
    ] {
        for (bucket, mut entries) in solid_buckets {
            entries.sort_by(|a, b| solid_sort_key(&a.path).cmp(&solid_sort_key(&b.path)));
            let bootstrap = bucket.bootstrap();
            let compression = bucket.compression();
            let mut cur_members: Vec<SolidMember> = Vec::new();
            let mut cur_dedup: HashMap<([u8; 32], u32), u32> = HashMap::new();

            for file in entries {
                let expected = file.decoded_size as usize;
                small_file_buf.clear();
                let mut source = File::open(&file.source_path)?;
                if source.metadata()?.len() != file.decoded_size {
                    return Err(source_changed(&file.path));
                }
                source.read_to_end(&mut small_file_buf)?;
                if small_file_buf.len() != expected {
                    return Err(source_changed(&file.path));
                }
                let len = expected as u32;
                let file_hash = if crypto.is_none() {
                    Some(blake3_hash(&small_file_buf))
                } else {
                    None
                };

                if let Some(h) = file_hash {
                    if let Some(&off) = cur_dedup.get(&(h, len)) {
                        cur_members.push(SolidMember {
                            path: file.path,
                            bootstrap,
                            offset: off,
                            decoded_size: len,
                        });
                        continue;
                    }
                    if let Some(&(blk_flat_idx, blk_off, blk_boot)) =
                        flushed_small_dedup.get(&(h, len))
                        && (!bootstrap || blk_boot)
                    {
                        let boot_flag = if bootstrap { FILE_FLAG_BOOTSTRAP } else { 0 };
                        file_records.push((
                            file.path,
                            FileEntry {
                                decoded_size: u64::from(len),
                                chunk_start: blk_flat_idx,
                                chunk_count: blk_off,
                                flags: boot_flag | FILE_FLAG_SOLID,
                            },
                        ));
                        continue;
                    }
                }

                if !solid_buf.is_empty()
                    && solid_buf.len().saturating_add(expected) > solid_block_limit
                {
                    flush_solid_block(
                        &mut solid_buf,
                        &mut cur_members,
                        &mut cur_dedup,
                        bootstrap,
                        compression,
                        &mut volume,
                        &mut volume_sizes,
                        &mut flat_chunks,
                        &mut file_records,
                        &mut dedup,
                        &mut flushed_small_dedup,
                    )?;
                }

                let off = u32::try_from(solid_buf.len())
                    .map_err(|_| HdpError::InvalidFormat("solid block exceeds 4 GiB limit".into()))?;
                solid_buf.extend_from_slice(&small_file_buf);
                cur_members.push(SolidMember {
                    path: file.path,
                    bootstrap,
                    offset: off,
                    decoded_size: len,
                });
                if let Some(h) = file_hash {
                    cur_dedup.entry((h, len)).or_insert(off);
                }
            }

            flush_solid_block(
                &mut solid_buf,
                &mut cur_members,
                &mut cur_dedup,
                bootstrap,
                compression,
                &mut volume,
                &mut volume_sizes,
                &mut flat_chunks,
                &mut file_records,
                &mut dedup,
                &mut flushed_small_dedup,
            )?;
        }

        for file in regular_files {
            let mut source = File::open(&file.source_path)?;
            if source.metadata()?.len() != file.decoded_size {
                return Err(source_changed(&file.path));
            }
            let compression = file.options.compression.unwrap_or(options.compression);
            let chunk_start = u32::try_from(flat_chunks.len())
                .map_err(|_| HdpError::InvalidFormat("too many chunks".into()))?;
            let mut file_chunk_count = 0_u32;
            let mut remaining = file.decoded_size;

            while remaining > 0 {
                let decoded_size_u64 = remaining.min(options.chunk_size as u64);
                let decoded_size = u32::try_from(decoded_size_u64)
                    .map_err(|_| HdpError::InvalidFormat("chunk exceeds 4 GiB limit".into()))?;
                let source_offset = file.decoded_size - remaining;
                let mut checksum_reader = ChecksumReader::new((&mut source).take(decoded_size_u64));
                let method = encode_stream(
                    &mut checksum_reader,
                    decoded_size as usize,
                    compression,
                    &mut encoded_chunk,
                )?;
                if checksum_reader.bytes_read != decoded_size_u64 {
                    return Err(source_changed(&file.path));
                }
                let checksum = checksum_reader.finalize();

                // Content-addressed chunk deduplication (unencrypted packages only).
                if crypto.is_none()
                    && let Some(&existing) = dedup.get(&(checksum, decoded_size))
                    && (!file.options.bootstrap || existing.volume == 0)
                {
                    flat_chunks.push(ChunkDescriptor {
                        volume: existing.volume,
                        offset: existing.offset,
                        stored_size: existing.stored_size,
                        decoded_size,
                        checksum,
                        compression: existing.compression,
                        encryption: EncryptionMethod::NONE,
                    });
                    file_chunk_count += 1;
                    remaining -= decoded_size_u64;
                    continue;
                }

                let compressed_len = if method == CompressionMethod::STORED {
                    decoded_size as usize
                } else {
                    encoded_chunk.len()
                };
                let final_stored_len = compressed_len.saturating_add(tag_overhead);

                let mut volume_index = volume_sizes.len() - 1;
                let vol0_reserve = if volume_index == 0 && !file.options.bootstrap {
                    index_reserve
                } else {
                    0
                };
                if options.max_volume_size.is_some_and(|limit| {
                    volume_sizes[volume_index]
                        .saturating_add(final_stored_len as u64)
                        .saturating_add(vol0_reserve as u64)
                        > limit as u64
                }) {
                    if file.options.bootstrap {
                        return Err(HdpError::InvalidFormat(format!(
                            "bootstrap data does not fit in volume zero (`{}`)",
                            file.path
                        )));
                    }
                    if volume_index > 0
                        && HEADER_SIZE.saturating_add(final_stored_len)
                            > options.max_volume_size.unwrap()
                    {
                        return Err(HdpError::InvalidFormat(
                            "encoded chunk exceeds volume capacity; reduce chunk_size".into(),
                        ));
                    }
                    volume_index += 1;
                    volume.flush()?;
                    volume = create_volume(output, volume_index, HEADER_SIZE as u64)?;
                    volume_sizes.push(HEADER_SIZE as u64);
                }

                let volume_u32 = u32::try_from(volume_index)
                    .map_err(|_| HdpError::InvalidFormat("too many volumes".into()))?;
                let flat_idx = u32::try_from(flat_chunks.len())
                    .map_err(|_| HdpError::InvalidFormat("too many chunks".into()))?;
                let offset = volume_sizes[volume_index];
                volume.seek(SeekFrom::Start(offset))?;

                let (encryption, stored_size) = if let Some(c) = &crypto {
                    let payload_slice: &[u8] = if method == CompressionMethod::STORED {
                        raw_chunk_buf.resize(decoded_size as usize, 0);
                        source.seek(SeekFrom::Start(source_offset))?;
                        source.read_exact(&mut raw_chunk_buf)?;
                        &raw_chunk_buf
                    } else {
                        &encoded_chunk
                    };
                    let encrypted = encrypt_chunk(
                        c.method,
                        &c.master_key,
                        &c.salt,
                        &package_id,
                        volume_u32,
                        flat_idx,
                        method,
                        decoded_size,
                        payload_slice,
                    )?;
                    volume.write_all(&encrypted)?;
                    let sz = u32::try_from(encrypted.len())
                        .map_err(|_| HdpError::InvalidFormat("chunk exceeds 4 GiB limit".into()))?;
                    (c.method, sz)
                } else {
                    if method == CompressionMethod::STORED {
                        source.seek(SeekFrom::Start(source_offset))?;
                        copy_exact(
                            &mut source,
                            &mut volume,
                            decoded_size_u64,
                            &mut copy_buffer,
                            &file.path,
                        )?;
                    } else {
                        volume.write_all(&encoded_chunk)?;
                    }
                    let sz = u32::try_from(compressed_len)
                        .map_err(|_| HdpError::InvalidFormat("chunk exceeds 4 GiB limit".into()))?;
                    dedup.entry((checksum, decoded_size)).or_insert(DedupLocation {
                        volume: volume_u32,
                        offset,
                        stored_size: sz,
                        compression: method,
                    });
                    (EncryptionMethod::NONE, sz)
                };

                volume_sizes[volume_index] = offset
                    .checked_add(stored_size as u64)
                    .ok_or_else(|| HdpError::InvalidFormat("volume size overflow".into()))?;
                flat_chunks.push(ChunkDescriptor {
                    volume: volume_u32,
                    offset,
                    stored_size,
                    decoded_size,
                    checksum,
                    compression: method,
                    encryption,
                });
                file_chunk_count += 1;
                remaining -= decoded_size_u64;
            }

            let flags = if file.options.bootstrap {
                FILE_FLAG_BOOTSTRAP
            } else {
                0
            };
            file_records.push((
                file.path,
                FileEntry {
                    decoded_size: file.decoded_size,
                    chunk_start,
                    chunk_count: file_chunk_count,
                    flags,
                },
            ));
        }
    }

    file_records.sort_by(|(a, _), (b, _)| a.cmp(b));

    volume.flush()?;
    drop(volume);

    let volume_count = u32::try_from(volume_sizes.len())
        .map_err(|_| HdpError::InvalidFormat("too many volumes".into()))?;
    let index_offset = volume_sizes[0];
    let (vol0_header, stored_index) = finalize_index_payload(
        &file_records,
        &flat_chunks,
        package_id,
        volume_count,
        index_offset,
        crypto.as_ref(),
    )?;
    let vol0_final_size = index_offset
        .checked_add(stored_index.len() as u64)
        .ok_or_else(|| HdpError::InvalidFormat("volume zero size overflow".into()))?;
    if options
        .max_volume_size
        .is_some_and(|limit| vol0_final_size > limit as u64)
    {
        return Err(HdpError::InvalidFormat(
            "volume zero is too small for bootstrap data and HDP index".into(),
        ));
    }
    volume_sizes[0] = vol0_final_size;

    for (volume_index, size) in volume_sizes.iter().enumerate() {
        let mut volume = fs::OpenOptions::new()
            .write(true)
            .open(volume_path(output, volume_index))?;
        volume.seek(SeekFrom::Start(0))?;
        let header = if volume_index == 0 {
            vol0_header
        } else {
            continuation_header(volume_index as u32, volume_count, package_id, crypto.as_ref())
        };
        volume.write_all(&encode_header(header))?;
        if volume_index == 0 {
            volume.seek(SeekFrom::Start(index_offset))?;
            volume.write_all(&stored_index)?;
        }
        volume.set_len(*size)?;
        volume.flush()?;
    }
    remove_stale_volumes(output, volume_sizes.len())?;

    Ok(WrittenPackage {
        index: PackageIndex {
            package_id,
            volume_count,
            encrypted: crypto.is_some(),
            files: file_records.into_iter().collect(),
            chunks: flat_chunks,
        },
        volume_sizes,
    })
}

struct DirectoryFile {
    source_path: PathBuf,
    path: String,
    decoded_size: u64,
    chunk_count: usize,
    options: FileOptions,
}

fn validate_pack_options(options: &PackOptions) -> Result<(), HdpError> {
    if options.chunk_size == 0 {
        return Err(HdpError::InvalidFormat(
            "writer chunk size cannot be zero".into(),
        ));
    }
    if u32::try_from(options.chunk_size).is_err() {
        return Err(HdpError::InvalidFormat(
            "writer chunk size exceeds 4 GiB limit".into(),
        ));
    }
    if u32::try_from(options.solid_block_size).is_err() {
        return Err(HdpError::InvalidFormat(
            "solid block size exceeds 4 GiB limit".into(),
        ));
    }
    if u32::try_from(options.solid_file_threshold).is_err() {
        return Err(HdpError::InvalidFormat(
            "solid file threshold exceeds 4 GiB limit".into(),
        ));
    }
    Ok(())
}

fn chunk_count(size: u64, chunk_size: usize) -> Result<usize, HdpError> {
    if size == 0 {
        return Ok(0);
    }
    let chunk_size = chunk_size as u64;
    usize::try_from((size - 1) / chunk_size + 1)
        .map_err(|_| HdpError::InvalidFormat("file has too many chunks".into()))
}

fn package_id_from_paths(files: &[DirectoryFile]) -> Result<[u8; 32], HdpError> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"hiraku-hdp-v2-package-id");
    let mut buffer = vec![0_u8; 64 * 1024];
    for file in files {
        hasher.update(&(file.path.len() as u64).to_le_bytes());
        hasher.update(file.path.as_bytes());
        hasher.update(&file.decoded_size.to_le_bytes());
        let mut source = File::open(&file.source_path)?;
        loop {
            let read = source.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
        }
    }
    Ok(*hasher.finalize().as_bytes())
}

struct ChecksumReader<R> {
    inner: R,
    hasher: blake3::Hasher,
    bytes_read: u64,
}

impl<R> ChecksumReader<R> {
    fn new(inner: R) -> Self {
        Self {
            inner,
            hasher: blake3::Hasher::new(),
            bytes_read: 0,
        }
    }

    fn finalize(self) -> [u8; 32] {
        *self.hasher.finalize().as_bytes()
    }
}

impl<R: Read> Read for ChecksumReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(buffer)?;
        self.hasher.update(&buffer[..read]);
        self.bytes_read += read as u64;
        Ok(read)
    }
}

fn copy_exact(
    source: &mut File,
    destination: &mut File,
    mut remaining: u64,
    buffer: &mut [u8],
    path: &str,
) -> Result<(), HdpError> {
    while remaining > 0 {
        let requested = remaining.min(buffer.len() as u64) as usize;
        let read = source.read(&mut buffer[..requested])?;
        if read == 0 {
            return Err(source_changed(path));
        }
        destination.write_all(&buffer[..read])?;
        remaining -= read as u64;
    }
    Ok(())
}

fn create_volume(path: &Path, index: usize, data_offset: u64) -> Result<File, HdpError> {
    let path = volume_path(path, index);
    let mut file = File::create(path)?;
    file.set_len(data_offset)?;
    file.seek(SeekFrom::Start(data_offset))?;
    Ok(file)
}

fn volume_path(path: &Path, index: usize) -> PathBuf {
    if index == 0 {
        path.to_path_buf()
    } else {
        PathBuf::from(format!("{}.{index:03}", path.display()))
    }
}

fn source_changed(path: &str) -> HdpError {
    HdpError::InvalidFormat(format!("source file changed while packing (`{path}`)"))
}

fn collect_files(directory: &Path, output: &mut Vec<PathBuf>) -> Result<(), HdpError> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_name() == ".DS_Store" || entry.file_name() == ".hiraku-editor.hson" {
            continue;
        }
        if entry.file_type()?.is_dir() {
            collect_files(&path, output)?;
        } else if entry.file_type()?.is_file() {
            output.push(path);
        }
    }
    Ok(())
}

pub fn write_package(path: impl AsRef<Path>, package: &PackageOutput) -> Result<(), HdpError> {
    let path = path.as_ref();
    for (index, volume) in package.volumes.iter().enumerate() {
        let volume_path = volume_path(path, index);
        fs::write(volume_path, volume)?;
    }
    remove_stale_volumes(path, package.volumes.len())?;
    Ok(())
}

fn remove_stale_volumes(path: &Path, volume_count: usize) -> Result<(), HdpError> {
    // A bare filename has Some("") as its parent, not None. Reading that
    // empty directory fails after all volumes have already been written.
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
        return Ok(());
    };
    let prefix = format!("{file_name}.");
    for entry in fs::read_dir(parent)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let name = entry.file_name();
        let Some(suffix) = name.to_str().and_then(|name| name.strip_prefix(&prefix)) else {
            continue;
        };
        if suffix.is_empty() || !suffix.bytes().all(|byte| byte.is_ascii_digit()) {
            continue;
        }
        let Ok(index) = suffix.parse::<usize>() else {
            continue;
        };
        if index == 0 || index >= volume_count {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            Arc,
            atomic::{AtomicU64, Ordering},
        },
        time::{SystemTime, UNIX_EPOCH},
    };

    use crate::{Archive, HdpKey};

    use super::*;

    #[test]
    #[cfg(unix)]
    fn authorized_volume_handles_read_after_unlink_without_shared_seek_cursors() {
        use std::io::{Seek, SeekFrom};
        let directory = TestDirectory::new();
        // Distinct bytes per 256-byte chunk so chunk deduplication does not collapse to one volume.
        let payload = (0..4096_usize)
            .map(|i| ((i * 131 + (i >> 8) * 37) & 0xff) as u8)
            .collect::<Vec<_>>();
        let mut builder = PackageBuilder::new();
        builder
            .add_file("alice.bin", payload.clone())
            .expect("synthetic asset");
        let package = builder
            .build(PackOptions {
                chunk_size: 256,
                max_volume_size: Some(1024),
                compression: CompressionOptions {
                    method: CompressionMethod::STORED,
                    ..Default::default()
                },
                ..Default::default()
            })
            .expect("split package");
        assert!(package.volumes.len() > 1);
        let mut files = Vec::new();
        for (index, bytes) in package.volumes.iter().enumerate() {
            let path = directory.path.join(format!("document-{index}"));
            fs::write(&path, bytes).expect("fixture volume");
            let mut file = File::open(&path).expect("authorized handle");
            file.seek(SeekFrom::Start(7)).expect("provider cursor");
            files.push(file);
            fs::remove_file(&path).expect("remove fixture path while retaining its handle");
        }
        let mut cursor = files[0].try_clone().expect("shared file description");
        let archive = Archive::open_volume_files(files).expect("open handles, not paths");
        assert!(archive.is_complete());
        assert_eq!(archive.resident_bytes(), 0);
        assert!(archive.is_volume_available(1));
        assert!(!archive.is_volume_available(package.volumes.len() as u32));
        std::thread::scope(|scope| {
            for _ in 0..8 {
                let archive = archive.clone();
                let payload = &payload;
                scope.spawn(move || {
                    for _ in 0..10 {
                        assert_eq!(
                            archive
                                .read_file("alice.bin")
                                .expect("concurrent range read"),
                            *payload
                        );
                    }
                });
            }
        });
        assert_eq!(
            cursor
                .stream_position()
                .expect("provider cursor remains unchanged"),
            7
        );
        assert!(
            archive
                .provide_volume(0, package.volumes[0].clone().into())
                .is_err()
        );
        assert!(Archive::open_volume_files(Vec::new()).is_err());
    }

    #[test]
    fn explicit_volume_paths_support_document_descriptors_without_filename_conventions() {
        let directory = TestDirectory::new();
        let payload = (0..4096_usize)
            .map(|i| ((i * 131 + (i >> 8) * 37) & 0xff) as u8)
            .collect::<Vec<_>>();
        let mut builder = PackageBuilder::new();
        builder
            .add_file("alice.bin", payload.clone())
            .expect("add synthetic asset");
        let package = builder
            .build(PackOptions {
                chunk_size: 256,
                max_volume_size: Some(1024),
                compression: CompressionOptions {
                    method: CompressionMethod::STORED,
                    ..Default::default()
                },
                ..Default::default()
            })
            .expect("build split fixture");
        assert!(package.volumes.len() > 1);
        let paths = package
            .volumes
            .iter()
            .enumerate()
            .map(|(index, bytes)| {
                let path = directory.path.join(format!("document-{index}"));
                fs::write(&path, bytes).expect("write synthetic document");
                path
            })
            .collect::<Vec<_>>();
        let count = Archive::read_volume_count(&mut package.volumes[0].as_slice())
            .expect("inspect main volume");
        assert_eq!(count as usize, paths.len());
        assert!(Archive::read_volume_count(&mut package.volumes[1].as_slice()).is_err());
        let archive = Archive::open_volume_paths(paths.clone()).expect("open explicit volumes");
        assert_eq!(archive.resident_bytes(), 0);
        assert_eq!(
            archive.read_file("alice.bin").expect("read across volumes"),
            payload
        );
        assert!(Archive::open_volume_paths(paths[..paths.len() - 1].to_vec()).is_err());
        let mut reordered = paths;
        reordered.swap(0, 1);
        assert!(Archive::open_volume_paths(reordered).is_err());
    }

    #[test]
    fn roundtrips_stored_and_zstd_chunks_and_range_reads() {
        let mut builder = PackageBuilder::new();
        builder.add_file("empty.hson", []).unwrap();
        builder
            .add_file("scripts/start.hks", vec![b'a'; 4000])
            .unwrap();
        let noise: Vec<u8> = (0_u8..=255).cycle().take(2048).collect();
        builder
            .add_file_with_options(
                "textures/noise.bin",
                noise.clone(),
                FileOptions {
                    compression: Some(CompressionOptions {
                        method: CompressionMethod::STORED,
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        let package = builder
            .build(PackOptions {
                chunk_size: 512,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(&package.volumes[0][..crate::MAGIC.len()], &crate::MAGIC);
        assert_eq!(crate::HEADER_SIZE, 136);
        let archive = Archive::from_bytes(Arc::<[u8]>::from(package.volumes[0].clone())).unwrap();
        assert_eq!(archive.read_file("empty.hson").unwrap(), b"");
        assert_eq!(
            archive.read_file("scripts/start.hks").unwrap(),
            vec![b'a'; 4000]
        );
        // Range read across chunk boundaries (chunk_size = 512)
        assert_eq!(
            archive.read_file_range("textures/noise.bin", 400..1200).unwrap(),
            &noise[400..1200]
        );
        let start_entry = &archive.index().files["scripts/start.hks"];
        assert_eq!(start_entry.chunk_count, 8);
        assert!(
            archive
                .index()
                .file_chunks(start_entry)
                .iter()
                .all(|chunk| chunk.compression == CompressionMethod::ZSTD)
        );
    }

    #[test]
    fn deduplicates_identical_chunks_across_files_when_unencrypted() {
        let shared = (0_u8..=255).cycle().take(4096).collect::<Vec<_>>();
        let mut builder = PackageBuilder::new();
        builder.add_file("a.bin", shared.clone()).unwrap();
        builder.add_file("b.bin", shared.clone()).unwrap();
        builder.add_file("c.bin", shared.clone()).unwrap();
        let pkg = builder
            .build(PackOptions {
                chunk_size: 1024,
                compression: CompressionOptions {
                    method: CompressionMethod::STORED,
                    ..Default::default()
                },
                ..Default::default()
            })
            .unwrap();
        // 3 files x 4 KiB = 12 KiB logical, but stored payload is only ~4 KiB + header/index!
        assert!(pkg.volumes[0].len() < 6_000, "expected dedup, got {} bytes", pkg.volumes[0].len());
        let archive = Archive::from_bytes(Arc::<[u8]>::from(pkg.volumes[0].clone())).unwrap();
        assert_eq!(archive.read_file("a.bin").unwrap(), shared);
        assert_eq!(archive.read_file("b.bin").unwrap(), shared);
        assert_eq!(archive.read_file("c.bin").unwrap(), shared);
    }

    #[test]
    fn authenticated_encryption_hides_index_and_detects_wrong_key_or_tampering() {
        let secret_path = "scripts/secret_ending.hks";
        let secret_body = b"\"Hero\": \"The secret ending!\"".to_vec();
        let key_pass = HdpKey::passphrase("correct-horse-battery-staple");
        let wrong_pass = HdpKey::passphrase("wrong-passphrase");
        let raw_key = HdpKey::from_hex(
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        )
        .unwrap();

        for (good_key, bad_key) in [(key_pass, wrong_pass), (raw_key.clone(), HdpKey::Raw([0xff; 32]))] {
            let mut builder = PackageBuilder::new();
            builder.add_file(secret_path, secret_body.clone()).unwrap();
            builder
                .add_file("data/blob.bin", (0u8..=255).cycle().take(3000).collect::<Vec<_>>())
                .unwrap();
            let pkg = builder
                .build(PackOptions {
                    chunk_size: 512,
                    max_volume_size: Some(1200),
                    compression: CompressionOptions::default(),
                    encryption: Some(EncryptionOptions::chacha20_poly1305(good_key.clone())),
                    ..Default::default()
                })
                .unwrap();

            // Encrypted index MUST NOT leak plaintext filenames anywhere in Volume 0!
            assert!(
                !pkg.volumes[0]
                    .windows(secret_path.len())
                    .any(|w| w == secret_path.as_bytes()),
                "encrypted volume zero must not contain plaintext filenames"
            );
            assert!(Archive::is_encrypted(&pkg.volumes[0]).unwrap());

            // Opening without a key fails with `MissingEncryptionKey`.
            let volumes: Vec<Arc<[u8]>> = pkg.volumes.iter().cloned().map(Arc::<[u8]>::from).collect();
            assert!(matches!(
                Archive::from_volumes(volumes.clone()),
                Err(HdpError::MissingEncryptionKey)
            ));
            // Opening with the wrong key fails with `DecryptionFailed`.
            assert!(matches!(
                Archive::from_volumes_with_key(volumes.clone(), Some(&bad_key)),
                Err(HdpError::DecryptionFailed(_))
            ));

            // Opening with the right key decrypts index, full files, and partial ranges!
            let archive =
                Archive::from_volumes_with_key(volumes, Some(&good_key)).expect("decrypt archive");
            assert!(archive.index().encrypted);
            assert_eq!(archive.read_file(secret_path).unwrap(), secret_body);
            assert_eq!(
                archive.read_file_range("data/blob.bin", 300..1100).unwrap(),
                &(0u8..=255).cycle().skip(300).take(800).collect::<Vec<_>>()[..]
            );

            // Tampering with 1 byte in encrypted chunk payload is rejected by AEAD authentication.
            let mut tampered = pkg.volumes.clone();
            let last_vol = tampered.len() - 1;
            let pos = HEADER_SIZE + 4;
            tampered[last_vol][pos] ^= 0x01;
            let tampered_arcs: Vec<Arc<[u8]>> =
                tampered.into_iter().map(Arc::<[u8]>::from).collect();
            if let Ok(a) = Archive::from_volumes_with_key(tampered_arcs, Some(&good_key)) {
                let any_err = a.read_file("data/blob.bin").is_err()
                    || a.read_file(secret_path).is_err();
                assert!(any_err, "tampered ciphertext must fail authentication");
            }
        }
    }

    #[test]
    fn rejects_legacy_version_1_packages_cleanly() {
        let mut legacy = vec![0u8; HEADER_SIZE];
        legacy[..4].copy_from_slice(&crate::MAGIC);
        legacy[4..6].copy_from_slice(&1u16.to_le_bytes());
        assert!(matches!(
            Archive::from_bytes(Arc::<[u8]>::from(legacy)),
            Err(HdpError::UnsupportedVersion(1))
        ));
    }

    #[test]
    fn split_volumes_keep_bootstrap_data_in_the_first_volume() {
        let mut builder = PackageBuilder::new();
        builder
            .add_file_with_options(
                "startup.story.hks",
                vec![b's'; 256],
                FileOptions {
                    bootstrap: true,
                    compression: Some(CompressionOptions {
                        method: CompressionMethod::STORED,
                        ..Default::default()
                    }),
                },
            )
            .unwrap();
        builder
            .add_file_with_options(
                "voice/chapter.ogg",
                vec![b'v'; 1500],
                FileOptions {
                    compression: Some(CompressionOptions {
                        method: CompressionMethod::STORED,
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        let package = builder
            .build(PackOptions {
                chunk_size: 300,
                max_volume_size: Some(900),
                ..Default::default()
            })
            .unwrap();
        assert!(package.volumes.len() > 1);
        let startup_entry = &package.index.files["startup.story.hks"];
        assert!(startup_entry.is_bootstrap());
        assert!(
            package
                .index
                .file_chunks(startup_entry)
                .iter()
                .all(|chunk| chunk.volume == 0)
        );
        let streaming = Archive::from_first_volume(Arc::<[u8]>::from(package.volumes[0].clone()))
            .expect("volume zero must open independently");
        assert_eq!(
            streaming.read_file("startup.story.hks").unwrap(),
            vec![b's'; 256]
        );
        assert!(matches!(
            streaming.read_file("voice/chapter.ogg"),
            Err(HdpError::MissingVolume(_))
        ));
        for (volume, bytes) in package.volumes.iter().enumerate().skip(1) {
            streaming
                .provide_volume(volume as u32, Arc::<[u8]>::from(bytes.clone()))
                .expect("streamed volume must validate");
        }
        assert_eq!(
            streaming.read_file("voice/chapter.ogg").unwrap(),
            vec![b'v'; 1500]
        );
        let archive =
            Archive::from_volumes(package.volumes.iter().cloned().map(Arc::<[u8]>::from)).unwrap();
        assert_eq!(
            archive.read_file("voice/chapter.ogg").unwrap(),
            vec![b'v'; 1500]
        );
    }

    #[test]
    fn rejects_parent_path_components() {
        let mut builder = PackageBuilder::new();
        assert!(builder.add_file("../secret", b"no").is_err());
    }

    #[test]
    fn streams_a_split_directory_package_directly_to_disk() {
        let temporary = TestDirectory::new();
        let source = temporary.path.join("source");
        fs::create_dir_all(source.join("scripts")).expect("test source directory must be created");
        fs::create_dir_all(source.join("audio")).expect("test source directory must be created");
        fs::write(source.join("scripts/start.hks"), vec![b's'; 700])
            .expect("bootstrap fixture must be written");
        let audio = (0_u8..=255).cycle().take(2400).collect::<Vec<_>>();
        fs::write(source.join("audio/track.bin"), &audio).expect("stored fixture must be written");
        let output = temporary.path.join("content.hdp");

        let written = pack_directory_to_with(
            &source,
            &output,
            PackOptions {
                chunk_size: 256,
                max_volume_size: Some(1200),
                ..Default::default()
            },
            |path| FileOptions {
                bootstrap: path.ends_with(".hks"),
                compression: path.ends_with(".bin").then_some(CompressionOptions {
                    method: CompressionMethod::STORED,
                    ..Default::default()
                }),
            },
        )
        .expect("streaming package must be written");

        assert!(written.volume_count() > 1);
        let start_entry = &written.index.files["scripts/start.hks"];
        assert!(
            written
                .index
                .file_chunks(start_entry)
                .iter()
                .all(|chunk| chunk.volume == 0)
        );
        assert_eq!(
            written.stored_size(),
            written
                .volume_sizes
                .iter()
                .enumerate()
                .map(|(index, _)| fs::metadata(volume_path(&output, index)).unwrap().len())
                .sum::<u64>()
        );

        let archive = Archive::open(&output).expect("streamed package must reopen");
        assert_eq!(
            archive.resident_bytes(),
            0,
            "opening a local package must not retain payloads"
        );
        assert_eq!(
            archive
                .read_file("scripts/start.hks")
                .expect("bootstrap file must decode"),
            vec![b's'; 700]
        );
        assert_eq!(
            archive
                .read_file("audio/track.bin")
                .expect("stored file must decode"),
            audio
        );
        assert_eq!(
            archive.resident_bytes(),
            0,
            "decoded reads must not populate a permanent volume cache"
        );
    }

    #[test]
    fn solid_blocks_pack_small_files_with_dedup_encryption_and_concurrent_cache() {
        let mut builder = PackageBuilder::new();
        let mut expected = Vec::new();
        for i in 0..300_usize {
            let path = format!("descriptors/item_{i:03}.texture.hson");
            let body = format!(
                ".{{ image: \"art/item_{i:03}.png\", width: 1280, height: 720, mipmaps: false }}\n"
            )
            .into_bytes();
            builder
                .add_file_with_options(
                    path.clone(),
                    body.clone(),
                    FileOptions {
                        bootstrap: i < 30,
                        ..Default::default()
                    },
                )
                .unwrap();
            expected.push((path, body));
        }
        // Duplicate small files across folders should deduplicate inside the shared solid block.
        let shared_small = b".{ speaker: \"Narrator\", style: \"default\" }\n".to_vec();
        for i in 0..25_usize {
            let path = format!("scripts/dup_{i:02}.hson");
            builder.add_file(path.clone(), shared_small.clone()).unwrap();
            expected.push((path, shared_small.clone()));
        }
        // Large file above `solid_file_threshold` stays independently chunked.
        let large: Vec<u8> = (0..90_000_usize).map(|i| ((i * 53) & 0xff) as u8).collect();
        builder.add_file("audio/bgm.ogg", large.clone()).unwrap();

        let pkg = builder.build(PackOptions::default()).unwrap();
        // 325 small files collapse into 2 solid chunks + 1 regular chunk for `audio/bgm.ogg` = 3 chunks total!
        assert_eq!(
            pkg.index.chunks.len(),
            3,
            "expected 2 solid chunks + 1 large chunk, got {}",
            pkg.index.chunks.len()
        );
        assert!(pkg.index.files["descriptors/item_000.texture.hson"].is_solid());
        assert!(pkg.index.files["descriptors/item_000.texture.hson"].is_bootstrap());
        assert!(pkg.index.files["scripts/dup_00.hson"].is_solid());
        assert!(!pkg.index.files["audio/bgm.ogg"].is_solid());
        // All 25 duplicate files share the exact same solid chunk and byte offset!
        let first_dup = &pkg.index.files["scripts/dup_00.hson"];
        for i in 1..25_usize {
            let other = &pkg.index.files[&format!("scripts/dup_{i:02}.hson")];
            assert_eq!(other.chunk_start, first_dup.chunk_start);
            assert_eq!(other.chunk_count, first_dup.chunk_count);
        }

        let archive = Archive::from_bytes(Arc::<[u8]>::from(pkg.volumes[0].clone())).unwrap();
        std::thread::scope(|scope| {
            for _ in 0..4 {
                let archive = archive.clone();
                let expected = &expected;
                let large = &large;
                scope.spawn(move || {
                    for (path, body) in expected {
                        assert_eq!(archive.read_file(path).unwrap(), *body);
                    }
                    assert_eq!(archive.read_file("audio/bgm.ogg").unwrap(), *large);
                    assert_eq!(
                        archive
                            .read_file_range("descriptors/item_150.texture.hson", 5..25)
                            .unwrap(),
                        &expected[150].1[5..25]
                    );
                });
            }
        });

        // Also verify `pack_directory_to_with` with encrypted solid blocks on disk!
        let dir = TestDirectory::new();
        let src = dir.path.join("src");
        fs::create_dir_all(src.join("descriptors")).unwrap();
        for (path, body) in expected.iter().take(80) {
            let abs = src.join(path);
            fs::create_dir_all(abs.parent().unwrap()).unwrap();
            fs::write(&abs, body).unwrap();
        }
        let key = HdpKey::passphrase("solid-encrypted-test");
        let out = dir.path.join("solid_enc.hdp");
        let written = pack_directory_to_with(
            &src,
            &out,
            PackOptions {
                encryption: Some(EncryptionOptions::chacha20_poly1305(key.clone())),
                ..Default::default()
            },
            |p| FileOptions {
                bootstrap: p.contains("00"),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(written.index.chunks.len() <= 2);
        let enc_archive = Archive::open_with_key(&out, Some(&key)).unwrap();
        for (path, body) in expected.iter().take(80) {
            assert_eq!(enc_archive.read_file(path).unwrap(), *body);
        }
    }

    static TEST_DIRECTORY_ID: AtomicU64 = AtomicU64::new(0);

    pub(super) struct TestDirectory {
        pub(super) path: PathBuf,
    }

    impl TestDirectory {
        pub(super) fn new() -> Self {
            let timestamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("test clock must follow the Unix epoch")
                .as_nanos();
            let id = TEST_DIRECTORY_ID.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "hiraku-hdp-streaming-{}-{timestamp}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("test directory must be created");
            Self { path }
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}
