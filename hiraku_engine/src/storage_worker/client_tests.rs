use super::*;
use crate::{
    state::SaveGameData,
    storage::{decode_save_data, encode_save_data},
};
use prost::Message;
use wasm_bindgen_test::*;

wasm_bindgen_test_configure!(run_in_browser);

struct Runtime;
impl Runtime {
    fn new() -> Self {
        shutdown();
        Self
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        shutdown();
    }
}

fn snapshot() -> Vec<u8> {
    encode_save_data(&SaveGameData {
        resume_script: "worker-fixture.hks".into(),
        ..Default::default()
    })
}

async fn inspect(bytes: Vec<u8>) -> Result<Option<String>, String> {
    crate::storage_worker::inspect_snapshot(bytes, &crate::storage::SaveSlotMetadata {
        version: crate::state::CURRENT_SAVE_VERSION, resume_script: "worker-fixture.hks".into(), has_thumbnail: false,
        details: Default::default(),
    }).await
}

#[wasm_bindgen_test]
async fn valid_snapshot_is_accepted() {
    let _runtime = Runtime::new();
    assert_eq!(
        inspect(snapshot()).await,
        Ok(None)
    );
    let problem = crate::storage_worker::inspect_snapshot(snapshot(), &crate::storage::SaveSlotMetadata {
        version: crate::state::CURRENT_SAVE_VERSION, resume_script: "different.hks".into(), has_thumbnail: false,
        details: Default::default(),
    }).await.unwrap().expect("a mismatched slot head must not authorize a transfer");
    assert!(problem.contains("metadata does not match"));
}

#[wasm_bindgen_test]
async fn corruption_is_a_snapshot_problem_not_a_transport_failure() {
    let _runtime = Runtime::new();
    let mut envelope =
        crate::proto::SaveGameData::decode(snapshot().as_slice()).expect("protobuf envelope");
    envelope.execution_payload[0] ^= 0xff;
    for bytes in [vec![0xff], envelope.encode_to_vec()] {
        let expected = decode_save_data(&bytes)
            .expect_err("damaged snapshot")
            .to_string();
        assert_eq!(
            inspect(bytes).await,
            Ok(Some(expected))
        );
    }
    assert_eq!(
        inspect(snapshot()).await,
        Ok(None)
    );
}

#[wasm_bindgen_test]
async fn canceled_queued_and_posted_inspections_leave_the_full_queue_usable() {
    let _runtime = Runtime::new();
    // First wave precedes ready; the second is posted to an already live worker.
    // Refill the entire budget: a leaked canceled receipt must reject this wave.
    for _ in 0..2 {
        for _ in 1..MAX_IN_FLIGHT {
            let canceled = submit(Job::ValidateSnapshot(snapshot())).expect("inspection admitted");
            drop(canceled);
        }
        assert_eq!(
            inspect(snapshot()).await,
            Ok(None)
        );
    }
}

#[wasm_bindgen_test]
async fn busy_snapshot_lane_cannot_hold_a_preview_and_shutdown_wakes_waiters() {
    let _runtime = Runtime::new();
    let pending = submit(Job::ValidateSnapshot(snapshot())).unwrap();
    let mut waiting = Box::pin(ReadLane::Snapshot.wait_for_capacity());
    assert!(futures_lite::future::poll_once(&mut waiting).await.is_none());
    assert_eq!(futures_lite::future::poll_once(ReadLane::Thumbnail.wait_for_capacity()).await, Some(Ok(())));
    assert!(DECODE_POOL.with_borrow(Option::is_none), "a capacity probe must not start an idle worker");
    shutdown();
    assert!(waiting.await.unwrap_err().contains("shutting down"));
    assert!(pending.await.unwrap().is_err());
}

#[wasm_bindgen_test]
async fn index_worker_preserves_valid_heads_and_corruption_diagnostics() {
    let _runtime = Runtime::new();
    let head = br#".{ format: 1, generation: "0123456789abcdef0123456789abcdef", metadata: .{ version: 1, resumeScript: "story.hks", hasThumbnail: true } }"#;
    let expected = crate::storage::decode_index_record(head).ok().expect("valid head fixture");
    let result = crate::storage_worker::inspect_index(head.to_vec()).await.expect("worker transport");
    assert!(result.is_ok_and(|index| index == expected));
    let damaged = b"not a slot index";
    let expected = crate::storage::decode_index_record(damaged).err().expect("malformed head");
    let result = crate::storage_worker::inspect_index(damaged.to_vec()).await.expect("worker transport");
    let actual = result.err().expect("worker reports the occupied but malformed head");
    assert_eq!(crate::storage::StorageError::from(actual).to_string(), crate::storage::StorageError::from(expected).to_string());
}

#[wasm_bindgen_test]
async fn legacy_ready_fails_before_the_job_timeout() {
    let _runtime = Runtime::new();
    let original = js_sys::eval(r#"(() => {
        const Original = globalThis.Worker;
        globalThis.Worker = function () {
            globalThis.Worker = Original;
            const url = URL.createObjectURL(new Blob(['self.postMessage({ready: 1})'], {type: 'text/javascript'}));
            const worker = new Original(url);
            worker.addEventListener('message', () => URL.revokeObjectURL(url), {once: true});
            return worker;
        };
        return Original;
    })()"#).expect("legacy DedicatedWorker fixture");
    let (send, timeout) = oneshot::channel();
    let _deadline = gloo_timers::callback::Timeout::new(5_000, move || {
        let _ = send.send(());
    });
    let result =
        futures_lite::future::race(inspect(snapshot()), async {
            let _ = timeout.await;
            Err("legacy-ready watchdog elapsed".into())
        })
        .await;
    js_sys::Reflect::set(&js_sys::global(), &"Worker".into(), &original).unwrap();
    assert_eq!(result, Err("incompatible storage worker protocol".into()));
}

#[wasm_bindgen_test]
async fn bounded_decode_failure_keeps_the_worker_usable_for_real_save_encoding() {
    let _runtime = Runtime::new();
    let mut envelope = crate::proto::SaveGameData::decode(snapshot().as_slice()).unwrap();
    let payload = &envelope.execution_payload;
    let old_replay = u64::from_le_bytes(payload[8..16].try_into().unwrap()) as usize;
    let mut nested = hiraku_script::bhson::MAGIC.to_vec();
    nested.extend_from_slice(&hiraku_script::bhson::VERSION.to_le_bytes());
    for _ in 0..=hiraku_script::bhson::Limits::DEFAULT.max_depth {
        nested.extend_from_slice(&[7, 1]);
    }
    nested.push(0);
    let mut damaged = payload[..32].to_vec();
    damaged[8..16].copy_from_slice(&(nested.len() as u64).to_le_bytes());
    damaged.extend_from_slice(&nested);
    damaged.extend_from_slice(&payload[32 + old_replay..]);
    envelope.execution_payload = damaged;
    let problem = inspect(envelope.encode_to_vec())
        .await
        .unwrap()
        .expect("over-depth save rejected");
    assert!(problem.contains("depth budget"), "{problem}");

    let mut nested_value = hiraku_script::Value::Int(17);
    for _ in 0..128 {
        nested_value = hiraku_script::Value::Optional(Some(Box::new(nested_value)));
    }
    let bytes = hiraku_script::bhson::to_vec(&nested_value).unwrap();
    assert_eq!(
        hiraku_script::bhson::from_slice::<hiraku_script::Value>(&bytes).unwrap(),
        nested_value
    );
    assert!(
        hiraku_script::bhson::to_vec(&hiraku_script::Value::Optional(Some(Box::new(
            nested_value
        ))))
        .is_err()
    );

    let mut ty = hiraku_script::ScriptType::Int;
    for _ in 0..128 {
        ty = hiraku_script::ScriptType::Enum {
            name: hiraku_script::SymbolId(0),
            arguments: vec![],
            variants: std::collections::BTreeMap::from([("V".into(), vec![ty])]),
        };
    }
    let mut portable = hiraku_script::Value::Closure {
        type_bindings: vec![(hiraku_script::SymbolId(0), ty)],
        objects: None,
        module: None,
        region: 0,
        captures: vec![],
    };
    for _ in 0..128 {
        let mut heap = hiraku_script::ObjectHeap::default();
        let reference = heap.allocate(portable).unwrap();
        portable = hiraku_script::Value::Closure {
            type_bindings: vec![],
            objects: Some(Box::new(heap)),
            module: None,
            region: 0,
            captures: vec![reference],
        };
    }
    let bytes = hiraku_script::bhson::to_vec(&portable).unwrap();
    let mut restored: hiraku_script::Value = hiraku_script::bhson::from_slice(&bytes).unwrap();
    for _ in 0..128 {
        let hiraku_script::Value::Closure {
            objects: Some(heap),
            captures,
            ..
        } = restored
        else {
            panic!("portable heap boundary");
        };
        let hiraku_script::Value::Object(id) = captures[0] else {
            panic!("capture identity")
        };
        restored = heap.get(id).unwrap();
    }
    let hiraku_script::Value::Closure {
        mut type_bindings, ..
    } = restored
    else {
        panic!("typed closure")
    };
    let mut ty = type_bindings.pop().unwrap().1;
    for _ in 0..128 {
        let hiraku_script::ScriptType::Enum { variants, .. } = ty else {
            panic!("enum boundary")
        };
        ty = variants
            .into_values()
            .next()
            .unwrap()
            .into_iter()
            .next()
            .unwrap();
    }
    assert_eq!(ty, hiraku_script::ScriptType::Int);

    let expected = hiraku_script::Value::UInt(u64::MAX);
    let data = SaveGameData {
        random_seed: u64::MAX,
        resume_script: "after-budget.story.hks".into(),
        pending_ui_arguments: vec![crate::script::ui::UiPayload::plain(&expected).unwrap()],
        ..Default::default()
    };
    let (encoded, thumbnail_error) = crate::storage_worker::encode_save(data, None)
        .await
        .unwrap();
    assert_eq!(thumbnail_error, None);
    let restored = decode_save_data(&encoded.snapshot).unwrap();
    assert_eq!(restored.random_seed, u64::MAX);
    assert_eq!(restored.resume_script, "after-budget.story.hks");
    assert_eq!(restored.pending_ui_arguments[0].test_value(), expected);
}
