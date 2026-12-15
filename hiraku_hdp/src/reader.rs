use std::{
    fmt, fs,
    io::Read,
    ops::Range,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

use crate::{
    ChunkDescriptor, EncryptionMethod, HdpError, HdpKey, PackageIndex,
    codec::decode,
    crypto::{CRYPTO_SALT_SIZE, decrypt_chunk, decrypt_index, derive_master_key},
    format::{HEADER_SIZE, VolumeHeader, blake3_hash, decode_header, decode_index},
};

const SOLID_CACHE_CAPACITY: usize = 8;

#[derive(Default)]
struct SolidBlockCache {
    /// Most-recently-used solid block at the back; bounded to `SOLID_CACHE_CAPACITY`.
    entries: Vec<(u32, Arc<[u8]>)>,
}

impl SolidBlockCache {
    fn get(&mut self, flat_chunk_index: u32) -> Option<Arc<[u8]>> {
        let pos = self
            .entries
            .iter()
            .position(|(idx, _)| *idx == flat_chunk_index)?;
        let entry = self.entries.remove(pos);
        let bytes = Arc::clone(&entry.1);
        self.entries.push(entry);
        Some(bytes)
    }

    fn insert(&mut self, flat_chunk_index: u32, bytes: Arc<[u8]>) {
        if let Some(pos) = self
            .entries
            .iter()
            .position(|(idx, _)| *idx == flat_chunk_index)
        {
            self.entries.remove(pos);
        } else if self.entries.len() >= SOLID_CACHE_CAPACITY {
            self.entries.remove(0);
        }
        self.entries.push((flat_chunk_index, bytes));
    }
}

impl fmt::Debug for SolidBlockCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SolidBlockCache")
            .field("cached_blocks", &self.entries.len())
            .finish()
    }
}

#[derive(Clone)]
struct ArchiveCrypto {
    master_key: [u8; 32],
    salt: [u8; CRYPTO_SALT_SIZE],
}

impl fmt::Debug for ArchiveCrypto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ArchiveCrypto")
            .field("master_key", &"[REDACTED]")
            .field("salt", &self.salt)
            .finish()
    }
}

/// An indexed HDP v2 package.
///
/// `open*` caches opened volume handles and performs lock-free positioned reads (`pread`),
/// avoiding per-chunk file opens; `from_*` retains supplied volume bytes for hosts without
/// filesystem access.
#[derive(Clone, Debug)]
pub struct Archive {
    index: PackageIndex,
    volumes: Vec<OnceLock<Arc<[u8]>>>,
    handles: Option<Arc<Vec<fs::File>>>,
    crypto: Option<ArchiveCrypto>,
    solid_cache: Arc<Mutex<SolidBlockCache>>,
}

impl Archive {
    /// Returns `true` if the HDP v2 volume header indicates an encrypted package.
    pub fn is_encrypted(header_bytes: &[u8]) -> Result<bool, HdpError> {
        let header = decode_header(header_bytes)?;
        Ok(header.is_encrypted())
    }

    pub fn open(path: impl AsRef<Path>) -> Result<Self, HdpError> {
        Self::open_with_key(path, None)
    }

    pub fn open_with_key(path: impl AsRef<Path>, key: Option<&HdpKey>) -> Result<Self, HdpError> {
        let path = path.as_ref();
        let count = Self::read_volume_count(&mut fs::File::open(path)?)?;
        let mut files = vec![path.to_path_buf()];
        for volume in 1..count {
            let mut name = path.as_os_str().to_os_string();
            name.push(format!(".{volume:03}"));
            files.push(PathBuf::from(name));
        }
        Self::open_volume_paths_with_key(files, key)
    }

    pub fn read_volume_count(reader: &mut impl Read) -> Result<u32, HdpError> {
        let mut bytes = [0; HEADER_SIZE];
        reader.read_exact(&mut bytes)?;
        let header = decode_header(&bytes)?;
        if header.volume_index != 0 {
            return Err(HdpError::InvalidFormat(
                "select the main HDP volume, not a continuation volume".into(),
            ));
        }
        Ok(header.volume_count)
    }

    pub fn open_volume_paths(files: Vec<PathBuf>) -> Result<Self, HdpError> {
        Self::open_volume_paths_with_key(files, None)
    }

    pub fn open_volume_paths_with_key(
        files: Vec<PathBuf>,
        key: Option<&HdpKey>,
    ) -> Result<Self, HdpError> {
        let first_path = files.first().ok_or(HdpError::MissingVolume(0))?;
        let first_file = fs::File::open(first_path)?;
        let (index, crypto) = Self::read_index_from_file(&first_file, key)?;
        if files.len() != index.volume_count as usize {
            return Err(HdpError::InvalidFormat(
                "provided volume count does not match HDP index".into(),
            ));
        }
        let mut handles = Vec::with_capacity(files.len());
        handles.push(first_file);
        for path in &files[1..] {
            handles.push(fs::File::open(path)?);
        }
        Self::from_opened_handles(handles, index, crypto)
    }

    /// Retains already-authorized volume handles without reopening their paths.
    /// Reads use explicit offsets, so cloned archives do not share a seek cursor.
    pub fn open_volume_files(files: Vec<fs::File>) -> Result<Self, HdpError> {
        Self::open_volume_files_with_key(files, None)
    }

    pub fn open_volume_files_with_key(
        files: Vec<fs::File>,
        key: Option<&HdpKey>,
    ) -> Result<Self, HdpError> {
        let first = files.first().ok_or(HdpError::MissingVolume(0))?;
        let (index, crypto) = Self::read_index_from_file(first, key)?;
        if files.len() != index.volume_count as usize {
            return Err(HdpError::InvalidFormat(
                "provided volume count does not match HDP index".into(),
            ));
        }
        Self::from_opened_handles(files, index, crypto)
    }

    fn from_opened_handles(
        handles: Vec<fs::File>,
        index: PackageIndex,
        crypto: Option<ArchiveCrypto>,
    ) -> Result<Self, HdpError> {
        let archive = Self {
            volumes: (0..index.volume_count).map(|_| OnceLock::new()).collect(),
            index,
            handles: Some(Arc::new(handles)),
            crypto,
            solid_cache: Arc::new(Mutex::new(SolidBlockCache::default())),
        };
        archive.validate_index()?;
        for (position, file) in archive
            .handles
            .as_ref()
            .expect("handle-backed archive")
            .iter()
            .enumerate()
        {
            let mut header = [0; HEADER_SIZE];
            crate::platform::read_exact_at(file, &mut header, 0)?;
            archive.validate_volume_extent(position, &header, file.metadata()?.len())?;
        }
        Ok(archive)
    }

    fn read_index_from_file(
        first: &fs::File,
        key: Option<&HdpKey>,
    ) -> Result<(PackageIndex, Option<ArchiveCrypto>), HdpError> {
        let mut header_bytes = [0; HEADER_SIZE];
        crate::platform::read_exact_at(first, &mut header_bytes, 0)?;
        let header = decode_header(&header_bytes)?;
        let file_len = first.metadata()?.len();
        let index_end = header
            .index_offset
            .checked_add(header.index_stored_size)
            .ok_or_else(|| HdpError::InvalidFormat("index offset overflow".into()))?;
        if index_end > file_len {
            return Err(HdpError::InvalidFormat("truncated package index".into()));
        }
        let stored_len = usize::try_from(header.index_stored_size)
            .map_err(|_| HdpError::InvalidFormat("index is too large".into()))?;
        let mut stored_index = vec![0; stored_len];
        crate::platform::read_exact_at(first, &mut stored_index, header.index_offset)?;
        Self::decode_index_payload(&header, &stored_index, key)
    }

    pub fn from_bytes(bytes: impl Into<Arc<[u8]>>) -> Result<Self, HdpError> {
        Self::from_bytes_with_key(bytes, None)
    }

    pub fn from_bytes_with_key(
        bytes: impl Into<Arc<[u8]>>,
        key: Option<&HdpKey>,
    ) -> Result<Self, HdpError> {
        Self::from_volumes_with_key([bytes.into()], key)
    }

    /// Opens the package index and volume zero without requiring later volumes.
    pub fn from_first_volume(bytes: impl Into<Arc<[u8]>>) -> Result<Self, HdpError> {
        Self::from_first_volume_with_key(bytes, None)
    }

    pub fn from_first_volume_with_key(
        bytes: impl Into<Arc<[u8]>>,
        key: Option<&HdpKey>,
    ) -> Result<Self, HdpError> {
        let first = bytes.into();
        let (index, crypto) = Self::read_index_and_crypto(&first, key)?;
        let volumes = (0..index.volume_count)
            .map(|_| OnceLock::new())
            .collect::<Vec<_>>();
        volumes[0]
            .set(first)
            .expect("volume zero slot must be empty during archive construction");
        let archive = Self {
            index,
            volumes,
            handles: None,
            crypto,
            solid_cache: Arc::new(Mutex::new(SolidBlockCache::default())),
        };
        archive.validate_index()?;
        archive.validate_volume(0)?;
        Ok(archive)
    }

    pub fn from_volumes(volumes: impl IntoIterator<Item = Arc<[u8]>>) -> Result<Self, HdpError> {
        Self::from_volumes_with_key(volumes, None)
    }

    pub fn from_volumes_with_key(
        volumes: impl IntoIterator<Item = Arc<[u8]>>,
        key: Option<&HdpKey>,
    ) -> Result<Self, HdpError> {
        let mut volumes = volumes.into_iter();
        let first = volumes.next().ok_or(HdpError::MissingVolume(0))?;
        let archive = Self::from_first_volume_with_key(first, key)?;
        for (position, volume) in volumes.enumerate() {
            archive.provide_volume((position + 1) as u32, volume)?;
        }
        if !archive.is_complete() {
            return Err(HdpError::MissingVolume(
                archive.first_missing_volume().unwrap_or(0),
            ));
        }
        Ok(archive)
    }

    /// Validates and publishes one physical volume. Each slot can be filled once.
    pub fn provide_volume(&self, position: u32, volume: Arc<[u8]>) -> Result<(), HdpError> {
        if self.handles.is_some() {
            return Err(HdpError::InvalidFormat(
                "cannot publish bytes to a file-backed archive".into(),
            ));
        }
        let slot = self
            .volumes
            .get(position as usize)
            .ok_or(HdpError::MissingVolume(position))?;
        if slot.get().is_some() {
            return Err(HdpError::InvalidFormat(format!(
                "volume {position} was provided more than once"
            )));
        }
        self.validate_volume_bytes(position as usize, &volume)?;
        slot.set(volume).map_err(|_| {
            HdpError::InvalidFormat(format!("volume {position} was provided more than once"))
        })?;
        Ok(())
    }

    pub fn is_volume_available(&self, volume: u32) -> bool {
        if let Some(handles) = &self.handles {
            return (volume as usize) < handles.len();
        }
        self.volumes
            .get(volume as usize)
            .is_some_and(|slot| slot.get().is_some())
    }

    pub fn is_complete(&self) -> bool {
        self.handles.is_some() || self.volumes.iter().all(|volume| volume.get().is_some())
    }

    fn first_missing_volume(&self) -> Option<u32> {
        self.volumes
            .iter()
            .position(|volume| volume.get().is_none())
            .map(|position| position as u32)
    }

    fn expected_salt(&self) -> [u8; CRYPTO_SALT_SIZE] {
        self.crypto
            .as_ref()
            .map_or([0u8; CRYPTO_SALT_SIZE], |c| c.salt)
    }

    fn validate_volume(&self, position: usize) -> Result<(), HdpError> {
        let volume = self.volumes[position]
            .get()
            .ok_or(HdpError::MissingVolume(position as u32))?;
        self.validate_volume_bytes(position, volume)
    }

    fn validate_volume_bytes(&self, position: usize, volume: &[u8]) -> Result<(), HdpError> {
        self.validate_volume_extent(position, volume, volume.len() as u64)
    }

    fn validate_volume_extent(
        &self,
        position: usize,
        volume: &[u8],
        length: u64,
    ) -> Result<(), HdpError> {
        let header = decode_header(volume)?;
        if header.package_id != self.index.package_id {
            return Err(HdpError::InvalidFormat(format!(
                "volume {position} belongs to another package"
            )));
        }
        if header.volume_index != position as u32 {
            return Err(HdpError::InvalidFormat(format!(
                "expected volume {position}, found {}",
                header.volume_index
            )));
        }
        if header.volume_count != self.index.volume_count {
            return Err(HdpError::InvalidFormat(format!(
                "volume {position} has an inconsistent volume count"
            )));
        }
        if header.is_encrypted() != self.index.encrypted {
            return Err(HdpError::InvalidFormat(format!(
                "volume {position} encryption flag does not match package"
            )));
        }
        if header.crypto_salt != self.expected_salt() {
            return Err(HdpError::InvalidFormat(format!(
                "volume {position} crypto salt does not match package"
            )));
        }
        let data_end = if position == 0 {
            if header.data_offset != HEADER_SIZE as u64 {
                return Err(HdpError::InvalidFormat(
                    "volume 0 has an invalid data offset".into(),
                ));
            }
            if header.index_offset < header.data_offset {
                return Err(HdpError::InvalidFormat(
                    "volume 0 index offset precedes data region".into(),
                ));
            }
            let index_end = header
                .index_offset
                .checked_add(header.index_stored_size)
                .ok_or_else(|| HdpError::InvalidFormat("index offset overflow".into()))?;
            if index_end > length {
                return Err(HdpError::InvalidFormat("truncated package index".into()));
            }
            header.index_offset
        } else {
            if header.index_offset != 0
                || header.index_stored_size != 0
                || header.index_decoded_size != 0
                || header.index_checksum != [0u8; 32]
                || header.index_encryption != EncryptionMethod::NONE
            {
                return Err(HdpError::InvalidFormat(format!(
                    "volume {position} unexpectedly contains an index"
                )));
            }
            if header.data_offset < HEADER_SIZE as u64 || header.data_offset > length {
                return Err(HdpError::InvalidFormat(format!(
                    "volume {position} has an invalid data offset"
                )));
            }
            length
        };

        for (chunk_idx, chunk) in self
            .index
            .chunks
            .iter()
            .enumerate()
            .filter(|(_, chunk)| chunk.volume == position as u32)
        {
            if chunk.offset < header.data_offset {
                return Err(HdpError::InvalidFormat(format!(
                    "chunk {chunk_idx} offset overlaps header in volume {position}"
                )));
            }
            let end = chunk
                .offset
                .checked_add(u64::from(chunk.stored_size))
                .ok_or_else(|| {
                    HdpError::InvalidFormat(format!("chunk {chunk_idx} offset overflows"))
                })?;
            if end > data_end {
                return Err(HdpError::InvalidFormat(format!(
                    "chunk {chunk_idx} range is outside volume {position}"
                )));
            }
        }
        Ok(())
    }

    fn validate_index(&self) -> Result<(), HdpError> {
        for (path, file) in &self.index.files {
            if file.is_solid() {
                let chunk = self
                    .index
                    .chunks
                    .get(file.chunk_start as usize)
                    .ok_or_else(|| {
                        HdpError::InvalidFormat(format!(
                            "solid file `{path}` references out-of-range chunk {}",
                            file.chunk_start
                        ))
                    })?;
                if chunk.volume >= self.index.volume_count {
                    return Err(HdpError::InvalidFormat(format!(
                        "solid chunk references missing volume {} for `{path}`",
                        chunk.volume
                    )));
                }
                if file.is_bootstrap() && chunk.volume != 0 {
                    return Err(HdpError::InvalidFormat(format!(
                        "bootstrap file `{path}` chunk is outside volume 0"
                    )));
                }
                if !chunk.compression.is_supported() {
                    return Err(HdpError::UnsupportedCompression(chunk.compression.id()));
                }
                if !chunk.encryption.is_supported() {
                    return Err(HdpError::UnsupportedEncryption(chunk.encryption.id()));
                }
                if chunk.encryption != EncryptionMethod::NONE && self.crypto.is_none() {
                    return Err(HdpError::MissingEncryptionKey);
                }
                let slice_end = u64::from(file.chunk_count)
                    .checked_add(file.decoded_size)
                    .ok_or_else(|| {
                        HdpError::InvalidFormat(format!("solid slice overflows for `{path}`"))
                    })?;
                if slice_end > u64::from(chunk.decoded_size) {
                    return Err(HdpError::InvalidFormat(format!(
                        "solid slice {}..{} exceeds solid chunk size {} for `{path}`",
                        file.chunk_count, slice_end, chunk.decoded_size
                    )));
                }
                continue;
            }

            let mut decoded_size = 0_u64;
            for chunk in self.index.file_chunks(file) {
                if chunk.volume >= self.index.volume_count {
                    return Err(HdpError::InvalidFormat(format!(
                        "chunk references missing volume {} for `{path}`",
                        chunk.volume
                    )));
                }
                if file.is_bootstrap() && chunk.volume != 0 {
                    return Err(HdpError::InvalidFormat(format!(
                        "bootstrap file `{path}` chunk is outside volume 0"
                    )));
                }
                if !chunk.compression.is_supported() {
                    return Err(HdpError::UnsupportedCompression(chunk.compression.id()));
                }
                if !chunk.encryption.is_supported() {
                    return Err(HdpError::UnsupportedEncryption(chunk.encryption.id()));
                }
                if chunk.encryption != EncryptionMethod::NONE && self.crypto.is_none() {
                    return Err(HdpError::MissingEncryptionKey);
                }
                decoded_size = decoded_size
                    .checked_add(u64::from(chunk.decoded_size))
                    .ok_or_else(|| {
                        HdpError::InvalidFormat(format!("decoded size overflows for `{path}`"))
                    })?;
            }
            if decoded_size != file.decoded_size {
                return Err(HdpError::InvalidFormat(format!(
                    "file size does not match its chunks for `{path}`"
                )));
            }
        }
        Ok(())
    }

    pub fn read_index(first_volume: &[u8]) -> Result<PackageIndex, HdpError> {
        Self::read_index_with_key(first_volume, None)
    }

    pub fn read_index_with_key(
        first_volume: &[u8],
        key: Option<&HdpKey>,
    ) -> Result<PackageIndex, HdpError> {
        let (index, _) = Self::read_index_and_crypto(first_volume, key)?;
        Ok(index)
    }

    fn read_index_and_crypto(
        first_volume: &[u8],
        key: Option<&HdpKey>,
    ) -> Result<(PackageIndex, Option<ArchiveCrypto>), HdpError> {
        let header = decode_header(first_volume)?;
        let index_start = usize::try_from(header.index_offset)
            .map_err(|_| HdpError::InvalidFormat("index offset is too large".into()))?;
        let index_len = usize::try_from(header.index_stored_size)
            .map_err(|_| HdpError::InvalidFormat("index is too large".into()))?;
        let index_end = index_start
            .checked_add(index_len)
            .ok_or_else(|| HdpError::InvalidFormat("index offset overflow".into()))?;
        let stored_index = first_volume
            .get(index_start..index_end)
            .ok_or_else(|| HdpError::InvalidFormat("truncated package index".into()))?;
        Self::decode_index_payload(&header, stored_index, key)
    }

    fn decode_index_payload(
        header: &VolumeHeader,
        stored_index: &[u8],
        key: Option<&HdpKey>,
    ) -> Result<(PackageIndex, Option<ArchiveCrypto>), HdpError> {
        if header.volume_index != 0 {
            return Err(HdpError::InvalidFormat(
                "the first input is not volume zero".into(),
            ));
        }
        if header.volume_count == 0 {
            return Err(HdpError::InvalidFormat("volume count is zero".into()));
        }
        if header.data_offset != HEADER_SIZE as u64 {
            return Err(HdpError::InvalidFormat(
                "volume zero data offset does not follow its header".into(),
            ));
        }
        if header.index_offset < header.data_offset {
            return Err(HdpError::InvalidFormat(
                "volume zero index offset precedes data region".into(),
            ));
        }
        if !header.index_compression.is_supported() {
            return Err(HdpError::UnsupportedCompression(
                header.index_compression.id(),
            ));
        }
        if !header.index_encryption.is_supported() {
            return Err(HdpError::UnsupportedEncryption(
                header.index_encryption.id(),
            ));
        }

        let decrypted_buf;
        let (compressed_index, crypto) = if header.is_encrypted() {
            if header.index_encryption == EncryptionMethod::NONE {
                return Err(HdpError::InvalidFormat(
                    "encrypted package header specifies no index encryption cipher".into(),
                ));
            }
            let Some(key) = key else {
                return Err(HdpError::MissingEncryptionKey);
            };
            let master_key = derive_master_key(key, &header.crypto_salt, header.kdf_id)?;
            decrypted_buf = decrypt_index(header.index_encryption, &master_key, header, stored_index)?;
            (
                decrypted_buf.as_slice(),
                Some(ArchiveCrypto {
                    master_key,
                    salt: header.crypto_salt,
                }),
            )
        } else {
            (stored_index, None)
        };

        let reserve = usize::try_from(header.index_decoded_size)
            .unwrap_or(0)
            .min(64 * 1024 * 1024);
        let mut raw_index = Vec::with_capacity(reserve);
        decode(header.index_compression, compressed_index, &mut raw_index)
            .map_err(|_| HdpError::InvalidFormat("failed to decompress package index".into()))?;
        if raw_index.len() as u64 != header.index_decoded_size {
            return Err(HdpError::InvalidFormat(
                "package index decoded size does not match header".into(),
            ));
        }
        if blake3_hash(&raw_index) != header.index_checksum {
            return Err(HdpError::InvalidFormat(
                "package index checksum does not match".into(),
            ));
        }
        let index = decode_index(
            &raw_index,
            header.package_id,
            header.volume_count,
            header.is_encrypted(),
        )?;
        Ok((index, crypto))
    }

    pub fn index(&self) -> &PackageIndex {
        &self.index
    }

    /// Compressed bytes retained by this reader, excluding decoded consumers.
    pub fn resident_bytes(&self) -> usize {
        self.volumes
            .iter()
            .filter_map(OnceLock::get)
            .map(|v| v.len())
            .sum()
    }

    pub fn contains(&self, path: &str) -> bool {
        self.index.files.contains_key(path)
    }

    pub fn files(&self) -> impl Iterator<Item = &str> {
        self.index.files.keys().map(String::as_str)
    }

    pub fn read_file(&self, path: &str) -> Result<Vec<u8>, HdpError> {
        let file = self
            .index
            .files
            .get(path)
            .ok_or_else(|| HdpError::MissingFile(path.to_string()))?;
        if file.is_solid() {
            let block = self.read_solid_block(file.chunk_start, path)?;
            let start = file.chunk_count as usize;
            let len = usize::try_from(file.decoded_size)
                .map_err(|_| HdpError::InvalidFormat(format!("`{path}` is too large")))?;
            let end = start
                .checked_add(len)
                .ok_or_else(|| HdpError::InvalidFormat(format!("solid slice overflow for `{path}`")))?;
            let slice = block.get(start..end).ok_or_else(|| HdpError::CorruptChunk {
                path: path.to_string(),
                chunk: 0,
            })?;
            return Ok(slice.to_vec());
        }

        let capacity = usize::try_from(file.decoded_size)
            .map_err(|_| HdpError::InvalidFormat(format!("`{path}` is too large")))?;
        let mut output = Vec::with_capacity(capacity);

        // Bound scratch memory to one chunk, not a second complete decoded file.
        for (local_index, chunk) in self.index.file_chunks(file).iter().enumerate() {
            let flat_index = file.chunk_start + local_index as u32;
            self.decode_chunk(local_index, flat_index, chunk, path, &mut output)?;
        }

        if output.len() != capacity {
            return Err(HdpError::InvalidFormat(format!(
                "decoded size mismatch for `{path}`"
            )));
        }
        Ok(output)
    }

    /// Reads an arbitrary byte sub-range of a file, decoding only the overlapping chunks.
    pub fn read_file_range(&self, path: &str, range: Range<u64>) -> Result<Vec<u8>, HdpError> {
        let file = self
            .index
            .files
            .get(path)
            .ok_or_else(|| HdpError::MissingFile(path.to_string()))?;
        if range.start > range.end || range.end > file.decoded_size {
            return Err(HdpError::InvalidFormat(format!(
                "read range {}..{} out of bounds for `{path}` (len {})",
                range.start, range.end, file.decoded_size
            )));
        }
        if range.start == range.end {
            return Ok(Vec::new());
        }

        if file.is_solid() {
            let block = self.read_solid_block(file.chunk_start, path)?;
            let base = file.chunk_count as usize;
            let start = base + range.start as usize;
            let end = base + range.end as usize;
            let slice = block.get(start..end).ok_or_else(|| HdpError::CorruptChunk {
                path: path.to_string(),
                chunk: 0,
            })?;
            return Ok(slice.to_vec());
        }

        let want_len = usize::try_from(range.end - range.start)
            .map_err(|_| HdpError::InvalidFormat(format!("read range is too large for `{path}`")))?;
        let mut output = Vec::with_capacity(want_len);
        let mut scratch = Vec::new();
        let mut file_cursor = 0_u64;

        for (local_index, chunk) in self.index.file_chunks(file).iter().enumerate() {
            let chunk_len = u64::from(chunk.decoded_size);
            let chunk_start = file_cursor;
            let chunk_end = file_cursor + chunk_len;
            file_cursor = chunk_end;

            if chunk_end <= range.start {
                continue;
            }
            if chunk_start >= range.end {
                break;
            }

            let flat_index = file.chunk_start + local_index as u32;
            if chunk_start >= range.start && chunk_end <= range.end {
                self.decode_chunk(local_index, flat_index, chunk, path, &mut output)?;
            } else {
                scratch.clear();
                self.decode_chunk(local_index, flat_index, chunk, path, &mut scratch)?;
                let slice_start = range.start.saturating_sub(chunk_start) as usize;
                let slice_end = (range.end.min(chunk_end) - chunk_start) as usize;
                output.extend_from_slice(&scratch[slice_start..slice_end]);
            }
        }

        if output.len() != want_len {
            return Err(HdpError::InvalidFormat(format!(
                "range decoded size mismatch for `{path}`"
            )));
        }
        Ok(output)
    }

    fn read_solid_block(&self, flat_chunk_index: u32, path: &str) -> Result<Arc<[u8]>, HdpError> {
        {
            let mut cache = self
                .solid_cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(hit) = cache.get(flat_chunk_index) {
                return Ok(hit);
            }
        }
        let chunk = self
            .index
            .chunks
            .get(flat_chunk_index as usize)
            .ok_or_else(|| HdpError::CorruptChunk {
                path: path.to_string(),
                chunk: 0,
            })?;
        let mut decoded = Vec::with_capacity(chunk.decoded_size as usize);
        self.decode_chunk(0, flat_chunk_index, chunk, path, &mut decoded)?;
        let shared: Arc<[u8]> = Arc::from(decoded);
        let mut cache = self
            .solid_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        cache.insert(flat_chunk_index, Arc::clone(&shared));
        Ok(shared)
    }

    fn decode_chunk(
        &self,
        chunk_index: usize,
        flat_chunk_index: u32,
        chunk: &ChunkDescriptor,
        path: &str,
        buffer: &mut Vec<u8>,
    ) -> Result<(), HdpError> {
        let disk_bytes;
        let stored = if let Some(handles) = &self.handles {
            let file = handles
                .get(chunk.volume as usize)
                .ok_or(HdpError::MissingVolume(chunk.volume))?;
            let length =
                usize::try_from(chunk.stored_size).map_err(|_| HdpError::CorruptChunk {
                    path: path.into(),
                    chunk: chunk_index,
                })?;
            let mut bytes = vec![0; length];
            crate::platform::read_exact_at(file, &mut bytes, chunk.offset)?;
            disk_bytes = bytes;
            disk_bytes.as_slice()
        } else {
            let volume = self
                .volumes
                .get(chunk.volume as usize)
                .and_then(OnceLock::get)
                .ok_or(HdpError::MissingVolume(chunk.volume))?;
            let start = usize::try_from(chunk.offset).map_err(|_| HdpError::CorruptChunk {
                path: path.to_string(),
                chunk: chunk_index,
            })?;
            let end_u64 = chunk
                .offset
                .checked_add(u64::from(chunk.stored_size))
                .ok_or_else(|| HdpError::CorruptChunk {
                    path: path.to_string(),
                    chunk: chunk_index,
                })?;
            let end = usize::try_from(end_u64).map_err(|_| HdpError::CorruptChunk {
                path: path.to_string(),
                chunk: chunk_index,
            })?;
            volume
                .get(start..end)
                .ok_or_else(|| HdpError::CorruptChunk {
                    path: path.to_string(),
                    chunk: chunk_index,
                })?
        };

        let decrypted_bytes;
        let compressed = if chunk.encryption != EncryptionMethod::NONE {
            let Some(crypto) = &self.crypto else {
                return Err(HdpError::MissingEncryptionKey);
            };
            decrypted_bytes = decrypt_chunk(
                chunk.encryption,
                &crypto.master_key,
                &crypto.salt,
                &self.index.package_id,
                chunk.volume,
                flat_chunk_index,
                chunk.compression,
                chunk.decoded_size,
                stored,
            )?;
            decrypted_bytes.as_slice()
        } else {
            stored
        };

        let last = buffer.len();
        buffer.reserve(
            usize::try_from(chunk.decoded_size)
                .map_err(|_| std::io::Error::from(std::io::ErrorKind::FileTooLarge))?,
        );
        decode(chunk.compression, compressed, buffer).map_err(|_| HdpError::CorruptChunk {
            path: path.to_string(),
            chunk: chunk_index,
        })?;
        let decoded = &buffer[last..];
        if decoded.len() as u32 != chunk.decoded_size || blake3_hash(decoded) != chunk.checksum {
            return Err(HdpError::CorruptChunk {
                path: path.to_string(),
                chunk: chunk_index,
            });
        }

        Ok(())
    }
}
