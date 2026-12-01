use super::*;
use crate::storage::slots::{delete_slot_at, load_save_data_from_root, require_index, slot_exists_at, thumbnail_from_root, write_save_data_to_root};
use futures_lite::future::block_on;
use std::{fs, path::PathBuf};

struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("hiraku-transfer-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
    fn save(&self, slot: &str, preview: &[u8]) {
        let data = SaveGameData { resume_script: format!("{slot}.hks"), thumbnail_png: preview.into(), ..Default::default() };
        block_on(write_save_data_to_root(&self.0, slot, &data).unwrap().wait()).unwrap();
    }
    fn prepare(&self, op: SlotTransfer) -> Result<PreparedSlotMutation, StorageError> {
        block_on(prepare_transfer(&self.0, op, "source", "target"))
    }
    fn head(&self, slot: &str) -> PathBuf {
        self.0.join(format!("{}.hson", index_key(slot).unwrap()))
    }
    fn settle(&self) { block_on(store(&self.0, "hson").wait_for_durability()).unwrap(); }
}
impl Drop for Directory {
    fn drop(&mut self) { fs::remove_dir_all(&self.0).unwrap(); }
}

#[test]
fn copy_and_move_preserve_exact_checkpoint_metadata_and_preview_overwrite_independently() {
    let dir = Directory::new();
    dir.save("source", b"source preview");
    dir.save("target", b"older preview");
    block_on(publish_blocking(prepare_comment(&dir.0, "source", "My annotation".into()).unwrap()).unwrap().wait()).unwrap();
    let source = require_index(&dir.0, "source").unwrap();
    let original_target = require_index(&dir.0, "target").unwrap();
    let source_payload = format!("snapshot-{}", source.generation);
    let mut payload = read_generation(&dir.0, &source, "snapshot", "sav").unwrap();
    payload.extend_from_slice(&[0x78, 0x37]); // Unknown protobuf field: a decode/re-encode would lose it.
    block_on(store(&dir.0, "sav").enqueue_write(&source_payload, &payload).unwrap().wait()).unwrap();

    block_on(publish_blocking(dir.prepare(SlotTransfer::Copy).unwrap()).unwrap().wait()).unwrap();
    dir.settle();
    let copied = require_index(&dir.0, "target").unwrap();
    assert_ne!(copied.generation, source.generation);
    assert_ne!(copied.generation, original_target.generation);
    for slot in ["source", "target"] {
        let head = require_index(&dir.0, slot).unwrap();
        assert_eq!(head.metadata.version, source.metadata.version);
        assert_eq!(head.metadata.resume_script, "source.hks");
        assert!(head.metadata.has_thumbnail);
        assert_eq!(head.metadata.details.comment, "My annotation");
        assert_eq!(read_generation(&dir.0, &head, "snapshot", "sav").unwrap(), payload);
        assert_eq!(thumbnail_from_root(&dir.0, slot).unwrap(), b"source preview");
        assert_eq!(load_save_data_from_root(&dir.0, slot).unwrap().resume_script, "source.hks");
    }
    assert!(!dir.0.join(format!("snapshot-{}.sav", original_target.generation)).exists());
    assert!(!dir.0.join(format!("thumbnail-{}.png", original_target.generation)).exists());

    // Editing one copy does not affect the other. Now move the unillustrated
    // replacement onto the illustrated copy and ensure its old preview disappears.
    dir.save("source", &[]);
    assert_eq!(thumbnail_from_root(&dir.0, "target").unwrap(), b"source preview");
    let moved_head = fs::read(dir.head("source")).unwrap();
    block_on(publish_blocking(dir.prepare(SlotTransfer::Move).unwrap()).unwrap().wait()).unwrap();
    dir.settle();
    assert!(!slot_exists_at(&dir.0, "source").unwrap());
    assert!(!dir.head("source").exists());
    assert_eq!(fs::read(dir.head("target")).unwrap(), moved_head);
    assert!(thumbnail_from_root(&dir.0, "target").unwrap().is_empty());
    assert!(require_index(&dir.0, "target").unwrap().metadata.details.comment.is_empty());
    assert_eq!(load_save_data_from_root(&dir.0, "target").unwrap().resume_script, "source.hks");
    assert!(!dir.0.join(format!("thumbnail-{}.png", copied.generation)).exists());
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 2);
}

#[test]
fn titled_slots_keep_captured_dialogue_through_comments_and_deletion() {
    let dir = Directory::new();
    let mut data = SaveGameData::default();
    data.dialogue_history.push(crate::state::DialogueSnapshot {
        speaker: "Alice".into(), text: "Earlier".into(), voice: "voice-1".into(),
        summary: None,
    });
    let historical = SlotDetails::capture("Chapter".into(), &data);
    assert_eq!(historical.line, "Earlier");
    data.scene.dialogue = Some(crate::state::DialogueSnapshot {
        speaker: "Bob".into(), text: "Now".into(), voice: "voice-2".into(),
        summary: None,
    });
    data.dialogue_history.last_mut().unwrap().summary = Some("#text(\"Short caption\")".into());
    let caption = SlotDetails::capture("Chapter".into(), &data);
    assert_eq!((caption.speaker.as_str(), caption.line.as_str(), caption.voice.as_str()),
        ("Alice", "#text(\"Short caption\")", "voice-1"));
    data.dialogue_history.last_mut().unwrap().summary = None;
    let details = SlotDetails::capture("Chapter".into(), &data);
    block_on(publish_blocking(prepare_save(&dir.0, "source", data, details.clone()).unwrap()).unwrap().wait()).unwrap();
    assert_eq!(super::super::details_at(&dir.0, "source").unwrap(), details);
    let before = require_index(&dir.0, "source").unwrap();
    block_on(publish_blocking(prepare_comment(&dir.0, "source", "note".into()).unwrap()).unwrap().wait()).unwrap();
    let after = require_index(&dir.0, "source").unwrap();
    assert_eq!(before.generation, after.generation);
    assert_eq!(after.metadata.details, SlotDetails {
        title: "Chapter".into(), speaker: "Bob".into(), line: "Now".into(), voice: "voice-2".into(), comment: "note".into(),
    });
    block_on(publish_blocking(dir.prepare(SlotTransfer::Move).unwrap()).unwrap().wait()).unwrap();
    assert_eq!(super::super::details_at(&dir.0, "target").unwrap(), after.metadata.details);
    assert_eq!(super::super::details_at(&dir.0, "source").unwrap(), SlotDetails::default());
    let stale = prepare_comment(&dir.0, "target", "stale".into()).unwrap();
    block_on(delete_slot_at(&dir.0, "target").unwrap().wait()).unwrap();
    assert!(publish_blocking(stale).is_err());
    assert!(prepare_comment(&dir.0, "target", "missing".into()).is_err());
    assert_eq!(super::super::details_at(&dir.0, "target").unwrap(), SlotDetails::default());
    dir.settle();
}

#[test]
fn transfer_rejects_missing_or_damaged_source_before_replacing_destination() {
    let dir = Directory::new();
    dir.save("target", b"retained");
    let target_head = fs::read(dir.head("target")).unwrap();
    let check = || {
        for op in [SlotTransfer::Copy, SlotTransfer::Move] {
            assert!(dir.prepare(op).is_err());
            assert_eq!(fs::read(dir.head("target")).unwrap(), target_head);
            assert_eq!(thumbnail_from_root(&dir.0, "target").unwrap(), b"retained");
        }
    };
    check();
    dir.save("source", b"illustrated");
    let source = require_index(&dir.0, "source").unwrap();
    fs::remove_file(dir.0.join(format!("thumbnail-{}.png", source.generation))).unwrap();
    check();
    dir.save("source", &[]);
    let source = require_index(&dir.0, "source").unwrap();
    block_on(store(&dir.0, "sav").enqueue_write(&format!("snapshot-{}", source.generation), &[0xff]).unwrap().wait()).unwrap();
    check();
    dir.save("source", &[]);
    let mut index = (*require_index(&dir.0, "source").unwrap()).clone();
    index.metadata.resume_script = "mismatched.hks".into();
    block_on(store(&dir.0, "hson").enqueue_write(&index_key("source").unwrap(), &hson::to_vec(&index).unwrap()).unwrap().wait()).unwrap();
    check();
    dir.settle();
}

#[test]
fn failed_publications_preserve_both_previous_heads_and_do_not_reclaim_their_records() {
    for op in [SlotTransfer::Copy, SlotTransfer::Move] {
        let dir = Directory::new();
        dir.save("source", b"source preview");
        dir.save("target", b"target preview");
        let pending = dir.prepare(op).unwrap();
        let target_head = fs::read(dir.head("target")).unwrap();
        let source_head = fs::read(dir.head("source")).unwrap();
        let source = require_index(&dir.0, "source").unwrap();
        let target = require_index(&dir.0, "target").unwrap();
        match &pending.action {
            Action::Save(records) => {
                // A collision causes immutable-data creation to fail, before replacing the head.
                fs::write(dir.0.join(format!("{}.sav", records[0].key)), b"collision").unwrap();
            }
            Action::Move(_) => {
                // Same slot, different persisted head between preparation and commit. No cache invalidation.
                let mut changed = source_head.clone();
                changed.push(b' ');
                fs::write(dir.head("source"), changed).unwrap();
            }
            _ => unreachable!(),
        }
        let current_source = fs::read(dir.head("source")).unwrap();
        let receipt = publish_blocking(pending).unwrap();
        assert!(block_on(receipt.wait()).is_err());
        assert_eq!(fs::read(dir.head("source")).unwrap(), current_source);
        assert_eq!(fs::read(dir.head("target")).unwrap(), target_head);
        for index in [source, target] {
            assert!(dir.0.join(format!("snapshot-{}.sav", index.generation)).exists());
            assert!(dir.0.join(format!("thumbnail-{}.png", index.generation)).exists());
        }
    }
}

#[test]
fn stale_transfer_cannot_remove_or_copy_a_replaced_source() {
    for op in [SlotTransfer::Move, SlotTransfer::Copy] {
        let dir = Directory::new();
        dir.save("source", b"first");
        let pending = dir.prepare(op).unwrap();
        block_on(delete_slot_at(&dir.0, "source").unwrap().wait()).unwrap();
        dir.save("source", b"second");
        assert!(publish_blocking(pending).is_err());
        assert!(!slot_exists_at(&dir.0, "target").unwrap());
        assert_eq!(thumbnail_from_root(&dir.0, "source").unwrap(), b"second");
        dir.settle();
    }
}
