use std::collections::BTreeMap;

use zerocopy::{
    FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned,
    byteorder::little_endian::{U16, U32, U64},
};

use crate::{
    CompressionMethod, EncryptionMethod, HdpError,
    crypto::{CRYPTO_SALT_SIZE, KdfId},
};

pub const MAGIC: [u8; 4] = *b"HDP\0";
pub const FORMAT_VERSION: u16 = 2;
pub const HEADER_SIZE: usize = size_of::<WireVolumeHeader>();
pub const FILE_FLAG_BOOTSTRAP: u32 = 1 << 0;
/// Marks a small file packed as a byte slice inside a shared solid chunk.
/// When set: `chunk_start` is the shared chunk index in `PackageIndex.chunks`,
/// and `chunk_count` stores the byte offset within that decoded chunk.
pub const FILE_FLAG_SOLID: u32 = 1 << 1;
pub const HEADER_FLAG_ENCRYPTED: u32 = 1 << 0;

pub(crate) const WIRE_CHUNK_SIZE: usize = size_of::<WireChunkDescriptor>();

#[derive(FromBytes, IntoBytes, KnownLayout, Immutable, Unaligned)]
#[repr(C)]
struct WireVolumeHeader {
    magic: [u8; 4],
    version: U16,
    header_size: U16,
    flags: U32,
    index_compression: u8,
    index_encryption: u8,
    kdf_id: u8,
    _reserved: u8,
    volume_index: U32,
    volume_count: U32,
    data_offset: U64,
    index_offset: U64,
    index_stored_size: U64,
    index_decoded_size: U64,
    package_id: [u8; 32],
    index_checksum: [u8; 32],
    crypto_salt: [u8; CRYPTO_SALT_SIZE],
}

const _: () = assert!(HEADER_SIZE == 136);

#[derive(FromBytes, IntoBytes, KnownLayout, Immutable, Unaligned)]
#[repr(C)]
struct WireChunkDescriptor {
    volume: U32,
    compression: u8,
    encryption: u8,
    _reserved: [u8; 2],
    offset: U64,
    stored_size: U32,
    decoded_size: U32,
    checksum: [u8; 32],
}

const _: () = assert!(WIRE_CHUNK_SIZE == 56);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChunkDescriptor {
    pub volume: u32,
    pub offset: u64,
    pub stored_size: u32,
    pub decoded_size: u32,
    pub checksum: [u8; 32],
    pub compression: CompressionMethod,
    pub encryption: EncryptionMethod,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEntry {
    pub decoded_size: u64,
    pub chunk_start: u32,
    pub chunk_count: u32,
    pub flags: u32,
}

impl FileEntry {
    pub fn is_bootstrap(&self) -> bool {
        (self.flags & FILE_FLAG_BOOTSTRAP) != 0
    }

    /// Returns `true` when this file is packed as a slice inside a shared solid chunk.
    pub fn is_solid(&self) -> bool {
        (self.flags & FILE_FLAG_SOLID) != 0
    }

    /// Returns the byte offset inside the shared solid chunk when `is_solid()` is `true`.
    pub fn solid_offset(&self) -> Option<u32> {
        self.is_solid().then_some(self.chunk_count)
    }
}

/// Flat, memory-compact HDP v2 index: all chunk descriptors live in a single contiguous `Vec`
/// and paths are stored once as `BTreeMap` keys (zero per-file `Vec` allocations or path clones).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageIndex {
    pub package_id: [u8; 32],
    pub volume_count: u32,
    pub encrypted: bool,
    pub files: BTreeMap<String, FileEntry>,
    pub chunks: Vec<ChunkDescriptor>,
}

impl PackageIndex {
    /// Returns the slice of chunks backing `entry` (1 shared chunk for solid-packed small files).
    pub fn file_chunks(&self, entry: &FileEntry) -> &[ChunkDescriptor] {
        let start = entry.chunk_start as usize;
        let len = if entry.is_solid() {
            1
        } else {
            entry.chunk_count as usize
        };
        &self.chunks[start..start + len]
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct VolumeHeader {
    pub flags: u32,
    pub index_compression: CompressionMethod,
    pub index_encryption: EncryptionMethod,
    pub kdf_id: KdfId,
    pub volume_index: u32,
    pub volume_count: u32,
    pub data_offset: u64,
    pub index_offset: u64,
    pub index_stored_size: u64,
    pub index_decoded_size: u64,
    pub package_id: [u8; 32],
    pub index_checksum: [u8; 32],
    pub crypto_salt: [u8; CRYPTO_SALT_SIZE],
}

impl VolumeHeader {
    pub fn is_encrypted(&self) -> bool {
        (self.flags & HEADER_FLAG_ENCRYPTED) != 0
            || self.index_encryption != EncryptionMethod::NONE
    }
}

pub(crate) fn blake3_hash(bytes: &[u8]) -> [u8; 32] {
    *blake3::hash(bytes).as_bytes()
}

pub(crate) fn encode_header(header: VolumeHeader) -> [u8; HEADER_SIZE] {
    let wire = WireVolumeHeader {
        magic: MAGIC,
        version: U16::new(FORMAT_VERSION),
        header_size: U16::new(HEADER_SIZE as u16),
        flags: U32::new(header.flags),
        index_compression: header.index_compression.id(),
        index_encryption: header.index_encryption.id(),
        kdf_id: header.kdf_id.id(),
        _reserved: 0,
        volume_index: U32::new(header.volume_index),
        volume_count: U32::new(header.volume_count),
        data_offset: U64::new(header.data_offset),
        index_offset: U64::new(header.index_offset),
        index_stored_size: U64::new(header.index_stored_size),
        index_decoded_size: U64::new(header.index_decoded_size),
        package_id: header.package_id,
        index_checksum: header.index_checksum,
        crypto_salt: header.crypto_salt,
    };
    wire.as_bytes()
        .try_into()
        .expect("wire HDP v2 header size must equal HEADER_SIZE")
}

pub(crate) fn decode_header(bytes: &[u8]) -> Result<VolumeHeader, HdpError> {
    let (wire, _) = WireVolumeHeader::read_from_prefix(bytes)
        .map_err(|_| HdpError::InvalidFormat("truncated volume header".into()))?;
    if wire.magic != MAGIC {
        return Err(HdpError::InvalidFormat("incorrect magic".into()));
    }
    let version = wire.version.get();
    if version != FORMAT_VERSION {
        return Err(HdpError::UnsupportedVersion(version));
    }
    let header_size = wire.header_size.get() as usize;
    if header_size != HEADER_SIZE {
        return Err(HdpError::InvalidFormat(format!(
            "unexpected header size {header_size}"
        )));
    }
    Ok(VolumeHeader {
        flags: wire.flags.get(),
        index_compression: CompressionMethod::from_id(wire.index_compression),
        index_encryption: EncryptionMethod::from_id(wire.index_encryption),
        kdf_id: KdfId::from_id(wire.kdf_id),
        volume_index: wire.volume_index.get(),
        volume_count: wire.volume_count.get(),
        data_offset: wire.data_offset.get(),
        index_offset: wire.index_offset.get(),
        index_stored_size: wire.index_stored_size.get(),
        index_decoded_size: wire.index_decoded_size.get(),
        package_id: wire.package_id,
        index_checksum: wire.index_checksum,
        crypto_salt: wire.crypto_salt,
    })
}

/// Exact uncompressed byte size of the v2 flat binary index.
pub(crate) fn encoded_index_size(
    files: &[(&str, usize)],
    total_chunks: usize,
) -> Result<usize, HdpError> {
    let mut size = 8_usize; // file_count (u32) + chunk_count (u32)
    for (path, _) in files {
        let path_len =
            u32::try_from(path.len()).map_err(|_| HdpError::InvalidPath((*path).to_string()))?
                as usize;
        // path_len (4) + path + decoded_size (8) + chunk_start (4) + chunk_count (4) + flags (4)
        size = size
            .checked_add(4 + path_len + 8 + 4 + 4 + 4)
            .ok_or_else(|| HdpError::InvalidFormat("index is too large".into()))?;
    }
    let chunk_bytes = total_chunks
        .checked_mul(WIRE_CHUNK_SIZE)
        .ok_or_else(|| HdpError::InvalidFormat("chunk table size overflow".into()))?;
    size.checked_add(chunk_bytes)
        .ok_or_else(|| HdpError::InvalidFormat("index is too large".into()))
}

pub(crate) fn encode_index(
    files: &[(String, FileEntry)],
    chunks: &[ChunkDescriptor],
) -> Result<Vec<u8>, HdpError> {
    let file_count =
        u32::try_from(files.len()).map_err(|_| HdpError::InvalidFormat("too many files".into()))?;
    let chunk_count = u32::try_from(chunks.len())
        .map_err(|_| HdpError::InvalidFormat("too many chunks".into()))?;
    let approx = encoded_index_size(
        &files
            .iter()
            .map(|(p, e)| (p.as_str(), e.chunk_count as usize))
            .collect::<Vec<_>>(),
        chunks.len(),
    )?;
    let mut output = Vec::with_capacity(approx);
    push_u32(&mut output, file_count);
    push_u32(&mut output, chunk_count);

    for (path, entry) in files {
        let path_len =
            u32::try_from(path.len()).map_err(|_| HdpError::InvalidPath(path.clone()))?;
        push_u32(&mut output, path_len);
        output.extend_from_slice(path.as_bytes());
        push_u64(&mut output, entry.decoded_size);
        push_u32(&mut output, entry.chunk_start);
        push_u32(&mut output, entry.chunk_count);
        push_u32(&mut output, entry.flags);
    }

    for chunk in chunks {
        let wire = WireChunkDescriptor {
            volume: U32::new(chunk.volume),
            compression: chunk.compression.id(),
            encryption: chunk.encryption.id(),
            _reserved: [0, 0],
            offset: U64::new(chunk.offset),
            stored_size: U32::new(chunk.stored_size),
            decoded_size: U32::new(chunk.decoded_size),
            checksum: chunk.checksum,
        };
        output.extend_from_slice(wire.as_bytes());
    }

    Ok(output)
}

pub(crate) fn decode_index(
    bytes: &[u8],
    package_id: [u8; 32],
    volume_count: u32,
    encrypted: bool,
) -> Result<PackageIndex, HdpError> {
    let mut cursor = SliceCursor::new(bytes);
    let file_count = cursor.u32()? as usize;
    let total_chunks = cursor.u32()? as usize;
    let mut files = BTreeMap::new();

    for _ in 0..file_count {
        let path_len = cursor.u32()? as usize;
        let path = std::str::from_utf8(cursor.take(path_len)?)
            .map_err(|_| HdpError::InvalidFormat("file path is not UTF-8".into()))?
            .to_string();
        validate_path(&path)?;
        let decoded_size = cursor.u64()?;
        let chunk_start = cursor.u32()?;
        let chunk_count = cursor.u32()?;
        let flags = cursor.u32()?;
        let is_solid = (flags & FILE_FLAG_SOLID) != 0;
        if is_solid {
            if (chunk_start as usize) >= total_chunks {
                return Err(HdpError::InvalidFormat(format!(
                    "solid file `{path}` chunk index exceeds chunk table"
                )));
            }
            if decoded_size == 0 {
                return Err(HdpError::InvalidFormat(format!(
                    "empty file `{path}` cannot be marked solid"
                )));
            }
        } else {
            let end = (chunk_start as usize)
                .checked_add(chunk_count as usize)
                .ok_or_else(|| HdpError::InvalidFormat("file chunk range overflow".into()))?;
            if end > total_chunks {
                return Err(HdpError::InvalidFormat(format!(
                    "file `{path}` chunk range exceeds chunk table"
                )));
            }
        }
        let entry = FileEntry {
            decoded_size,
            chunk_start,
            chunk_count,
            flags,
        };
        if files.insert(path.clone(), entry).is_some() {
            return Err(HdpError::DuplicatePath(path));
        }
    }

    let chunk_bytes_len = total_chunks
        .checked_mul(WIRE_CHUNK_SIZE)
        .ok_or_else(|| HdpError::InvalidFormat("chunk table size overflow".into()))?;
    let raw_chunks = cursor.take(chunk_bytes_len)?;
    if !cursor.is_empty() {
        return Err(HdpError::InvalidFormat("trailing bytes in index".into()));
    }

    let wire_chunks = <[WireChunkDescriptor]>::ref_from_bytes(raw_chunks)
        .map_err(|_| HdpError::InvalidFormat("malformed chunk table".into()))?;
    let mut chunks = Vec::with_capacity(total_chunks);
    for w in wire_chunks {
        chunks.push(ChunkDescriptor {
            volume: w.volume.get(),
            offset: w.offset.get(),
            stored_size: w.stored_size.get(),
            decoded_size: w.decoded_size.get(),
            checksum: w.checksum,
            compression: CompressionMethod::from_id(w.compression),
            encryption: EncryptionMethod::from_id(w.encryption),
        });
    }

    Ok(PackageIndex {
        package_id,
        volume_count,
        encrypted,
        files,
        chunks,
    })
}

pub(crate) fn validate_path(path: &str) -> Result<(), HdpError> {
    if path.is_empty()
        || path.starts_with('/')
        || path.contains('\\')
        || path
            .split('/')
            .any(|part| part.is_empty() || matches!(part, "." | ".."))
    {
        return Err(HdpError::InvalidPath(path.to_string()));
    }
    Ok(())
}

fn push_u32(output: &mut Vec<u8>, value: u32) {
    output.extend_from_slice(&value.to_le_bytes());
}

fn push_u64(output: &mut Vec<u8>, value: u64) {
    output.extend_from_slice(&value.to_le_bytes());
}

struct SliceCursor<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> SliceCursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], HdpError> {
        let end = self
            .offset
            .checked_add(len)
            .ok_or_else(|| HdpError::InvalidFormat("index offset overflow".into()))?;
        let value = self
            .bytes
            .get(self.offset..end)
            .ok_or_else(|| HdpError::InvalidFormat("truncated index".into()))?;
        self.offset = end;
        Ok(value)
    }

    fn u32(&mut self) -> Result<u32, HdpError> {
        let raw: [u8; 4] = self
            .take(4)?
            .try_into()
            .expect("four-byte slice must convert to an array");
        Ok(u32::from_le_bytes(raw))
    }

    fn u64(&mut self) -> Result<u64, HdpError> {
        let raw: [u8; 8] = self
            .take(8)?
            .try_into()
            .expect("eight-byte slice must convert to an array");
        Ok(u64::from_le_bytes(raw))
    }

    fn is_empty(&self) -> bool {
        self.offset == self.bytes.len()
    }
}
