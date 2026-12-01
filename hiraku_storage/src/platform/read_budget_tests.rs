use super::PlatformStorage;
use crate::{
    AsyncByteStorage, AsyncPlatformStorage, BufferedStorage, ByteStorage, MAX_READ_BYTES,
    StorageError,
};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "hiraku-read-budget-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).expect("create owned fixture");
        Self(path)
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        if self.0.exists() {
            std::fs::remove_dir_all(&self.0).expect("remove owned fixture");
        }
    }
}

#[cfg(unix)]
#[test]
fn oversized_sparse_record_rejects_before_read_and_explicit_replacement_recovers() {
    let directory = Directory::new();
    let store = PlatformStorage::new(&directory.0, "budget", "bin");
    store.write("document", b"before").unwrap();
    store.write("other", b"untouched").unwrap();
    std::fs::OpenOptions::new()
        .write(true)
        .open(store.file_path("document").unwrap())
        .unwrap()
        .set_len(MAX_READ_BYTES as u64 + 1)
        .unwrap();
    assert!(matches!(
        store.read("document"),
        Err(StorageError::BudgetExceeded {
            max_bytes: MAX_READ_BYTES,
            ..
        })
    ));
    store.write("document", b"repaired").unwrap();
    assert_eq!(
        store.read("document").unwrap().as_deref(),
        Some(&b"repaired"[..])
    );
    assert_eq!(
        store.read("other").unwrap().as_deref(),
        Some(&b"untouched"[..])
    );
}

#[test]
fn queued_and_async_reads_share_limits_without_poisoning_durability() {
    let directory = Directory::new();
    let buffered = BufferedStorage::new(&directory.0, "budget", "bin");
    let disk = AsyncPlatformStorage::new(&directory.0, "budget", "bin");
    futures_lite::future::block_on(async {
        buffered
            .enqueue_write("document", b"seventeen bytes!!")
            .unwrap()
            .wait()
            .await
            .unwrap();
        assert!(matches!(
            buffered.read_with_limit("document", 16),
            Err(StorageError::BudgetExceeded { max_bytes: 16, .. })
        ));
        assert!(matches!(
            disk.read_with_limit("document", 16).await,
            Err(StorageError::BudgetExceeded { max_bytes: 16, .. })
        ));
        buffered
            .enqueue_write("document", b"recovered")
            .unwrap()
            .wait()
            .await
            .unwrap();
        assert_eq!(
            buffered.read_with_limit("document", 16).unwrap().as_deref(),
            Some(&b"recovered"[..])
        );
        assert_eq!(
            disk.read_with_limit("document", 16)
                .await
                .unwrap()
                .as_deref(),
            Some(&b"recovered"[..])
        );
        assert_eq!(disk.read_with_limit("missing", 0).await.unwrap(), None);
    });
}
