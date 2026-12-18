//! Key selection and read-only HDP inspection.
use crate::ToolError;
use hiraku_hdp::{Archive, HdpKey};
use std::{collections::BTreeSet, path::Path};

pub fn key_from_args(
    passphrase: Option<String>,
    key_hex: Option<String>,
) -> Result<Option<HdpKey>, ToolError> {
    match (passphrase, key_hex) {
        (Some(pass), None) => Ok(Some(HdpKey::passphrase(pass))),
        (None, Some(hex)) => Ok(Some(HdpKey::from_hex(&hex)?)),
        (None, None) => Ok(None),
        (Some(_), Some(_)) => Err("specify only one of --passphrase or --key".into()),
    }
}

#[derive(Debug)]
pub struct EntryInfo {
    pub path: String,
    pub decoded_size: u64,
    /// Includes the whole shared chunk for solid files.
    pub stored_size: u64,
    pub chunk_count: usize,
    /// Shared chunk index and decoded byte offset.
    pub solid: Option<(u32, u32)>,
    pub volumes: BTreeSet<u32>,
}

pub fn list(package: &Path, key: Option<&HdpKey>) -> Result<Vec<EntryInfo>, ToolError> {
    let archive = Archive::open_with_key(package, key)?;
    let index = archive.index();
    Ok(index
        .files
        .iter()
        .map(|(path, file)| {
            let chunks = index.file_chunks(file);
            EntryInfo {
                path: path.clone(),
                decoded_size: file.decoded_size,
                stored_size: chunks.iter().map(|c| u64::from(c.stored_size)).sum(),
                chunk_count: chunks.len(),
                solid: file.solid_offset().map(|offset| (file.chunk_start, offset)),
                volumes: chunks.iter().map(|c| c.volume).collect(),
            }
        })
        .collect())
}

#[derive(Debug)]
pub struct VerifyReport {
    pub files: usize,
    pub volumes: u32,
    pub encrypted: bool,
}

pub fn verify(package: &Path, key: Option<&HdpKey>) -> Result<VerifyReport, ToolError> {
    let archive = Archive::open_with_key(package, key)?;
    for path in archive.files() {
        archive.read_file(path)?;
    }
    let index = archive.index();
    Ok(VerifyReport {
        files: index.files.len(),
        volumes: index.volume_count,
        encrypted: index.encrypted,
    })
}
