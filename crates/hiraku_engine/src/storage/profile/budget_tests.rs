use super::{
    DOCUMENT_KEY, DOCUMENT_LIMITS, PlatformStorage, ProfileDocument, StorageError, decode_int,
    scalar_record, with_document, write_cached,
};
use hiraku_script::Value;
use hiraku_storage::ByteStorage;
use std::{
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "hiraku-profile-budget-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).expect("create owned fixture");
        Self(path)
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).expect("remove owned fixture");
    }
}

#[test]
fn rejected_profile_encoding_keeps_live_and_durable_data_then_accepts_a_valid_write() {
    let directory = Directory::new();
    let store = PlatformStorage::new(&directory.0, "profile-budget", "bhson");
    let disk = hiraku_storage::PlatformStorage::new(&directory.0, "profile-budget", "bhson");
    let initial = scalar_record(&Value::Int(7)).unwrap();
    with_document(store.clone(), |document, store, stamp| {
        write_cached(document, store, stamp, "counter", initial)
    })
    .unwrap();
    futures_lite::future::block_on(store.wait_for_durability()).unwrap();
    let before = disk.read(DOCUMENT_KEY).unwrap();
    let stamp = store.cache_stamp();
    let oversized = scalar_record(&Value::String("x".repeat(DOCUMENT_LIMITS.max_bytes))).unwrap();
    let rejected = with_document(store.clone(), |document, store, stamp| {
        write_cached(document, store, stamp, "counter", oversized)
    });
    assert!(matches!(rejected, Err(StorageError::Corrupt(_))));
    assert_eq!(store.cache_stamp(), stamp);
    assert_eq!(disk.read(DOCUMENT_KEY).unwrap(), before);
    assert_eq!(
        with_document(store.clone(), |document, _, _| decode_int(
            document.entries.get("counter").cloned()
        ))
        .unwrap(),
        7
    );
    let replacement = scalar_record(&Value::Int(11)).unwrap();
    with_document(store.clone(), |document, store, stamp| {
        write_cached(document, store, stamp, "counter", replacement)
    })
    .unwrap();
    futures_lite::future::block_on(store.wait_for_durability()).unwrap();
    let bytes = disk.read(DOCUMENT_KEY).unwrap().unwrap();
    let document = ProfileDocument::decode(Some(&bytes)).unwrap();
    assert_eq!(
        decode_int(document.entries.get("counter").cloned()).unwrap(),
        11
    );
}
