//! Unknown-length generated assets: spool compressed chunks, then publish HDP v2 volumes
//! with flat index, BLAKE3 dedup, and optional ChaCha20-Poly1305 AEAD encryption.

use std::sync::atomic::{AtomicU64, Ordering};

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

pub struct StreamPackageBuilder {
    spool: File,
    _scratch: Scratch,
    files: BTreeMap<String, SpooledFile>,
    options: PackOptions,
}

impl StreamPackageBuilder {
    pub fn new(options: PackOptions) -> Result<Self, HdpError> {
        validate_pack_options(&options)?;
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
            files: BTreeMap::new(),
            options,
        })
    }

    /// Consume one asset without retaining other source assets in memory.
    pub fn add_reader(
        &mut self,
        path: &str,
        mut reader: impl Read,
        options: FileOptions,
    ) -> Result<(), HdpError> {
        validate_path(path)?;
        if self.files.contains_key(path) {
            return Err(HdpError::DuplicatePath(path.into()));
        }
        let mut buffer = vec![0; self.options.chunk_size];
        let mut chunks = Vec::new();
        let mut decoded_size = 0_u64;
        loop {
            let mut count = 0;
            while count < buffer.len() {
                match reader.read(&mut buffer[count..]) {
                    Ok(0) => break,
                    Ok(size) => count += size,
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => return Err(error.into()),
                }
            }
            if count == 0 {
                break;
            }
            let bytes = &buffer[..count];
            let (compression, encoded) = encode(
                bytes,
                options.compression.unwrap_or(self.options.compression),
            )?;
            let spool_offset = self.spool.seek(SeekFrom::End(0))?;
            self.spool.write_all(&encoded)?;
            let compressed_size = u32::try_from(encoded.len())
                .map_err(|_| HdpError::InvalidFormat("chunk exceeds 4 GiB limit".into()))?;
            let decoded_chunk = u32::try_from(count)
                .map_err(|_| HdpError::InvalidFormat("chunk exceeds 4 GiB limit".into()))?;
            chunks.push(SpooledChunk {
                spool_offset,
                compressed_size,
                decoded_size: decoded_chunk,
                checksum: blake3_hash(bytes),
                compression,
            });
            decoded_size += count as u64;
        }
        self.files.insert(
            path.into(),
            SpooledFile {
                path: path.into(),
                bootstrap: options.bootstrap,
                decoded_size,
                chunks,
            },
        );
        Ok(())
    }

    pub fn write_to(mut self, output: impl AsRef<Path>) -> Result<WrittenPackage, HdpError> {
        let output = output.as_ref();
        let crypto = ResolvedCrypto::from_options(self.options.encryption.as_ref())?;
        let tag_overhead = crypto.as_ref().map_or(0, ResolvedCrypto::tag_overhead);

        let mut files = std::mem::take(&mut self.files)
            .into_values()
            .collect::<Vec<_>>();
        files.sort_by(|a, b| (!a.bootstrap, &a.path).cmp(&(!b.bootstrap, &b.path)));

        let total_chunks: usize = files.iter().map(|f| f.chunks.len()).sum();
        let raw_index_size = encoded_index_size(
            &files
                .iter()
                .map(|f| (f.path.as_str(), f.chunks.len()))
                .collect::<Vec<_>>(),
            total_chunks,
        )?;
        let index_reserve =
            estimate_vol0_index_reserve(raw_index_size, tag_overhead, self.options.max_volume_size);

        if let Some(limit) = self.options.max_volume_size {
            if files
                .iter()
                .flat_map(|file| &file.chunks)
                .any(|chunk| {
                    chunk.compressed_size as u64 + tag_overhead as u64 + HEADER_SIZE as u64
                        > limit as u64
                })
            {
                return Err(HdpError::InvalidFormat(
                    "encoded chunk exceeds volume capacity; reduce chunk_size".into(),
                ));
            }
        }

        // Stable BLAKE3 content identity independent of temporary offsets or insertion order.
        let mut id_hasher = blake3::Hasher::new();
        id_hasher.update(b"hiraku-hdp-v2-stream-package-id");
        for file in &files {
            id_hasher.update(&(file.path.len() as u64).to_le_bytes());
            id_hasher.update(file.path.as_bytes());
            id_hasher.update(&file.decoded_size.to_le_bytes());
            for chunk in &file.chunks {
                id_hasher.update(&chunk.checksum);
            }
        }
        let package_id = *id_hasher.finalize().as_bytes();

        let mut volume_file = create_volume(output, 0, HEADER_SIZE as u64)?;
        let mut sizes = vec![HEADER_SIZE as u64];
        let mut buffer = vec![0_u8; 64 * 1024];
        let mut chunk_scratch = Vec::new();
        let mut flat_chunks: Vec<ChunkDescriptor> = Vec::with_capacity(total_chunks);
        let mut file_records: Vec<(String, FileEntry)> = Vec::with_capacity(files.len());
        let mut dedup: HashMap<([u8; 32], u32), DedupLocation> = HashMap::new();

        for file in files {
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
                if crypto.is_none()
                    && let Some(&existing) = dedup.get(&(chunk.checksum, chunk.decoded_size))
                    && (!file.bootstrap || existing.volume == 0)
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
                    continue;
                }

                let final_len = chunk.compressed_size as u64 + tag_overhead as u64;
                let mut volume = sizes.len() - 1;
                let vol0_reserve = if volume == 0 && !file.bootstrap {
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
                    if file.bootstrap {
                        return Err(HdpError::InvalidFormat(format!(
                            "bootstrap data does not fit in volume zero (`{}`)",
                            file.path
                        )));
                    }
                    volume += 1;
                    volume_file.flush()?;
                    drop(volume_file);
                    volume_file = create_volume(output, volume, HEADER_SIZE as u64)?;
                    sizes.push(HEADER_SIZE as u64);
                }

                let volume_u32 = u32::try_from(volume)
                    .map_err(|_| HdpError::InvalidFormat("too many volumes".into()))?;
                let flat_idx = u32::try_from(flat_chunks.len())
                    .map_err(|_| HdpError::InvalidFormat("too many chunks".into()))?;
                let offset = sizes[volume];

                self.spool.seek(SeekFrom::Start(chunk.spool_offset))?;
                volume_file.seek(SeekFrom::Start(offset))?;

                let (encryption, stored_size) = if let Some(c) = &crypto {
                    chunk_scratch.resize(chunk.compressed_size as usize, 0);
                    self.spool.read_exact(&mut chunk_scratch)?;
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
                        &mut self.spool,
                        &mut volume_file,
                        chunk.compressed_size as u64,
                        &mut buffer,
                        &file.path,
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
            encryption: None,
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
}
