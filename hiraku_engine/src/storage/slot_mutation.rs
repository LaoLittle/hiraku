use crate::storage::slots::{
    CachedIndexError, SaveSlotMetadata, SlotDetails, SlotIndex, decode_index, index_key, read_generation, store,
};
use crate::storage::{Path, PlatformStorage, StorageError, hson};
#[cfg(any(test, not(target_arch = "wasm32")))]
use crate::storage::{SaveGameData, proto};
use bevy::prelude::*;
use hiraku_storage::GenerationRecord;
use serde::{Deserialize, Serialize};

pub(crate) struct PreparedSlotMutation {
    store: PlatformStorage,
    slot: String,
    key: String,
    previous: Option<std::sync::Arc<SlotIndex>>,
    // Immutable source generation from which a transfer was prepared.
    source: Option<(String, std::sync::Arc<SlotIndex>)>,
    absent: bool,
    stamp: hiraku_storage::CacheStamp,
    action: Action,
}

enum Action {
    Save(Vec<GenerationRecord>),
    Move(GenerationRecord),
    EditComment(GenerationRecord),
    Delete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum SlotTransfer { Copy, Move }

impl SlotTransfer {
    pub(crate) fn validate(self, source: &str, destination: &str) -> Result<(), StorageError> {
        hiraku_storage::validate_key(source)?;
        hiraku_storage::validate_key(destination)?;
        if source == destination { return Err(StorageError::SameSlot); }
        Ok(())
    }
}

#[cfg_attr(target_arch = "wasm32", derive(Serialize, Deserialize))]
pub(crate) struct EncodedSlotSave {
    pub(crate) version: u32,
    pub(crate) resume_script: String,
    #[cfg_attr(target_arch = "wasm32", serde(with = "serde_bytes"))]
    pub(crate) snapshot: Vec<u8>,
    #[cfg_attr(target_arch = "wasm32", serde(with = "serde_bytes"))]
    pub(crate) thumbnail: Vec<u8>,
}

pub(crate) enum Publication {
    Refresh(PreparedSlotMutation),
    Queued(hiraku_storage::WriteQueued),
}

impl PreparedSlotMutation {
    // Read outside the shared UI cache lock. The host only compares the stamp;
    // a changed head is refreshed on the worker without re-encoding the save.
    pub(crate) fn refresh(mut self) -> Result<Self, StorageError> {
        let stamp = self.store.cache_stamp();
        if stamp != self.stamp && let Some((key, expected)) = &self.source {
            let current = self.store.read(key)?.map(|bytes| decode_index(&bytes)).transpose()?;
            if current.as_ref() != Some(expected) {
                return Err(StorageError::InvalidSave("source changed during slot transfer".into()));
            }
        }
        let bytes = self.store.read(&self.key)?;
        self.absent = bytes.is_none();
        self.previous = match bytes {
            Some(bytes) => match decode_index(&bytes) {
                Ok(index) => Some(index),
                // Saving replaces a corrupt index; deleting still removes it.
                Err(CachedIndexError::Hson(_) | CachedIndexError::Invalid(_)) => None,
            },
            None => None,
        };
        self.stamp = stamp;
        Ok(self)
    }

    pub(crate) fn publish(mut self) -> Result<Publication, StorageError> {
        self.store.check_available()?;
        if self.store.cache_stamp() != self.stamp {
            return Ok(Publication::Refresh(self));
        }
        let receipt = match self.action {
            Action::Save(records) => self.store.enqueue_generation(records)?,
            Action::EditComment(index) => return Ok(Publication::Queued(self.store.enqueue_generation(vec![index])?)),
            Action::Move(destination) => {
                let (source, _) = self.source.as_mut().expect("a move owns its source");
                self.store.enqueue_rename(std::mem::take(source), destination)?
            }
            Action::Delete if self.absent => return Ok(Publication::Queued(self.store.durability_barrier()?)),
            Action::Delete => {
                let mut records = Vec::with_capacity(if self.previous.is_some() { 3 } else { 1 });
                records.push(hiraku_storage::RemovalRecord {
                    key: self.key,
                    extension: "hson".into(),
                });
                if let Some(previous) = self.previous {
                    records.extend(retired_records(&previous));
                }
                return Ok(Publication::Queued(self.store.enqueue_remove(records)?));
            }
        };
        // Only retire unreachable generations after publication. In particular,
        // two externally duplicated slot heads might already name one generation.
        if let Some(previous) = self.previous
            && !self.source.as_ref().is_some_and(|(_, index)| index.generation == previous.generation)
            && let Err(error) = self.store.enqueue_reclaim(retired_records(&previous))
        {
            bevy::log::warn!("slot `{}` was published, but its retired generation could not be reclaimed: {error}", self.slot);
        }
        Ok(Publication::Queued(receipt))
    }
}

fn retired_records(previous: &SlotIndex) -> Vec<hiraku_storage::RemovalRecord> {
    [("snapshot", "sav"), ("thumbnail", "png")]
        .into_iter()
        .map(|(kind, extension)| hiraku_storage::RemovalRecord {
            key: format!("{kind}-{}", previous.generation),
            extension: extension.into(),
        })
        .collect()
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn prepare_save(
    root: &Path,
    slot: &str,
    mut data: SaveGameData,
    details: SlotDetails,
) -> Result<PreparedSlotMutation, StorageError> {
    let thumbnail = std::mem::take(&mut data.thumbnail_png);
    prepare_save_from(root, slot, &data, thumbnail, details)
}

#[cfg(any(test, not(target_arch = "wasm32")))]
pub(super) fn prepare_save_from(
    root: &Path,
    slot: &str,
    data: &SaveGameData,
    thumbnail: Vec<u8>,
    details: SlotDetails,
) -> Result<PreparedSlotMutation, StorageError> {
    let key = index_key(slot)?;
    let encoded = EncodedSlotSave {
        version: data.version,
        resume_script: data.resume_script.clone(),
        snapshot: crate::storage::encode_save_record(&proto::SaveGameData::try_from(data)?)?,
        thumbnail,
    };
    prepare_encoded_at(root, slot, key, encoded, details)
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn prepare_encoded_save(
    root: &Path,
    slot: &str,
    encoded: EncodedSlotSave,
    details: SlotDetails,
) -> Result<PreparedSlotMutation, StorageError> {
    prepare_encoded_at(root, slot, index_key(slot)?, encoded, details)
}

fn prepare_encoded_at(
    root: &Path,
    slot: &str,
    key: String,
    encoded: EncodedSlotSave,
    details: SlotDetails,
) -> Result<PreparedSlotMutation, StorageError> {
    let metadata = SaveSlotMetadata {
        version: encoded.version, resume_script: encoded.resume_script,
        has_thumbnail: !encoded.thumbnail.is_empty(), details,
    };
    let records = generation_records(&key, metadata, encoded.snapshot, encoded.thumbnail)?;
    let store = store(root, "hson");
    PreparedSlotMutation {
        stamp: store.cache_stamp(), store, slot: slot.into(), key,
        previous: None, source: None, absent: false, action: Action::Save(records),
    }.refresh()
}

fn generation_records(
    key: &str, metadata: SaveSlotMetadata, snapshot: Vec<u8>, thumbnail: Vec<u8>,
) -> Result<Vec<GenerationRecord>, StorageError> {
    let index = SlotIndex {
        format: 1, generation: uuid::Uuid::new_v4().simple().to_string(), metadata,
    };
    let generation = &index.generation;
    let mut records = Vec::with_capacity(if index.metadata.has_thumbnail { 3 } else { 2 });
    records.push(GenerationRecord {
        key: format!("snapshot-{generation}"),
        extension: "sav".into(),
        payload: snapshot,
    });
    if index.metadata.has_thumbnail {
        records.push(GenerationRecord {
            key: format!("thumbnail-{generation}"),
            extension: "png".into(),
            payload: thumbnail,
        });
    }
    records.push(GenerationRecord {
        key: key.into(),
        extension: "hson".into(),
        payload: hson::to_vec(&index).map_err(|error| StorageError::HsonData(error.to_string()))?,
    });
    Ok(records)
}

pub(crate) async fn prepare_transfer(
    root: &Path, operation: SlotTransfer, source: &str, destination: &str,
) -> Result<PreparedSlotMutation, StorageError> {
    operation.validate(source, destination)?;
    let source_key = index_key(source)?;
    let key = index_key(destination)?;
    let heads = store(root, "hson");
    let stamp = heads.cache_stamp();
    let head = heads.read(&source_key)?.ok_or_else(|| StorageError::MissingSlot(source.into()))?;
    let index = decode_index(&head)?;
    let checked = match super::cached_problem(root, source).transpose()? {
        Some(Some(problem)) => return Err(StorageError::InvalidSave(problem)),
        Some(None) => true,
        None => false,
    };
    // Keep encoded bytes intact. Never re-encode a decoded/replay-fallback
    // checkpoint, or capture the currently running story during a transfer.
    let snapshot = || read_generation(root, &index, "snapshot", "sav");
    #[cfg(not(target_arch = "wasm32"))]
    let bytes = {
        let bytes = if !checked || operation == SlotTransfer::Copy { Some(snapshot()?) } else { None };
        if !checked {
            let data = crate::storage::decode_save_data(bytes.as_deref().expect("fetched for validation"))?;
            index.metadata.check_identity(data.version, &data.resume_script)?;
        }
        bytes
    };
    #[cfg(target_arch = "wasm32")]
    let bytes = {
        if !checked && let Some(problem) = crate::storage_worker::inspect_snapshot(snapshot()?, &index.metadata).await
            .map_err(StorageError::InvalidSave)?
        {
            return Err(StorageError::InvalidSave(problem));
        }
        if operation == SlotTransfer::Copy { Some(snapshot()?) } else { None }
    };
    let action = match operation {
        SlotTransfer::Copy => {
            let thumbnail = if index.metadata.has_thumbnail { read_generation(root, &index, "thumbnail", "png")? }
                else { Vec::new() };
            if index.metadata.has_thumbnail && thumbnail.is_empty() {
                return Err(StorageError::InvalidSave("missing preview bytes".into()));
            }
            Action::Save(generation_records(&key, index.metadata.clone(), bytes.expect("copy retains snapshot"), thumbnail)?)
        }
        SlotTransfer::Move => {
            // Leave immutable data in place and rename just the index. Check
            // every referenced record even when its earlier validation is hot.
            for (kind, extension) in [("snapshot", "sav"), ("thumbnail", "png")] {
                if kind == "thumbnail" && !index.metadata.has_thumbnail { continue; }
                let record = format!("{kind}-{}", index.generation);
                if !store(root, extension).contains(&record)? {
                    return Err(StorageError::InvalidSave(format!("missing generation record `{record}`")));
                }
            }
            Action::Move(GenerationRecord { key: key.clone(), extension: "hson".into(), payload: head })
        }
    };
    PreparedSlotMutation {
        stamp, store: heads, slot: destination.into(), key, previous: None,
        source: Some((source_key, index)), absent: false, action,
    }.refresh()
}

pub(crate) fn prepare_comment(root: &Path, slot: &str, comment: String) -> Result<PreparedSlotMutation, StorageError> {
    let key = index_key(slot)?;
    let heads = store(root, "hson");
    let stamp = heads.cache_stamp();
    let bytes = heads.read(&key)?.ok_or_else(|| StorageError::MissingSlot(slot.into()))?;
    let previous = decode_index(&bytes)?;
    let mut edited = (*previous).clone();
    edited.metadata.details.comment = comment;
    let payload = hson::to_vec(&edited).map_err(|error| StorageError::HsonData(error.to_string()))?;
    let record = GenerationRecord { key: key.clone(), extension: "hson".into(), payload };
    Ok(PreparedSlotMutation {
        stamp, store: heads, slot: slot.into(), key: key.clone(), previous: None,
        source: Some((key, previous)), absent: false, action: Action::EditComment(record),
    })
}

pub(crate) fn prepare_delete(
    root: &Path,
    slot: &str,
) -> Result<PreparedSlotMutation, StorageError> {
    let key = index_key(slot)?;
    let store = store(root, "hson");
    PreparedSlotMutation {
        stamp: store.cache_stamp(),
        store,
        slot: slot.into(),
        key,
        previous: None,
        source: None,
        absent: false,
        action: Action::Delete,
    }
    .refresh()
}

#[cfg(test)]
pub(super) fn publish_blocking(
    mut prepared: PreparedSlotMutation,
) -> Result<hiraku_storage::WriteQueued, StorageError> {
    loop {
        match prepared.publish()? {
            Publication::Queued(receipt) => return Ok(receipt),
            Publication::Refresh(stale) => prepared = stale.refresh()?,
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "slot_transfer_tests.rs"]
mod transfer_tests;

#[cfg(all(test, target_arch = "wasm32"))]
#[wasm_bindgen_test::wasm_bindgen_test]
async fn indexeddb_slot_move_atomically_replaces_destination_and_rejects_a_stale_source() {
    use hiraku_storage::{AsyncByteStorage, AsyncPlatformStorage, BufferedStorage, RuntimeStorageStatus};
    let (project, namespace) = ("hiraku-slot-transfer-test", "move");
    let storage = BufferedStorage::new("", namespace, "hson");
    let durable = AsyncPlatformStorage::new("", format!("{project}.{namespace}"), "hson");
    let changed = std::sync::Arc::new(event_listener::Event::new());
    let wake = changed.clone();
    hiraku_storage::set_runtime_waker(Some(std::sync::Arc::new(move || { wake.notify(usize::MAX); })));
    hiraku_storage::initialize_runtime(project, vec![storage.clone()]);
    loop {
        let listener = changed.listen();
        match hiraku_storage::runtime_status() {
            RuntimeStorageStatus::Ready => break,
            RuntimeStorageStatus::Failed(error) => panic!("IndexedDB initialization failed: {error}"),
            _ => listener.await,
        }
    }
    hiraku_storage::set_runtime_waker(None);
    let rename = |bytes: &[u8]| storage.enqueue_rename("source".into(), GenerationRecord {
        key: "target".into(), extension: "hson".into(), payload: bytes.into(),
    }).unwrap();
    storage.enqueue_write("source", b"saved generation").unwrap().wait().await.unwrap();
    storage.enqueue_write("target", b"old target").unwrap().wait().await.unwrap();
    let receipt = rename(b"saved generation");
    assert_eq!(storage.read("source").unwrap(), None);
    assert_eq!(storage.read("target").unwrap().as_deref(), Some(&b"saved generation"[..]));
    receipt.wait().await.unwrap();
    assert_eq!(durable.read("source").await.unwrap(), None);
    assert_eq!(durable.read("target").await.unwrap().as_deref(), Some(&b"saved generation"[..]));

    // Another tab replaced the source behind this runtime's cache. The
    // comparison and both writes share one IDB transaction.
    storage.enqueue_write("source", b"stale").unwrap().wait().await.unwrap();
    durable.write("source", b"newer").await.unwrap();
    assert!(rename(b"stale").wait().await.is_err());
    assert_eq!(durable.read("source").await.unwrap().as_deref(), Some(&b"newer"[..]));
    assert_eq!(durable.read("target").await.unwrap().as_deref(), Some(&b"saved generation"[..]));
    durable.remove("source").await.unwrap();
    durable.remove("target").await.unwrap();
}
