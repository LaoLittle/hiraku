//! Project-owned durable data in one document, outside SaveGameData.
use hiraku_script::{Value, hson::HsonValue, symbol::SymbolManifest};
#[cfg(test)]
use hiraku_storage::ByteStorage;
use hiraku_storage::{BufferedStorage as PlatformStorage, StorageError};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const DOCUMENT_KEY: &str = "profile";
const DOCUMENT_LIMITS: hiraku_script::bhson::Limits = hiraku_script::bhson::Limits {
    max_bytes: 16 * 1024 * 1024,
    max_depth: hiraku_script::bhson::Limits::DEFAULT.max_depth,
    max_values: 262_144,
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProfileDocument {
    version: u32,
    entries: BTreeMap<String, HsonValue>,
}

impl ProfileDocument {
    fn decode(bytes: Option<&[u8]>) -> Result<Self, String> {
        let Some(bytes) = bytes else {
            return Ok(Self {
                version: 1,
                entries: BTreeMap::new(),
            });
        };
        let document: Self = hiraku_script::bhson::from_slice_with_limits(bytes, DOCUMENT_LIMITS)
            .map_err(|error| error.to_string())?;
        if document.version != 1 {
            return Err("unsupported profile document version".into());
        }
        Ok(document)
    }

    fn encode(&self) -> Result<Vec<u8>, StorageError> {
        hiraku_script::bhson::to_vec_with_limits(self, DOCUMENT_LIMITS)
            .map_err(|error| StorageError::Corrupt(error.to_string()))
    }

    #[cfg(test)]
    fn insert(&mut self, id: &str, value: HsonValue) -> Result<bool, StorageError> {
        let key = key(id)?;
        if self.entries.get(key) == Some(&value) {
            return Ok(false);
        }
        self.entries.insert(key.to_owned(), value);
        Ok(true)
    }
}

struct ProfileCache {
    store: PlatformStorage,
    stamp: hiraku_storage::CacheStamp,
    document: Result<ProfileDocument, String>,
}

static CACHE: std::sync::LazyLock<std::sync::Mutex<Option<ProfileCache>>> =
    std::sync::LazyLock::new(Default::default);
static LOAD_GATE: std::sync::LazyLock<std::sync::Mutex<()>> =
    std::sync::LazyLock::new(Default::default);

fn with_document<T>(
    store: PlatformStorage,
    apply: impl FnOnce(&mut ProfileDocument, &PlatformStorage, &mut hiraku_storage::CacheStamp) -> Result<T, StorageError>,
) -> Result<T, StorageError> {
    store.check_available()?;
    let mut cache = loop {
        let cache = CACHE.lock().unwrap_or_else(|error| error.into_inner());
        if cache.as_ref().is_some_and(|cache| cache.stamp == store.cache_stamp()) {
            break cache;
        }
        drop(cache);
        // Serialize cold loads without making hot readers wait for filesystem
        // IO or decoding. Recheck after admission and before installation.
        let _loading = LOAD_GATE.lock().unwrap_or_else(|error| error.into_inner());
        let cache = CACHE.lock().unwrap_or_else(|error| error.into_inner());
        let stamp = store.cache_stamp();
        if cache.as_ref().is_some_and(|cache| cache.stamp == stamp) {
            break cache;
        }
        drop(cache);
        let document = ProfileDocument::decode(
            store.read_with_limit(DOCUMENT_KEY, DOCUMENT_LIMITS.max_bytes)?.as_deref(),
        );
        let mut cache = CACHE.lock().unwrap_or_else(|error| error.into_inner());
        if store.cache_stamp() != stamp { continue; }
        *cache = Some(ProfileCache { store, stamp, document });
        break cache;
    };
    let cache = cache.as_mut().expect("decoded profile cache");
    let document = cache.document.as_mut().map_err(|error| StorageError::Corrupt(error.clone()))?;
    apply(document, &cache.store, &mut cache.stamp)
}

pub(crate) fn warm() -> Result<(), StorageError> {
    with_document(backend(), |_, _, _| Ok(()))
}

/// A UI frame never waits for a writer, a cold read, or document decoding.
pub(super) fn cached_record(
    store: &PlatformStorage,
    id: &str,
) -> Option<Result<Option<HsonValue>, StorageError>> {
    let key = match key(id) {
        Ok(key) => key,
        Err(error) => return Some(Err(error)),
    };
    if let Err(error) = store.check_available() { return Some(Err(error)); }
    let cache = match CACHE.try_lock() {
        Ok(cache) => cache,
        Err(std::sync::TryLockError::Poisoned(error)) => error.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return None,
    };
    let cache = cache.as_ref().filter(|cache| cache.stamp == store.cache_stamp())?;
    Some(cache.document.as_ref()
        .map(|document| document.entries.get(key).cloned())
        .map_err(|error| StorageError::Corrupt(error.clone())))
}

pub(super) fn warm_backend(store: PlatformStorage) -> Result<(), StorageError> {
    with_document(store, |_, _, _| Ok(()))
}

/// Observers compare the backend's visible revision, not individual callback
/// names. Both Story and UI writes pass through the same decoded document.
pub(crate) fn revision() -> hiraku_storage::CacheStamp {
    backend().cache_stamp()
}

fn read_record(id: &str) -> Result<Option<HsonValue>, StorageError> {
    let key = key(id)?;
    with_document(backend(), |document, _, _| Ok(document.entries.get(key).cloned()))
}

fn write_cached(
    document: &mut ProfileDocument,
    store: &PlatformStorage,
    stamp: &mut hiraku_storage::CacheStamp,
    id: &str,
    value: HsonValue,
) -> Result<(), StorageError> {
    let key = key(id)?;
    if document.entries.get(key) == Some(&value) { return Ok(()); }
    let previous = document.entries.insert(key.to_owned(), value);
    let result = document.encode().and_then(|payload| {
        store.enqueue_generation(vec![hiraku_storage::GenerationRecord {
            key: DOCUMENT_KEY.into(), extension: "bhson".into(), payload,
        }]).map(|receipt| receipt.cache_stamp())
    });
    match result {
        Ok(accepted_stamp) => {
            *stamp = accepted_stamp;
            Ok(())
        }
        Err(error) => {
            if let Some(previous) = previous { document.entries.insert(key.to_owned(), previous); }
            else { document.entries.remove(key); }
            // Keep the prior stamp: uncertain publication must reload the
            // actual backend, never bless the speculative decoded document.
            Err(error)
        }
    }
}

fn write_record(id: &str, value: HsonValue) -> Result<(), StorageError> {
    key(id)?;
    with_document(backend(), |document, store, stamp| write_cached(document, store, stamp, id, value))
}

pub(super) fn backend() -> PlatformStorage {
    static BACKEND: std::sync::LazyLock<std::sync::Mutex<Option<(std::path::PathBuf, PlatformStorage)>>> =
        std::sync::LazyLock::new(Default::default);
    let root = super::save_root_path();
    let mut backend = BACKEND.lock().unwrap_or_else(|error| error.into_inner());
    if let Some((cached_root, store)) = backend.as_ref()
        && cached_root == &root
    {
        return store.clone();
    }
    let store = PlatformStorage::new(&root, "hiraku.profile.bhson", "bhson");
    *backend = Some((root, store.clone()));
    store
}

fn key(id: &str) -> Result<&str, StorageError> {
    if id.trim().is_empty() {
        return Err(StorageError::InvalidKey);
    }
    Ok(id)
}

pub(crate) fn read_object(id: &str, symbols: &SymbolManifest) -> Result<Option<Value>, String> {
    read_record(id)
        .map_err(|error| error.to_string())?
        .map(|value| hiraku_script::persistence::from_value(value, symbols))
        .transpose()
}

pub(crate) fn write_object(id: &str, value: &Value, symbols: &SymbolManifest) -> Result<(), String> {
    // Fully validate before touching the existing record.
    let value = hiraku_script::persistence::to_value(value, symbols)?;
    write_record(id, value).map_err(|error| error.to_string())
}

#[cfg(test)]
pub(crate) fn read_bool(id: &str) -> Result<bool, StorageError> {
    decode_bool(read_record(id)?)
}

#[cfg(test)]
pub(crate) fn write_bool(id: &str, value: bool) -> Result<(), StorageError> {
    write_record(id, scalar_record(&Value::Bool(value))?)
}

/// Missing project-owned counters start at zero, independently of save slots.
#[cfg(test)]
pub(crate) fn read_int(id: &str) -> Result<i64, StorageError> {
    decode_int(read_record(id)?)
}

#[cfg(test)]
pub(crate) fn write_int(id: &str, value: i64) -> Result<(), StorageError> {
    write_record(id, scalar_record(&Value::Int(value))?)
}

/// Sample before presentation; commit only when the conductor leaves the page.
/// One integer holds 64 flags. Replaying a page does not enqueue another write.
pub(crate) fn reading_progress(section: &str, index: u32, complete: bool) -> Result<bool, StorageError> {
    reading_progress_in(backend(), section, index, complete)
}

fn reading_progress_in(store: PlatformStorage, section: &str, index: u32, complete: bool) -> Result<bool, StorageError> {
    let index = index.checked_sub(1).ok_or(StorageError::InvalidKey)?;
    let id = format!("hiraku/read/{section}/{}", index / 64);
    let mask = 1_i64 << (index % 64);
    with_document(store, |doc, store, stamp| {
        let bits = decode_int(doc.entries.get(&id).cloned())?;
        if bits & mask != 0 { return Ok(true); }
        if complete { write_cached(doc, store, stamp, &id, scalar_record(&Value::Int(bits | mask))?)?; }
        Ok(false)
    })
}

fn scalar_record(value: &Value) -> Result<HsonValue, StorageError> {
    hiraku_script::persistence::to_value(value, &SymbolManifest::default())
        .map_err(StorageError::Corrupt)
}

pub(super) fn decode_int(payload: Option<HsonValue>) -> Result<i64, StorageError> {
    let Some(payload) = payload else {
        return Ok(0);
    };
    match hiraku_script::persistence::from_value(payload, &SymbolManifest::default())
        .map_err(StorageError::Corrupt)?
    {
        Value::Int(value) => Ok(value),
        _ => Err(StorageError::Corrupt("profile value expects Int".into())),
    }
}

#[cfg(test)]
fn read_from(store: &impl ByteStorage, id: &str) -> Result<bool, StorageError> {
    let mut document = ProfileDocument::decode(store.read(DOCUMENT_KEY)?.as_deref()).map_err(StorageError::Corrupt)?;
    decode_bool(document.entries.remove(key(id)?))
}

#[cfg(test)]
pub(super) fn decode_bool(payload: Option<HsonValue>) -> Result<bool, StorageError> {
    let Some(payload) = payload else {
        return Ok(false);
    };
    match hiraku_script::persistence::from_value(payload, &SymbolManifest::default())
        .map_err(StorageError::Corrupt)?
    {
        Value::Bool(value) => Ok(value),
        _ => Err(StorageError::Corrupt("profile value expects Bool".into())),
    }
}

#[cfg(test)]
fn write_to(store: &impl ByteStorage, id: &str, value: bool) -> Result<(), StorageError> {
    if read_from(store, id)? == value {
        return Ok(());
    }
    let mut document = ProfileDocument::decode(store.read(DOCUMENT_KEY)?.as_deref()).map_err(StorageError::Corrupt)?;
    document.insert(id, scalar_record(&Value::Bool(value))?)?;
    store.write(DOCUMENT_KEY, &document.encode()?)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "profile_cache_tests.rs"]
mod cache_tests;

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "profile_budget_tests.rs"]
mod budget_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use hiraku_script::native::{NativeError, NativeRegistry};
    use hiraku_script::{LinkedVm, LinkedVmEvent, ScriptSource, Value};

    /// Exercise the public generic wrapper and real serialization without
    /// touching a user's profile or requiring game assets.
    fn run_objects(source: &str) -> Result<(), String> {
        #[derive(Default)]
        struct Context {
            symbols: hiraku_script::symbol::SymbolManifest,
            bytes: Option<Vec<u8>>,
        }
        let mut registry = NativeRegistry::<Context>::new();
        registry
            .register_selector_fn(
                "profile", "write_any",
                hiraku_script::NativeEffect::Effect,
                |context: &mut Context, key: String, value: Value| {
                    let value = hiraku_script::persistence::to_value(&value, &context.symbols)
                        .map_err(NativeError::message)?;
                    let mut document = ProfileDocument::decode(context.bytes.as_deref())
                        .map_err(|error| NativeError::message(error.to_string()))?;
                    document
                        .insert(&key, value)
                        .map_err(|error| NativeError::message(error.to_string()))?;
                    context.bytes = Some(
                        document
                            .encode()
                            .map_err(|error| NativeError::message(error.to_string()))?,
                    );
                    Ok(())
                },
            )
            .expect("register write");
        registry
            .register_selector_fn(
                "profile", "read_raw",
                hiraku_script::NativeEffect::Query,
                |context: &mut Context, key: String| {
                    let mut document = ProfileDocument::decode(context.bytes.as_deref())
                        .map_err(|error| NativeError::message(error.to_string()))?;
                    document
                        .entries
                        .remove(&key)
                        .map(|value| {
                            hiraku_script::persistence::from_value(value, &context.symbols)
                                .map_err(NativeError::message)
                        })
                        .transpose()
                },
            )
            .expect("register read");
        registry
            .register_fn("verify", hiraku_script::NativeEffect::Pure, |_: &mut Context, value: bool| {
                if value {
                    Ok(())
                } else {
                    Err(NativeError::message("verification failed"))
                }
            })
            .expect("register verify");
        let project = hiraku_script::compile_project(
            vec![
                ScriptSource {
                    path: "profile.hks".into(),
                    namespace: Some("profile".into()),
                    source: include_str!("../script/std/profile.hks").into(),
                },
                ScriptSource {
                    path: "main.hks".into(),
                    namespace: None,
                    source: source.into(),
                },
            ],
            &registry.manifest(),
        )
        .map_err(|error| format!("{error:?}"))?;
        let mut vm = LinkedVm::new(project.program, project.paths["main.hks"])
            .map_err(|error| error.to_string())?;
        let mut context = Context::default();
        let mut budget = 100_000;
        loop {
            match vm
                .step_with_budget(&mut budget)
                .map_err(|error| error.to_string())?
            {
                Some(LinkedVmEvent::Call(call)) => {
                    context.symbols = vm.symbols().clone();
                    let value = registry
                        .call(&mut context, &call)
                        .map_err(|error| error.to_string())?;
                    vm.resume(value).map_err(|error| error.to_string())?;
                }
                Some(LinkedVmEvent::BudgetExhausted) => {
                    return Err("test instruction budget exhausted".into());
                }
                Some(LinkedVmEvent::Completed(_)) | None => return Ok(()),
                Some(LinkedVmEvent::Statement(_)) => {}
            }
        }
    }

    #[test]
    fn object_profile_is_typed_and_independent_of_live_mutations() {
        run_objects(
            r#"
            import profile.*
            struct Alice { name: String, scores: List<Int>, nickname: String? }
            enum Mood { happy(Int), sad }
            let alice = Alice.{ name: "alice", scores: [1, 2], nickname: null }
            write("alice", alice)
            alice.name = "bob"
            let restored: Alice = read("alice") ?: default()
            verify(restored.name == "alice")
            verify(restored.scores == [1, 2])
            verify(restored.nickname == null)
            verify(profile.read<Int>("missing") == null)
            verify((profile.read<Int>("missing") ?: default()) == 0)
            verify((profile.read("missing") ?: 42) == 42)
            let mood: Mood = .happy(7)
            profile.write("mood", mood)
            let loaded = profile.read("mood") ?: mood
            verify(when loaded { .happy(n) -> n == 7, .sad -> false })
            profile.write("duration", 9007199.254740993s)
            let duration: Duration = profile.read("duration") ?: default()
            verify(duration == 9007199.254740993s)
            profile.write("durations", .{ values: [-0.000000001s, 0s, 1ms] })
            let durations: .{ values: List<Duration> } = profile.read("durations") ?: default()
            verify(durations.values == [-0.000000001s, 0s, 1ms])
        "#,
        )
        .expect("typed object round trip");
    }

    #[test]
    fn object_profile_rejects_wrong_schema_and_callbacks() {
        let error = run_objects(
            r#"
            import profile
            profile.write("alice", "alice")
            let value: Int = profile.read("alice") ?: default()
        "#,
        )
        .expect_err("a string cannot be read as an integer");
        assert!(error.contains("deserialize"), "{error}");
        let error = run_objects(
            r#"
            import profile
            let callback: () -> Int = { 7 }
            profile.write("alice", .{ callback: callback })
        "#,
        )
        .expect_err("a closure cannot be persisted");
        assert!(error.contains("$.callback") && error.contains("Serialize"), "{error}");
        for source in [
            "import profile\nprofile.write(\"duration\", 1ms)\nlet value: Int = profile.read(\"duration\") ?: default()",
            "import profile\nprofile.write(\"duration\", 1ms)\nlet value: Float = profile.read(\"duration\") ?: default()",
            "import profile\nprofile.write(\"number\", 1)\nlet value: Duration = profile.read(\"number\") ?: default()",
        ] {
            let error = run_objects(source).expect_err("Duration is not a numeric alias");
            assert!(error.contains("deserialize"), "{error}");
        }
    }
    #[derive(Clone, Default)]
    struct Memory(std::sync::Arc<std::sync::Mutex<std::collections::BTreeMap<String, Vec<u8>>>>);
    impl ByteStorage for Memory {
        fn read_with_limit(&self, key: &str, max_bytes: usize) -> Result<Option<Vec<u8>>, StorageError> {
            self.0.lock().expect("test store").get(key).map(|bytes| {
                if bytes.len() > max_bytes {
                    return Err(StorageError::BudgetExceeded { actual_bytes: bytes.len() as u64, max_bytes });
                }
                Ok(bytes.clone())
            }).transpose()
        }
        fn write(&self, key: &str, bytes: &[u8]) -> Result<(), StorageError> {
            self.0
                .lock()
                .expect("test store")
                .insert(key.into(), bytes.to_vec());
            Ok(())
        }
        fn remove(&self, key: &str) -> Result<(), StorageError> {
            self.0.lock().expect("test store").remove(key);
            Ok(())
        }
    }
    #[test]
    fn integer_profile_values_are_typed_and_preserve_full_range() {
        let store = Memory::default();
        let mut document = ProfileDocument::decode(None).expect("empty profile");
        assert_eq!(decode_int(None).expect("zero"), 0);
        for value in [i64::MIN, -1, 0, 1, i64::MAX] {
            document
                .insert(
                    "alice/progress",
                    scalar_record(&Value::Int(value)).expect("integer record"),
                )
                .expect("insert integer");
            store
                .write(DOCUMENT_KEY, &document.encode().expect("BHSON document"))
                .expect("write integer");
            let reopened = store.clone();
            let mut decoded =
                ProfileDocument::decode(reopened.read(DOCUMENT_KEY).expect("reopen").as_deref())
                    .expect("decode document");
            let payload = decoded.entries.remove("alice/progress");
            assert_eq!(decode_int(payload.clone()).expect("integer"), value);
            assert!(decode_bool(payload).is_err(), "an integer is not a boolean");
        }
        for value in [
            Value::Bool(true),
            Value::String("42".into()),
            Value::Number(42.0),
            Value::UInt(42),
            Value::Duration(hiraku_script::ScriptDuration::from_nanos(42)),
            Value::Unit,
        ] {
            assert!(decode_int(Some(scalar_record(&value).expect("record"))).is_err());
        }
    }
    #[test]
    fn flags_survive_reopening_and_are_not_save_slots() {
        let profile = Memory::default();
        let saves = Memory::default();
        assert!(!read_from(&profile, "alice/cg/1").expect("missing flag"));
        write_to(&profile, "alice/cg/1", true).expect("unlock");
        write_to(&profile, "bob/cg/2", true).expect("second unlock");
        assert_eq!(
            profile.0.lock().expect("test store").len(),
            1,
            "all keys use a single record"
        );
        saves.write("bob", b"old story state").expect("save");
        saves.remove("bob").expect("remove save");
        let reopened = profile.clone();
        assert!(read_from(&reopened, "alice/cg/1").expect("persistent flag"));
        assert!(read_from(&reopened, "bob/cg/2").expect("second persistent flag"));
        let mut document = ProfileDocument::decode(
            reopened
                .read(DOCUMENT_KEY)
                .expect("read document")
                .as_deref(),
        )
        .expect("decode document");
        document
            .insert("corrupt", HsonValue::String("invalid record".into()))
            .expect("corrupt fixture entry");
        reopened
            .write(DOCUMENT_KEY, &document.encode().expect("fixture document"))
            .expect("corrupt fixture");
        assert!(read_from(&reopened, "corrupt").is_err());
        assert!(read_from(&reopened, "alice/cg/1").expect("other entries remain intact"));
    }

    #[test]
    fn mixed_profile_records_roundtrip_as_one_document() {
        let mut document = ProfileDocument::decode(None).expect("empty profile");
        document
            .insert(
                "alice/flag",
                scalar_record(&Value::Bool(true)).expect("flag record"),
            )
            .expect("flag");
        document
            .insert(
                "alice/count",
                scalar_record(&Value::Int(42)).expect("counter record"),
            )
            .expect("counter");
        let symbols = hiraku_script::symbol::SymbolManifest::default();
        let durations = [i64::MIN, -1, 0, 1, i64::MAX].map(|nanos| {
            Value::Duration(hiraku_script::ScriptDuration::from_nanos(nanos))
        });
        let object = Value::Map([
            ("name".into(), Value::String("bob".into())),
            ("durations".into(), Value::List(durations.to_vec())),
        ].into());
        let payload =
            hiraku_script::persistence::to_value(&object, &symbols).expect("object payload");
        document
            .insert("bob/data", payload.clone())
            .expect("object");
        assert!(
            !document
                .insert("bob/data", payload)
                .expect("identical update")
        );
        assert!(document.insert(" ", HsonValue::Null).is_err());
        let bytes = document.encode().expect("one file");
        assert!(bytes.starts_with(hiraku_script::bhson::MAGIC));
        let reopened = ProfileDocument::decode(Some(&bytes)).expect("reopen");
        assert_eq!(reopened.entries.len(), 3);
        assert_eq!(
            decode_int(Some(reopened.entries["alice/count"].clone())).expect("counter"),
            42
        );
        assert_eq!(
            hiraku_script::persistence::from_value(reopened.entries["bob/data"].clone(), &symbols)
                .expect("object"),
            object
        );
        for value in durations {
            let payload = scalar_record(&value).expect("portable duration");
            let bytes = hiraku_script::bhson::to_vec(&payload).expect("duration BHSON");
            let payload: HsonValue = hiraku_script::bhson::from_slice(&bytes).expect("duration BHSON decode");
            assert_eq!(hiraku_script::persistence::from_value(payload.clone(), &symbols).unwrap(), value);
            assert!(decode_int(Some(payload.clone())).is_err());
            assert!(decode_bool(Some(payload)).is_err());
        }
        assert!(ProfileDocument::decode(Some(b"bad profile")).is_err());
        assert!(ProfileDocument::decode(Some(b".{ version: 1, entries: .{} }")).is_err());
        assert!(ProfileDocument::decode(Some(b"true")).is_err());
        assert!(ProfileDocument::decode(Some(b"int:42")).is_err());
    }
}
