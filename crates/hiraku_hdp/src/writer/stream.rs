//! Unknown-length generated assets: spool compressed chunks (and solid-packed small-file blocks),
//! then publish HDP v2 volumes with flat index, BLAKE3 dedup, and optional ChaCha20-Poly1305 AEAD.

use std::{
    collections::HashSet,
    sync::atomic::{AtomicU64, Ordering},
};

use super::*;

struct SpooledChunk {
    spool_offset: u64,
    compressed_size: u32,
    decoded_size: u32,
    checksum: [u8; 32],
    compression: CompressionMethod,
}

struct SpooledFile {
    path: String,
    bootstrap: bool,
    decoded_size: u64,
    chunks: Vec<SpooledChunk>,
}

struct SolidAccumulator {
    compression: CompressionOptions,
    bytes: Vec<u8>,
}

enum SolidSlotState {
    Open(SolidAccumulator),
    Flushed(SpooledChunk),
}

struct SolidSlot {
    bootstrap: bool,
    state: SolidSlotState,
    members: Vec<SolidMember>,
}

pub struct StreamPackageBuilder {
    spool: File,
    _scratch: Scratch,
    seen_paths: HashSet<String>,
    /// Stable per-file identity for deterministic `package_id`, independent of insertion order.
    file_identities: BTreeMap<String, (u64, Vec<[u8; 32]>)>,
    regular_files: Vec<SpooledFile>,
    solid_slots: Vec<SolidSlot>,
    open_buckets: BTreeMap<SolidBucketKey, usize>,
    small_dedup: HashMap<([u8; 32], u32), (usize, u32, bool)>,
    options: PackOptions,
    solid_block_limit: usize,
    solid_threshold: usize,
    encrypted: bool,
}

impl StreamPackageBuilder {
    pub fn new(options: PackOptions) -> Result<Self, HdpError> {
        validate_pack_options(&options)?;
        let encrypted = options
            .encryption
            .as_ref()
            .is_some_and(|e| e.method != EncryptionMethod::NONE);
        let tag_overhead = if encrypted { AEAD_TAG_SIZE } else { 0 };
        let (solid_block_limit, solid_threshold) = effective_solid_limits(&options, tag_overhead);

        static NEXT: AtomicU64 = AtomicU64::new(0);
        let (scratch, spool) = loop {
            let path = std::env::temp_dir().join(format!(
                "hiraku-hdp-{}-{}.spool",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(file) => break (path, file),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error.into()),
            }
        };
        Ok(Self {
            spool,
            _scratch: Scratch(scratch),
            seen_paths: HashSet::new(),
            file_identities: BTreeMap::new(),
            regular_files: Vec::new(),
            solid_slots: Vec::new(),
            open_buckets: BTreeMap::new(),
            small_dedup: HashMap::new(),
            options,
            solid_block_limit,
            solid_threshold,
            encrypted,
        })
    }

    fn flush_solid_slot(&mut self, slot_idx: usize) -> Result<(), HdpError> {
        let slot = &mut self.solid_slots[slot_idx];
        let SolidSlotState::Open(acc) = &mut slot.state else {
            return Ok(());
        };
        if acc.bytes.is_empty() {
            return Ok(());
        }
        let decoded_size = u32::try_from(acc.bytes.len())
            .map_err(|_| HdpError::InvalidFormat("solid block exceeds 4 GiB limit".into()))?;
        let checksum = blake3_hash(&acc.bytes);
        let (compression, encoded) = encode(&acc.bytes, acc.compression)?;
        let spool_offset = self.spool.seek(SeekFrom::End(0))?;
        self.spool.write_all(&encoded)?;
        let compressed_size = u32::try_from(encoded.len())
            .map_err(|_| HdpError::InvalidFormat("chunk exceeds 4 GiB limit".into()))?;
        slot.state = SolidSlotState::Flushed(SpooledChunk {
            spool_offset,
            compressed_size,
            decoded_size,
            checksum,
            compression,
        });
        Ok(())
    }

    /// Consume one asset without retaining other source assets in memory.
    pub fn add_reader(
        &mut self,
        path: &str,
        mut reader: impl Read,
        options: FileOptions,
    ) -> Result<(), HdpError> {
        validate_path(path)?;
        if !self.seen_paths.insert(path.into()) {
            return Err(HdpError::DuplicatePath(path.into()));
        }

        let comp_opts = options.compression.unwrap_or(self.options.compression);
        let probe_len = if self.solid_threshold > 0 {
            (self.solid_threshold + 1).min(self.options.chunk_size)
        } else {
            self.options.chunk_size
        };

        // Read first buffer up to `probe_len` (or `chunk_size` if solid packing is disabled).
        let mut buffer = vec![0_u8; self.options.chunk_size];
        let mut first_count = 0_usize;
        while first_count < probe_len {
            match reader.read(&mut buffer[first_count..probe_len]) {
                Ok(0) => break,
                Ok(size) => first_count += size,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error.into()),
            }
        }

        // Empty file.
        if first_count == 0 {
            self.file_identities.insert(path.into(), (0, Vec::new()));
            self.regular_files.push(SpooledFile {
                path: path.into(),
                bootstrap: options.bootstrap,
                decoded_size: 0,
                chunks: Vec::new(),
            });
            return Ok(());
        }

        // Small file eligible for solid-block packing (reached EOF within `solid_threshold`).
        let hit_eof_within_solid = self.solid_threshold > 0 && first_count <= self.solid_threshold && {
            if first_count < probe_len {
                true
            } else {
                // `probe_len == chunk_size == solid_threshold`: probe 1 extra byte to know if EOF.
                let mut extra = [0_u8; 1];
                loop {
                    match reader.read(&mut extra) {
                        Ok(0) => break true,
                        Ok(_) => {
                            // Larger than `solid_threshold`: continue as a regular chunked file.
                            buffer.push(extra[0]);
                            first_count += 1;
                            break false;
                        }
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                        Err(error) => return Err(error.into()),
                    }
                }
            }
        };

        if hit_eof_within_solid {
            let bytes = &buffer[..first_count];
            let len = u32::try_from(first_count)
                .map_err(|_| HdpError::InvalidFormat("solid file exceeds 4 GiB limit".into()))?;
            let checksum = blake3_hash(bytes);
            self.file_identities
                .insert(path.into(), (first_count as u64, vec![checksum]));

            if !self.encrypted
                && let Some(&(slot_idx, off, slot_boot)) = self.small_dedup.get(&(checksum, len))
                && (!options.bootstrap || slot_boot)
            {
                self.solid_slots[slot_idx].members.push(SolidMember {
                    path: path.into(),
                    bootstrap: options.bootstrap,
                    offset: off,
                    decoded_size: len,
                });
                return Ok(());
            }

            let bucket = SolidBucketKey::for_file(path, options.bootstrap, comp_opts);
            let slot_idx = if let Some(&existing_idx) = self.open_buckets.get(&bucket) {
                let overflow = match &self.solid_slots[existing_idx].state {
                    SolidSlotState::Open(acc) => {
                        !acc.bytes.is_empty()
                            && acc.bytes.len().saturating_add(first_count) > self.solid_block_limit
                    }
                    SolidSlotState::Flushed(_) => true,
                };
                if overflow {
                    self.flush_solid_slot(existing_idx)?;
                    let new_idx = self.solid_slots.len();
                    self.solid_slots.push(SolidSlot {
                        bootstrap: options.bootstrap,
                        state: SolidSlotState::Open(SolidAccumulator {
                            compression: comp_opts,
                            bytes: Vec::with_capacity(self.solid_block_limit.min(first_count.max(4096))),
                        }),
                        members: Vec::new(),
                    });
                    self.open_buckets.insert(bucket, new_idx);
                    new_idx
                } else {
                    existing_idx
                }
            } else {
                let new_idx = self.solid_slots.len();
                self.solid_slots.push(SolidSlot {
                    bootstrap: options.bootstrap,
                    state: SolidSlotState::Open(SolidAccumulator {
                        compression: comp_opts,
                        bytes: Vec::with_capacity(self.solid_block_limit.min(first_count.max(4096))),
                    }),
                    members: Vec::new(),
                });
                self.open_buckets.insert(bucket, new_idx);
                new_idx
            };

            let offset = match &mut self.solid_slots[slot_idx].state {
                SolidSlotState::Open(acc) => {
                    let off = u32::try_from(acc.bytes.len()).map_err(|_| {
                        HdpError::InvalidFormat("solid block exceeds 4 GiB limit".into())
                    })?;
                    acc.bytes.extend_from_slice(bytes);
                    off
                }
                SolidSlotState::Flushed(_) => unreachable!("open bucket slot must be open"),
            };
            self.solid_slots[slot_idx].members.push(SolidMember {
                path: path.into(),
                bootstrap: options.bootstrap,
                offset,
                decoded_size: len,
            });
            if !self.encrypted {
                self.small_dedup
                    .entry((checksum, len))
                    .or_insert((slot_idx, offset, options.bootstrap));
            }
            return Ok(());
        }

        // Large file: finish reading the first `chunk_size` chunk, then stream remaining chunks.
        let mut chunks = Vec::new();
        let mut chunk_hashes = Vec::new();
        let mut decoded_size = 0_u64;

        // If the 1-byte overflow probe pushed past `chunk_size`, carry that byte to the next chunk.
        let mut carry_byte: Option<u8> = if first_count > self.options.chunk_size {
            first_count -= 1;
            buffer.pop()
        } else {
            None
        };

        let mut count = first_count;
        loop {
            if count < self.options.chunk_size && carry_byte.is_none() {
                while count < self.options.chunk_size {
                    match reader.read(&mut buffer[count..self.options.chunk_size]) {
                        Ok(0) => break,
                        Ok(size) => count += size,
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                        Err(error) => return Err(error.into()),
                    }
                }
            }
            if count == 0 {
                break;
            }
            let bytes = &buffer[..count];
            let (compression, encoded) = encode(bytes, comp_opts)?;
            let spool_offset = self.spool.seek(SeekFrom::End(0))?;
            self.spool.write_all(&encoded)?;
            let compressed_size = u32::try_from(encoded.len())
                .map_err(|_| HdpError::InvalidFormat("chunk exceeds 4 GiB limit".into()))?;
            let decoded_chunk = u32::try_from(count)
                .map_err(|_| HdpError::InvalidFormat("chunk exceeds 4 GiB limit".into()))?;
            let checksum = blake3_hash(bytes);
            chunk_hashes.push(checksum);
            chunks.push(SpooledChunk {
                spool_offset,
                compressed_size,
                decoded_size: decoded_chunk,
                checksum,
                compression,
            });
            decoded_size += count as u64;

            if let Some(b) = carry_byte.take() {
                buffer[0] = b;
                count = 1;
            } else {
                count = 0;
            }
        }

        self.file_identities
            .insert(path.into(), (decoded_size, chunk_hashes));
        self.regular_files.push(SpooledFile {
            path: path.into(),
            bootstrap: options.bootstrap,
            decoded_size,
            chunks,
        });
        Ok(())
    }

    pub fn write_to(mut self, output: impl AsRef<Path>) -> Result<WrittenPackage, HdpError> {
        let output = output.as_ref();
        let crypto = ResolvedCrypto::from_options(self.options.encryption.as_ref())?;
        let tag_overhead = crypto.as_ref().map_or(0, ResolvedCrypto::tag_overhead);

        // Flush all open solid accumulators to the spool file.
        for idx in 0..self.solid_slots.len() {
            self.flush_solid_slot(idx)?;
        }

        let mut solid_blocks: Vec<(bool, SpooledChunk, Vec<SolidMember>)> = Vec::new();
        for slot in std::mem::take(&mut self.solid_slots) {
            if let SolidSlotState::Flushed(chunk) = slot.state {
                solid_blocks.push((slot.bootstrap, chunk, slot.members));
            }
        }
        let (boot_solids, normal_solids): (Vec<_>, Vec<_>) =
            solid_blocks.into_iter().partition(|(boot, _, _)| *boot);

        let mut regular_files = std::mem::take(&mut self.regular_files);
        regular_files.sort_by(|a, b| (!a.bootstrap, &a.path).cmp(&(!b.bootstrap, &b.path)));
        let (boot_regulars, normal_regulars): (Vec<_>, Vec<_>) =
            regular_files.into_iter().partition(|f| f.bootstrap);

        let total_chunks: usize = boot_solids.len()
            + normal_solids.len()
            + boot_regulars.iter().map(|f| f.chunks.len()).sum::<usize>()
            + normal_regulars.iter().map(|f| f.chunks.len()).sum::<usize>();
        let index_paths: Vec<(&str, usize)> = self
            .file_identities
            .keys()
            .map(|p| (p.as_str(), 1))
            .collect();
        let raw_index_size = encoded_index_size(&index_paths, total_chunks)?;
        let index_reserve =
            estimate_vol0_index_reserve(raw_index_size, tag_overhead, self.options.max_volume_size);

        if let Some(limit) = self.options.max_volume_size {
            let exceeds = boot_solids
                .iter()
                .chain(normal_solids.iter())
                .map(|(_, c, _)| c)
                .chain(
                    boot_regulars
                        .iter()
                        .chain(normal_regulars.iter())
                        .flat_map(|f| &f.chunks),
                )
                .any(|chunk| {
                    chunk.compressed_size as u64 + tag_overhead as u64 + HEADER_SIZE as u64
                        > limit as u64
                });
            if exceeds {
                return Err(HdpError::InvalidFormat(
                    "encoded chunk exceeds volume capacity; reduce chunk_size".into(),
                ));
            }
        }

        // Stable BLAKE3 content identity independent of temporary offsets or insertion order.
        let mut id_hasher = blake3::Hasher::new();
        id_hasher.update(b"hiraku-hdp-v2-stream-package-id");
        for (path, (size, hashes)) in &self.file_identities {
            id_hasher.update(&(path.len() as u64).to_le_bytes());
            id_hasher.update(path.as_bytes());
            id_hasher.update(&size.to_le_bytes());
            for h in hashes {
                id_hasher.update(h);
            }
        }
        let package_id = *id_hasher.finalize().as_bytes();

        let mut volume_file = create_volume(output, 0, HEADER_SIZE as u64)?;
        let mut sizes = vec![HEADER_SIZE as u64];
        let mut buffer = vec![0_u8; 64 * 1024];
        let mut chunk_scratch = Vec::new();
        let mut flat_chunks: Vec<ChunkDescriptor> = Vec::with_capacity(total_chunks);
        let mut file_records: Vec<(String, FileEntry)> =
            Vec::with_capacity(self.file_identities.len());
        let mut dedup: HashMap<([u8; 32], u32), DedupLocation> = HashMap::new();

        let mut emit_spooled_chunk = |chunk: SpooledChunk,
                                      bootstrap: bool,
                                      label: &str,
                                      spool: &mut File,
                                      volume_file: &mut File,
                                      sizes: &mut Vec<u64>,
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

            let final_len = chunk.compressed_size as u64 + tag_overhead as u64;
            let mut volume = sizes.len() - 1;
            let vol0_reserve = if volume == 0 && !bootstrap {
                index_reserve as u64
            } else {
                0
            };
            if self.options.max_volume_size.is_some_and(|limit| {
                sizes[volume]
                    .saturating_add(final_len)
                    .saturating_add(vol0_reserve)
                    > limit as u64
            }) {
                if bootstrap {
                    return Err(HdpError::InvalidFormat(format!(
                        "bootstrap data does not fit in volume zero (`{label}`)"
                    )));
                }
                volume += 1;
                volume_file.flush()?;
                *volume_file = create_volume(output, volume, HEADER_SIZE as u64)?;
                sizes.push(HEADER_SIZE as u64);
            }

            let volume_u32 = u32::try_from(volume)
                .map_err(|_| HdpError::InvalidFormat("too many volumes".into()))?;
            let offset = sizes[volume];

            spool.seek(SeekFrom::Start(chunk.spool_offset))?;
            volume_file.seek(SeekFrom::Start(offset))?;

            let (encryption, stored_size) = if let Some(c) = &crypto {
                chunk_scratch.resize(chunk.compressed_size as usize, 0);
                spool.read_exact(&mut chunk_scratch)?;
                let encrypted = encrypt_chunk(
                    c.method,
                    &c.master_key,
                    &c.salt,
                    &package_id,
                    volume_u32,
                    flat_idx,
                    chunk.compression,
                    chunk.decoded_size,
                    &chunk_scratch,
                )?;
                volume_file.write_all(&encrypted)?;
                let sz = u32::try_from(encrypted.len())
                    .map_err(|_| HdpError::InvalidFormat("chunk exceeds 4 GiB limit".into()))?;
                (c.method, sz)
            } else {
                copy_exact(
                    spool,
                    volume_file,
                    chunk.compressed_size as u64,
                    &mut buffer,
                    label,
                )?;
                dedup
                    .entry((chunk.checksum, chunk.decoded_size))
                    .or_insert(DedupLocation {
                        volume: volume_u32,
                        offset,
                        stored_size: chunk.compressed_size,
                        compression: chunk.compression,
                    });
                (EncryptionMethod::NONE, chunk.compressed_size)
            };

            sizes[volume] = offset
                .checked_add(stored_size as u64)
                .ok_or_else(|| HdpError::InvalidFormat("volume size overflow".into()))?;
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

        // Emit bootstrap solid blocks + bootstrap regular files first, then non-bootstrap.
        for (solids, regulars) in [
            (boot_solids, boot_regulars),
            (normal_solids, normal_regulars),
        ] {
            for (bootstrap, chunk, members) in solids {
                let label = members
                    .first()
                    .map_or("solid", |m| m.path.as_str())
                    .to_string();
                let block_decoded_size = chunk.decoded_size;
                let flat_idx = emit_spooled_chunk(
                    chunk,
                    bootstrap,
                    &label,
                    &mut self.spool,
                    &mut volume_file,
                    &mut sizes,
                    &mut flat_chunks,
                    &mut dedup,
                )?;
                let lone_whole = members.len() == 1
                    && members[0].offset == 0
                    && members[0].decoded_size == block_decoded_size;
                for m in members {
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
                    emit_spooled_chunk(
                        chunk,
                        file.bootstrap,
                        &file.path,
                        &mut self.spool,
                        &mut volume_file,
                        &mut sizes,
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

        volume_file.flush()?;
        drop(volume_file);

        let volume_count = u32::try_from(sizes.len())
            .map_err(|_| HdpError::InvalidFormat("too many volumes".into()))?;
        let index_offset = sizes[0];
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
        if self
            .options
            .max_volume_size
            .is_some_and(|limit| vol0_final_size > limit as u64)
        {
            return Err(HdpError::InvalidFormat(
                "volume zero is too small for bootstrap data and HDP index".into(),
            ));
        }
        sizes[0] = vol0_final_size;

        for (number, size) in sizes.iter().enumerate() {
            let mut volume = fs::OpenOptions::new()
                .write(true)
                .open(volume_path(output, number))?;
            volume.seek(SeekFrom::Start(0))?;
            let header = if number == 0 {
                vol0_header
            } else {
                continuation_header(number as u32, volume_count, package_id, crypto.as_ref())
            };
            volume.write_all(&encode_header(header))?;
            if number == 0 {
                volume.seek(SeekFrom::Start(index_offset))?;
                volume.write_all(&stored_index)?;
            }
            volume.set_len(*size)?;
            volume.flush()?;
        }
        remove_stale_volumes(output, sizes.len())?;

        Ok(WrittenPackage {
            index: PackageIndex {
                package_id,
                volume_count,
                encrypted: crypto.is_some(),
                files: file_records.into_iter().collect(),
                chunks: flat_chunks,
            },
            volume_sizes: sizes,
        })
    }
}

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        // Declared after the file so its handle is closed before cleanup.
        let _ = fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Archive, EncryptionOptions, HdpKey};

    #[test]
    fn generated_readers_split_and_roundtrip_without_source_files() {
        let temp = super::super::tests::TestDirectory::new();
        let options = PackOptions {
            chunk_size: 256,
            max_volume_size: Some(4096),
            compression: CompressionOptions {
                method: CompressionMethod::STORED,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut writer = StreamPackageBuilder::new(options).expect("spool");
        let scratch = writer._scratch.0.clone();
        writer
            .add_reader(
                "startup.hks",
                &b"alice"[..],
                FileOptions {
                    bootstrap: true,
                    ..Default::default()
                },
            )
            .expect("bootstrap");
        writer
            .add_reader("empty", io::empty(), FileOptions::default())
            .expect("empty file");
        let bytes = (0..8192).map(|i| (i % 251) as u8).collect::<Vec<_>>();
        writer
            .add_reader(
                "texture.uastc.ktx2",
                bytes.as_slice(),
                FileOptions::default(),
            )
            .expect("generated reader");
        assert!(
            writer
                .add_reader("empty", io::empty(), FileOptions::default())
                .is_err()
        );
        assert!(
            writer
                .add_reader("../escape", io::empty(), FileOptions::default())
                .is_err()
        );
        let output = temp.path.join("generated.hdp");
        let package = writer.write_to(&output).expect("publish volumes");
        assert!(package.volume_count() > 1);
        assert!(package.volume_sizes.iter().all(|size| *size <= 4096));
        assert!(!scratch.exists());

        let archive = Archive::open(&output).expect("reopen streamed package");
        assert_eq!(archive.read_file("startup.hks").unwrap(), b"alice");
        assert_eq!(archive.read_file("empty").unwrap(), b"");
        assert_eq!(archive.read_file("texture.uastc.ktx2").unwrap(), bytes);
    }

    #[test]
    fn stream_builder_encrypts_and_splits_across_volumes() {
        let temp = super::super::tests::TestDirectory::new();
        let key = HdpKey::passphrase("stream-secret-2026");
        let options = PackOptions {
            chunk_size: 256,
            max_volume_size: Some(1500),
            compression: CompressionOptions::default(),
            encryption: Some(EncryptionOptions::chacha20_poly1305(key.clone())),
            ..Default::default()
        };
        let mut writer = StreamPackageBuilder::new(options).expect("spool");
        let bytes = (0..4096).map(|i| ((i * 37) % 251) as u8).collect::<Vec<_>>();
        writer
            .add_reader(
                "startup.hks",
                &b"story.goto(@ch01)"[..],
                FileOptions {
                    bootstrap: true,
                    ..Default::default()
                },
            )
            .unwrap();
        writer
            .add_reader("media/voice.ogg", bytes.as_slice(), FileOptions::default())
            .unwrap();
        let output = temp.path.join("encrypted.hdp");
        let written = writer.write_to(&output).expect("write encrypted stream");
        assert!(written.volume_count() > 1);

        assert!(matches!(
            Archive::open(&output),
            Err(HdpError::MissingEncryptionKey)
        ));
        let archive = Archive::open_with_key(&output, Some(&key)).expect("open encrypted stream");
        assert_eq!(archive.read_file("startup.hks").unwrap(), b"story.goto(@ch01)");
        assert_eq!(archive.read_file("media/voice.ogg").unwrap(), bytes);
        assert_eq!(
            archive.read_file_range("media/voice.ogg", 200..900).unwrap(),
            &bytes[200..900]
        );
    }

    #[test]
    fn stream_builder_packs_many_small_files_into_shared_solid_blocks() {
        let temp = super::super::tests::TestDirectory::new();
        let mut writer = StreamPackageBuilder::new(PackOptions::default()).expect("spool");
        let mut expected = Vec::new();
        for i in 0..200_usize {
            let path = format!("textures/char_{:03}.texture.hson", i);
            let body = format!(
                ".{{ image: \"char_{:03}.png\", width: 1920, height: 1080, filter: \"linear\" }}\n",
                i
            );
            writer
                .add_reader(
                    &path,
                    body.as_bytes(),
                    FileOptions {
                        bootstrap: i < 20,
                        ..Default::default()
                    },
                )
                .unwrap();
            expected.push((path, body.into_bytes()));
        }
        // Add 20 identical duplicate small files to verify intra-solid dedup.
        let dup_body = b".{ image: \"shared_ui.png\", width: 64, height: 64 }\n";
        for i in 0..20_usize {
            let path = format!("ui/dup_{:02}.texture.hson", i);
            writer
                .add_reader(&path, &dup_body[..], FileOptions::default())
                .unwrap();
            expected.push((path, dup_body.to_vec()));
        }

        let output = temp.path.join("solid_stream.hdp");
        let written = writer.write_to(&output).expect("write solid stream");
        // 220 small files collapse into just 2 solid chunks (1 bootstrap + 1 non-bootstrap)!
        assert!(
            written.index.chunks.len() <= 2,
            "expected <= 2 solid chunks, got {}",
            written.index.chunks.len()
        );
        assert!(
            written.index.files.values().all(|e| e.is_solid()),
            "all small files should be solid-packed"
        );
        // Raw total is ~15 KiB; Zstd solid block + compressed index should be tiny!
        assert!(
            written.stored_size() < 4500,
            "expected strong cross-file compression, got {} bytes",
            written.stored_size()
        );

        let archive = Archive::open(&output).expect("open solid stream");
        for (path, body) in &expected {
            assert_eq!(archive.read_file(path).unwrap(), *body);
        }
        // Partial range read inside a solid-packed small file works identically.
        assert_eq!(
            archive
                .read_file_range("textures/char_042.texture.hson", 10..28)
                .unwrap(),
            &expected[42].1[10..28]
        );
    }
}
