use crate::{BufferedStorage, ByteStorage, GenerationRecord, PlatformStorage, RemovalRecord};
use futures_lite::future::block_on;
use std::path::PathBuf;

struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!("hiraku-queued-{}-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        std::fs::create_dir(&root).unwrap();
        Self(root)
    }
    fn store(&self) -> BufferedStorage { BufferedStorage::new(&self.0, "queued", "bin") }
}
impl Drop for Directory {
    fn drop(&mut self) { std::fs::remove_dir_all(&self.0).expect("remove owned queued-storage fixture"); }
}
fn record(key: &str, payload: &[u8]) -> GenerationRecord {
    GenerationRecord { key: key.into(), extension: "bin".into(), payload: payload.into() }
}
fn removal(key: &str) -> RemovalRecord { RemovalRecord { key: key.into(), extension: "bin".into() } }

#[test]
fn queued_generations_delete_and_replacement_publish_in_caller_order() {
    let directory = Directory::new();
    let store = directory.store();
    let first = store.enqueue_generation(vec![record("first", b"one"), record("index", b"first")]).unwrap();
    let deletion = store.enqueue_remove(vec![removal("index"), removal("first")]).unwrap();
    let last = store.enqueue_generation(vec![record("second", b"two"), record("index", b"second")]).unwrap();
    let accepted = last.cache_stamp();
    assert_eq!(directory.store().read("index").unwrap(), Some(b"second".to_vec()));
    assert!(!store.contains("first").unwrap());
    block_on(first.wait()).unwrap();
    block_on(deletion.wait()).unwrap();
    block_on(last.wait()).unwrap();
    assert_eq!(store.cache_stamp(), accepted, "durability preserves the accepted visible contents");
    let disk = PlatformStorage::new(&directory.0, "queued", "bin");
    assert_eq!(disk.read("index").unwrap(), Some(b"second".to_vec()));
    assert_eq!(disk.read("second").unwrap(), Some(b"two".to_vec()));
    assert_eq!(disk.read("first").unwrap(), None);
    disk.write("index", b"external").unwrap();
    assert_ne!(store.cache_stamp(), accepted, "raw mutations invalidate decoded consumers");
    assert_eq!(store.read("index").unwrap(), Some(b"external".to_vec()));
}

#[test]
fn failed_publication_invalidates_only_its_backend_and_exact_receipt() {
    let directory = Directory::new();
    let bad_root = directory.0.join("bad");
    std::fs::write(&bad_root, b"not a directory").unwrap();
    let bad = BufferedStorage::new(&bad_root, "queued", "bin");
    let good = BufferedStorage::new(directory.0.join("good"), "queued", "bin");
    let failed = bad.enqueue_write("value", b"speculative").unwrap();
    let accepted = failed.cache_stamp();
    let durable = good.enqueue_write("value", b"durable").unwrap();
    assert!(block_on(failed.wait()).is_err());
    block_on(durable.wait()).unwrap();
    assert_ne!(bad.cache_stamp(), accepted);
    assert!(bad.check_available().is_err());
    assert!(bad.read("value").is_err(), "failed speculative bytes are not cached successes");
    assert_eq!(good.read("value").unwrap(), Some(b"durable".to_vec()));
    block_on(good.wait_for_durability()).unwrap();
    assert!(block_on(bad.wait_for_durability()).is_err());
}

#[test]
fn retired_cleanup_failure_preserves_publication_but_real_delete_failure_does_not() {
    let directory = Directory::new();
    let store = directory.store();
    std::fs::create_dir(directory.0.join("retired.bin")).unwrap();
    let published = store.enqueue_write("index", b"new generation").unwrap();
    let cleanup = store.enqueue_reclaim(vec![removal("retired")]).unwrap();
    block_on(published.clone().wait()).unwrap();
    block_on(cleanup.wait()).unwrap();
    assert_eq!(store.read("index").unwrap(), Some(b"new generation".to_vec()));
    let actual_delete = store.enqueue_remove(vec![removal("retired")]).unwrap();
    assert!(block_on(actual_delete.wait()).is_err());
    assert!(store.read("index").is_err());
    assert!(matches!(published.try_result(), Some(Ok(()))),
        "a later failure must not retroactively fail an earlier durable receipt");
}

#[test]
fn a_missing_publication_barrier_does_not_mutate_backend_revision() {
    let directory = Directory::new();
    let store = directory.store();
    let before = store.cache_stamp();
    block_on(store.durability_barrier().unwrap().wait()).unwrap();
    assert_eq!(store.cache_stamp(), before);
    assert!(!store.contains("index").unwrap());
    block_on(store.enqueue_write("index", b"present").unwrap().wait()).unwrap();
    let deletion = store.enqueue_remove(vec![removal("index")]).unwrap();
    assert!(!store.contains("index").unwrap());
    let absent = store.durability_barrier().unwrap();
    block_on(absent.wait()).unwrap();
    block_on(deletion.wait()).unwrap();
    assert_eq!(PlatformStorage::new(&directory.0, "queued", "bin").read("index").unwrap(), None);
}

#[test]
fn completed_receipts_survive_a_new_runtime_epoch() {
    let directory = Directory::new();
    let store = directory.store();
    let completed = store.enqueue_write("value", b"before reset").unwrap();
    block_on(completed.clone().wait()).unwrap();
    crate::initialize_runtime("new epoch", vec![store.clone()]);
    assert!(matches!(completed.try_result(), Some(Ok(()))));
    block_on(store.enqueue_write("value", b"after reset").unwrap().wait()).unwrap();
    assert_eq!(store.read("value").unwrap(), Some(b"after reset".to_vec()));
    block_on(completed.wait()).unwrap();
    crate::initialize_runtime("", vec![]);
}
