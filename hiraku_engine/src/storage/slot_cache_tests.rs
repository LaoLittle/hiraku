use super::*;

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self { Self(std::env::temp_dir().join(format!("hiraku-slot-cache-{}", uuid::Uuid::new_v4()))) }
    fn save(&self, slot: &str, script: &str) {
        write_save_data_to_root(&self.0, slot, &SaveGameData { resume_script: script.into(), ..Default::default() }).unwrap();
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = futures_lite::future::block_on(store(&self.0, "hson").wait_for_durability());
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn slot_summaries_track_publication_corruption_delete_and_root_identity() {
    let alice = Fixture::new();
    let bob = Fixture::new();
    assert!(!slot_exists_at(&alice.0, "slot").unwrap());
    alice.save("slot", "first.hks");
    bob.save("slot", "other.hks");
    assert_eq!(metadata_from_root(&alice.0, "slot").unwrap().resume_script, "first.hks");
    assert_eq!(metadata_from_root(&bob.0, "slot").unwrap().resume_script, "other.hks");
    assert_eq!(error_from_root(&alice.0, "slot").unwrap(), None);
    let index = require_index(&alice.0, "slot").unwrap();
    store(&alice.0, "sav").enqueue_write(&format!("snapshot-{}", index.generation), &[0xff]).unwrap();
    let error = error_from_root(&alice.0, "slot").unwrap().expect("corrupt snapshot diagnostic");
    assert_eq!(error_from_root(&alice.0, "slot").unwrap(), Some(error));
    alice.save("slot", "replacement.hks");
    assert_eq!(error_from_root(&alice.0, "slot").unwrap(), None);
    assert_eq!(metadata_from_root(&alice.0, "slot").unwrap().resume_script, "replacement.hks");
    delete_slot_at(&alice.0, "slot").unwrap();
    assert!(!slot_exists_at(&alice.0, "slot").unwrap());
    assert_eq!(error_from_root(&alice.0, "slot").unwrap(), None);
    assert!(matches!(metadata_from_root(&alice.0, "slot"), Err(StorageError::MissingSlot(_))));
    assert!(slot_exists_at(&bob.0, "slot").unwrap());
}

#[test]
fn malformed_publications_remain_occupied_and_report_the_original_error() {
    let fixture = Fixture::new();
    fixture.save("slot", "story.hks");
    assert_eq!(error_from_root(&fixture.0, "slot").unwrap(), None);
    store(&fixture.0, "hson").enqueue_write(&index_key("slot").unwrap(), b"invalid hson").unwrap();
    assert!(slot_exists_at(&fixture.0, "slot").unwrap());
    let expected = load_save_data_from_root(&fixture.0, "slot").unwrap_err().to_string();
    assert_eq!(error_from_root(&fixture.0, "slot").unwrap(), Some(expected));
    delete_slot_at(&fixture.0, "slot").unwrap();
    assert!(!slot_exists_at(&fixture.0, "slot").unwrap());
}
