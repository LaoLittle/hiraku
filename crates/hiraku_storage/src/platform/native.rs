use std::path::{Path, PathBuf};

use crate::{ByteStorage, StorageError, validate_key};

/// Filesystem-backed storage selected on native targets.
#[derive(Clone, Debug)]
pub struct PlatformStorage {
    root: PathBuf,
    extension: String,
    cache: std::sync::Arc<NativeCache>,
}

#[derive(Debug)]
struct NativeCache {
    identity: u64,
    revision: std::sync::atomic::AtomicU64,
}

fn cache_for(root: &Path, namespace: &str) -> std::sync::Arc<NativeCache> {
    use std::sync::{Arc, LazyLock, Mutex, Weak};
    static CACHES: LazyLock<Mutex<std::collections::BTreeMap<(PathBuf, String), Weak<NativeCache>>>> = LazyLock::new(Default::default);
    let mut caches = CACHES.lock().unwrap_or_else(|error| error.into_inner());
    let raw_key = (root.to_owned(), namespace.to_owned());
    if let Some(cache) = caches.get(&raw_key).and_then(Weak::upgrade) { return cache; }
    // Resolve symlinks once per live backend, including not-yet-created roots.
    let canonical = root.ancestors().find_map(|ancestor| {
        let canonical = std::fs::canonicalize(ancestor).ok()?;
        let mut normalized = canonical;
        for component in root.strip_prefix(ancestor).ok()?.components() {
            match component {
                std::path::Component::CurDir => {}
                std::path::Component::ParentDir => { normalized.pop(); }
                component => normalized.push(component.as_os_str()),
            }
        }
        Some(normalized)
    }).unwrap_or_else(|| root.to_owned());
    let canonical_key = (canonical, namespace.to_owned());
    if let Some(cache) = caches.get(&canonical_key).and_then(Weak::upgrade) {
        caches.insert(raw_key, Arc::downgrade(&cache));
        return cache;
    }
    caches.retain(|_, cache| cache.strong_count() != 0);
    let cache = Arc::new(NativeCache {
        identity: crate::next_cache_revision(),
        revision: std::sync::atomic::AtomicU64::new(0),
    });
    caches.insert(raw_key, Arc::downgrade(&cache));
    caches.insert(canonical_key, Arc::downgrade(&cache));
    cache
}

struct CacheInvalidation<'a>(&'a PlatformStorage);

impl Drop for CacheInvalidation<'_> {
    fn drop(&mut self) { self.0.invalidate_cache(); }
}

impl PlatformStorage {
    pub(super) fn extension(&self) -> &str { &self.extension }

    pub fn cache_stamp(&self) -> crate::CacheStamp {
        crate::CacheStamp {
            identity: self.cache.identity,
            revision: self.cache.revision.load(std::sync::atomic::Ordering::Acquire),
        }
    }

    /// Invalidate decoded consumers after acceptance, raw mutation, or uncertain
    /// failure. Successful durability preserves the already-visible revision.
    pub fn invalidate_cache(&self) {
        self.cache.revision.store(crate::next_cache_revision(), std::sync::atomic::Ordering::Release);
    }

    #[cfg(test)]
    pub(super) fn remove_records(
        &self,
        records: &[crate::RemovalRecord],
    ) -> Result<(), StorageError> {
        crate::validate_removal(records)?;
        let _invalidate = CacheInvalidation(self);
        self.remove_accepted_records(records)
    }

    pub(super) fn remove_accepted_records(&self, records: &[crate::RemovalRecord]) -> Result<(), StorageError> {
        for record in records {
            let path = native_path(&self.root, &record.key, &record.extension)?;
            match std::fs::remove_file(path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    pub(super) fn rename_accepted_record(
        &self, source: &str, destination: &crate::GenerationRecord,
    ) -> Result<(), StorageError> {
        let from = native_path(&self.root, source, &destination.extension)?;
        let to = native_path(&self.root, &destination.key, &destination.extension)?;
        // The engine checked the source head while preparing the transfer. Do
        // not silently move a different head if another writer changed it.
        use std::io::Read;
        let mut file = std::fs::File::open(&from)?;
        let changed = || StorageError::Corrupt("source changed before rename".into());
        if file.metadata()?.len() != destination.payload.len() as u64 { return Err(changed()); }
        let mut buffer = [0; 8192];
        for chunk in destination.payload.chunks(buffer.len()) {
            let bytes = &mut buffer[..chunk.len()];
            file.read_exact(bytes)?;
            if bytes != chunk { return Err(changed()); }
        }
        drop(file);
        std::fs::rename(from, to)?;
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn publish_generation(
        &self,
        records: &[crate::GenerationRecord],
    ) -> Result<(), StorageError> {
        crate::validate_generation(records)?;
        let _invalidate = CacheInvalidation(self);
        self.publish_accepted_generation(records)
    }

    pub(super) fn publish_accepted_generation(&self, records: &[crate::GenerationRecord]) -> Result<(), StorageError> {
        use std::io::Write;
        std::fs::create_dir_all(&self.root)?;
        for record in &records[..records.len() - 1] {
            let path = native_path(&self.root, &record.key, &record.extension)?;
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)?;
            file.write_all(&record.payload)?;
            file.sync_all()?;
        }
        let index = records.last().expect("validated nonempty generation");
        let path = native_path(&self.root, &index.key, &index.extension)?;
        static NEXT_TEMP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let sequence = NEXT_TEMP.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let temp = self.root.join(format!(
            ".{}-{}-{sequence}.tmp",
            index.key,
            std::process::id()
        ));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        let result = (|| {
            file.write_all(&index.payload)?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&temp, path)?;
            Ok::<_, std::io::Error>(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
        result?;
        Ok(())
    }

    pub fn new(
        root: impl Into<PathBuf>,
        namespace: impl Into<String>,
        extension: impl Into<String>,
    ) -> Self {
        let namespace = namespace.into();
        let root = root.into();
        let root = if root.is_absolute() { root } else {
            std::env::current_dir().unwrap_or_default().join(root)
        };
        Self {
            cache: cache_for(&root, &namespace),
            root,
            extension: extension.into(),
        }
    }

    fn file_path(&self, key: &str) -> Result<PathBuf, StorageError> {
        native_path(&self.root, key, &self.extension)
    }
}

impl ByteStorage for PlatformStorage {
    fn contains(&self, key: &str) -> Result<bool, StorageError> {
        match std::fs::metadata(self.file_path(key)?) {
            Ok(metadata) => Ok(metadata.is_file()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    fn read_with_limit(&self, key: &str, max_bytes: usize) -> Result<Option<Vec<u8>>, StorageError> {
        use std::io::Read;
        let file = match std::fs::File::open(self.file_path(key)?) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let length = file.metadata()?.len();
        crate::check_read_length(length, max_bytes)?;
        let mut payload = Vec::new();
        payload.try_reserve_exact(length as usize)
            .map_err(|error| StorageError::Io(std::io::Error::other(error)))?;
        // The extra byte detects growth after metadata without an unbounded read.
        file.take((max_bytes as u64).saturating_add(1)).read_to_end(&mut payload)?;
        crate::check_read_length(payload.len() as u64, max_bytes)?;
        Ok(Some(payload))
    }

    fn write(&self, key: &str, payload: &[u8]) -> Result<(), StorageError> {
        let path = self.file_path(key)?;
        let _invalidate = CacheInvalidation(self);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, payload).map_err(Into::into)
    }

    fn remove(&self, key: &str) -> Result<(), StorageError> {
        let path = self.file_path(key)?;
        let _invalidate = CacheInvalidation(self);
        match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}

fn native_path(root: &Path, key: &str, extension: &str) -> Result<PathBuf, StorageError> {
    validate_key(key)?;
    Ok(root.join(format!("{key}.{extension}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removal_validates_the_entire_batch_before_deleting_and_preserves_other_records() {
        let root = std::env::temp_dir().join(format!(
            "hiraku-remove-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("test clock")
                .as_nanos()
        ));
        let storage = PlatformStorage::new(&root, "test", "hson");
        storage.write("alice", b"alice").expect("synthetic index");
        storage.write("bob", b"bob").expect("unrelated index");
        let record = |key: &str| crate::RemovalRecord {
            key: key.into(),
            extension: "hson".into(),
        };
        assert!(
            storage
                .remove_records(&[record("alice"), record("../bob")])
                .is_err()
        );
        assert!(
            storage
                .contains("alice")
                .expect("validation must precede deletion")
        );
        storage
            .remove_records(&[record("alice")])
            .expect("delete synthetic index");
        storage
            .remove_records(&[record("alice")])
            .expect("missing records are idempotent");
        assert!(!storage.contains("alice").expect("removed"));
        assert_eq!(
            storage.read("bob").expect("other index"),
            Some(b"bob".to_vec())
        );
        std::fs::create_dir(root.join("alice.hson"))
            .expect("synthetic publication removal failure");
        assert!(
            storage
                .remove_records(&[record("alice"), record("bob")])
                .is_err()
        );
        assert!(
            storage
                .contains("bob")
                .expect("later records survive an earlier I/O failure")
        );
        std::fs::remove_dir_all(&root).expect("remove synthetic directory");
    }

    #[test]
    fn generation_collision_preserves_published_index() {
        let root =
            std::env::temp_dir().join(format!("hiraku-generation-test-{}", std::process::id()));
        let storage = PlatformStorage::new(&root, "test", "hson");
        let record = |key: &str, payload: &[u8]| crate::GenerationRecord {
            key: key.into(),
            extension: "hson".into(),
            payload: payload.into(),
        };
        storage
            .publish_generation(&[record("alice", b"snapshot"), record("slot", b"first")])
            .expect("publish");
        assert!(
            storage
                .publish_generation(&[record("alice", b"replacement"), record("slot", b"second")])
                .is_err()
        );
        assert_eq!(
            storage.read("slot").expect("index"),
            Some(b"first".to_vec())
        );
        storage
            .publish_generation(&[record("bob", b"snapshot"), record("slot", b"second")])
            .expect("replace index");
        assert_eq!(
            storage.read("slot").expect("index"),
            Some(b"second".to_vec())
        );
        for key in ["alice", "bob", "slot"] {
            storage.remove(key).expect("remove fixture");
        }
        std::fs::remove_dir(root).expect("remove fixture directory");
    }

    #[test]
    fn native_backend_roundtrips_and_removes_bytes() {
        let root = std::env::temp_dir().join(format!("hiraku-storage-test-{}", std::process::id()));
        let storage = PlatformStorage::new(&root, "test", "bin");
        storage
            .write("quick", b"save payload")
            .expect("write succeeds");
        assert!(storage.contains("quick").expect("existence query succeeds"));
        assert!(storage.contains("../invalid").is_err());
        assert_eq!(
            storage.read("quick").expect("read succeeds"),
            Some(b"save payload".to_vec())
        );
        storage.remove("quick").expect("remove succeeds");
        assert!(
            !storage
                .contains("quick")
                .expect("missing key query succeeds")
        );
        assert_eq!(storage.read("quick").expect("missing read succeeds"), None);
        std::fs::remove_dir(root).expect("temporary directory is empty");
    }

    #[test]
    fn shared_directory_namespaces_keep_independent_cache_stamps() {
        let root = std::env::temp_dir().join(format!("hiraku-ns-cache-{}", std::process::id()));
        let saves = PlatformStorage::new(&root, "hiraku.save", "sav");
        let saves_index = PlatformStorage::new(&root, "hiraku.save", "index.hson");
        let profile = PlatformStorage::new(&root, "hiraku.profile.bhson", "bhson");
        assert_eq!(saves.cache_stamp().identity, saves_index.cache_stamp().identity);
        assert_ne!(saves.cache_stamp().identity, profile.cache_stamp().identity);
        let saves_before = saves.cache_stamp();
        profile.write("profile", b"data").expect("write profile");
        assert_eq!(saves.cache_stamp(), saves_before);
        std::fs::remove_dir_all(&root).expect("cleanup");
    }
}

#[cfg(test)]
#[path = "read_budget_tests.rs"]
mod read_budget_tests;
