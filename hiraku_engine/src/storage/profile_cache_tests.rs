use super::*;

struct Fixture(std::path::PathBuf, PlatformStorage);
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("hiraku-profile-cache-{}", uuid::Uuid::new_v4()));
        Self(root.clone(), PlatformStorage::new(root, "isolated.profile", "bhson"))
    }
    fn read(&self, key: &str) -> Result<i64, StorageError> {
        with_document(self.1.clone(), |document, _, _| decode_int(document.entries.get(key).cloned()))
    }
    fn write(&self, key: &str, value: i64) -> Result<hiraku_storage::CacheStamp, StorageError> {
        with_document(self.1.clone(), |document, store, stamp| {
            write_cached(document, store, stamp, key, scalar_record(&Value::Int(value))?)?;
            Ok(*stamp)
        })
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = futures_lite::future::block_on(self.1.wait_for_durability());
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn read_progress_is_per_section_and_committed_only_after_leaving_a_page() {
    let fixture = Fixture::new();
    let page = |section, index, complete| reading_progress_in(fixture.1.clone(), section, index, complete).unwrap();
    assert!(!page("scene", 64, false));
    assert!(!page("scene", 64, false));
    assert!(!page("scene", 64, true));
    assert!(page("scene", 64, false));
    assert!(!page("scene", 63, false));
    assert!(!page("scene", 65, true));
    assert!(page("scene", 65, false));
    assert!(!page("other", 64, false));
    futures_lite::future::block_on(fixture.1.wait_for_durability()).unwrap();
    let stamp = fixture.1.cache_stamp();
    assert!(page("scene", 64, true));
    assert_eq!(fixture.1.cache_stamp(), stamp);
}

#[test]
fn decoded_profile_preserves_order_noops_and_backend_identity() {
    let alice = Fixture::new();
    let bob = Fixture::new();
    alice.write("first", 7).unwrap();
    futures_lite::future::block_on(alice.1.wait_for_durability()).unwrap();
    let first = alice.1.cache_stamp();
    alice.write("first", 7).unwrap();
    assert_eq!(alice.1.cache_stamp(), first, "unchanged writes do not publish");
    alice.write("second", 11).unwrap();
    assert_ne!(alice.1.cache_stamp(), first);
    assert_eq!(alice.read("first").unwrap(), 7);
    assert_eq!(alice.read("second").unwrap(), 11);
    assert_eq!(bob.read("first").unwrap(), 0, "same namespace does not alias a different native root");
    bob.write("first", 99).unwrap();
    assert_eq!(alice.read("first").unwrap(), 7);
    assert_eq!(bob.read("first").unwrap(), 99);
    futures_lite::future::block_on(bob.1.wait_for_durability()).unwrap();
    let unchanged = bob.1.cache_stamp();
    assert!(bob.write(" ", 5).is_err());
    assert_eq!(bob.1.cache_stamp(), unchanged);
}

#[test]
fn accepted_backend_changes_and_failed_publication_never_serve_stale_profile() {
    let fixture = Fixture::new();
    fixture.write("counter", 3).unwrap();
    fixture.1.enqueue_write(DOCUMENT_KEY, b"not bhson").unwrap();
    assert!(fixture.read("counter").is_err(), "backend revision invalidates decoded data");
    let mut document = ProfileDocument::decode(None).unwrap();
    document.insert("counter", scalar_record(&Value::Int(13)).unwrap()).unwrap();
    fixture.1.enqueue_write(DOCUMENT_KEY, &document.encode().unwrap()).unwrap();
    assert_eq!(fixture.read("counter").unwrap(), 13);

    let failed = Fixture::new();
    assert_eq!(failed.read("counter").unwrap(), 0);
    std::fs::create_dir_all(failed.0.join("profile.bhson")).unwrap();
    let before = failed.1.cache_stamp();
    let accepted = failed.write("counter", 5).expect("publication accepted before durability");
    assert_ne!(accepted, before);
    assert!(futures_lite::future::block_on(failed.1.wait_for_durability()).is_err());
    assert_ne!(failed.1.cache_stamp(), accepted, "durability failure invalidates the speculative document");
    assert!(failed.read("counter").is_err(), "a failed publication is not a visible success");
    assert_eq!(fixture.read("counter").unwrap(), 13, "failure cannot poison another backend identity");
}

#[cfg(unix)]
#[test]
fn cold_profile_read_does_not_block_another_warm_document() {
    use std::io::Write;
    use std::sync::mpsc;
    use std::time::Duration;
    const CHILD: &str = "HIRAKU_PROFILE_COLD_READ_CHILD";
    let name = format!("{}::cold_profile_read_does_not_block_another_warm_document",
        module_path!().split_once("::").unwrap().1);
    if std::env::var(CHILD).ok().as_deref() != Some(name.as_str()) {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &name, "--nocapture", "--test-threads=1"])
            .env(CHILD, &name).status().unwrap();
        assert!(status.success(), "isolated profile read process failed");
        return;
    }
    let hot = Fixture::new();
    hot.write("counter", 42).unwrap();
    futures_lite::future::block_on(hot.1.wait_for_durability()).unwrap();
    let cold = Fixture::new();
    std::fs::create_dir(&cold.0).unwrap();
    let path = cold.0.join("profile.bhson");
    assert!(std::process::Command::new("mkfifo").arg(&path).status().unwrap().success());
    let store = cold.1.clone();
    let reader = std::thread::spawn(move || with_document(store, |document, _, _|
        decode_int(document.entries.get("counter").cloned())));
    // Opening the writer rendezvous with the real filesystem reader. Keeping
    // it open without bytes pins that read until the warm lookup has returned.
    let mut writer = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    let mut document = ProfileDocument::decode(None).unwrap();
    document.insert("counter", scalar_record(&Value::Int(13)).unwrap()).unwrap();
    let bytes = document.encode().unwrap();
    let (release, released) = mpsc::channel();
    let producer = std::thread::spawn(move || {
        let timed_out = released.recv_timeout(Duration::from_secs(5)).is_err();
        writer.write_all(&bytes).unwrap();
        drop(writer);
        timed_out
    });
    let value = hot.read("counter");
    let _ = release.send(());
    let timed_out = producer.join().unwrap();
    let loaded = reader.join().unwrap().unwrap();
    assert_eq!(value.unwrap(), 42);
    assert_eq!(loaded, 13);
    assert!(!timed_out, "warm profile read waited for an unrelated cold filesystem read");
}
