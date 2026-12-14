
use crate::script::capabilities::StoryEffect;
use crate::script::story::{ScriptRuntimeState, StoryRuntime, StoryRuntimeEvent};
use hiraku_script::Value;
use std::collections::BTreeMap;

fn isolated(name: &str) -> bool {
    const CHILD: &str = "HIRAKU_STORAGE_CONTRACT_CHILD";
    let name = format!("{}::{name}", module_path!().split_once("::").unwrap().1);
    if std::env::var(CHILD).ok().as_deref() != Some(name.as_str()) {
        let scratch = std::env::temp_dir().join(format!(
            "hiraku-storage-contract-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&scratch).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .current_dir(&scratch)
            .args(["--exact", &name, "--nocapture", "--test-threads=1"])
            .env(CHILD, name)
            .status()
            .unwrap();
        let _ = std::fs::remove_dir_all(&scratch);
        assert!(status.success());
        return false;
    }
    bevy::tasks::IoTaskPool::get_or_init(|| {
        bevy::tasks::TaskPoolBuilder::new()
            .num_threads(1)
            .thread_name("storage-contract-io".into())
            .build()
    });
    hiraku_storage::initialize_runtime(
        "storage-contract",
        vec![hiraku_storage::BufferedStorage::new(
            crate::storage::save_root_path(),
            "hiraku.save",
            "sav",
        )],
    );
    true
}

fn next_event(story: &mut StoryRuntime) -> Option<StoryRuntimeEvent> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let event = story.step().unwrap();
        if event.is_some() || !story.has_pending_native_io() {
            return event;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "native completion did not resume Story"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

struct FixtureSlot(String);

impl FixtureSlot {
    fn new() -> Self {
        Self(format!(
            "storage-contract-{}",
            uuid::Uuid::new_v4().simple()
        ))
    }
    fn write(&self, data: &crate::state::SaveGameData) -> hiraku_storage::WriteQueued {
        crate::storage::write_save_data_to_root(&crate::storage::save_root_path(), &self.0, data)
            .unwrap()
    }
}

impl Drop for FixtureSlot {
    fn drop(&mut self) {
        if let Ok(receipt) = crate::storage::delete_save_slot(&self.0) {
            let _ = bevy::tasks::block_on(receipt.wait());
        }
    }
}

fn ui(source: &str) -> crate::ui::ScreenSpec {
    crate::script::ui::evaluate_ui_component_named_with_args(
        "memory://storage.hks",
        source,
        crate::script::ui::UiContext::default(),
        &crate::texture::TextureCatalog::default(),
        &crate::glossary::TermCatalog::default(),
        &[crate::state::StoredValue::Map(BTreeMap::new())],
    )
    .unwrap()
}

fn invoke(
    screen: &crate::ui::ScreenSpec,
    globals: &BTreeMap<String, Value>,
) -> Result<(Vec<crate::ui::UiEffect>, BTreeMap<String, Value>), crate::script::ui_vm::UiVmError> {
    let crate::ui::ScreenNode::Button(button) = &screen.children[0] else {
        panic!("fixture button")
    };
    crate::script::ui::evaluate_ui_callback_with_args(
        button.on_click.as_ref().unwrap(),
        globals,
        &crate::ui::UiModels::default(),
        Vec::new(),
    )
}

fn queries(slot: &str) -> BTreeMap<String, Value> {
    let assignments = format!(
        "present = storage.exists({slot:?}); preview = storage.thumbnail({slot:?}); issue = storage.problem({slot:?})"
    );
    let declarations = "global var present = false; global var preview: String? = null; global var issue: String? = null;";
    let code = crate::script::story::compile_story_bytecode(
        "storage_queries.hks",
        &format!("{declarations} {assignments}; log(\"queried\")"),
    )
    .unwrap();
    let mut story = StoryRuntime::new(code).unwrap();
    assert!(matches!(
        next_event(&mut story),
        Some(StoryRuntimeEvent::Effect(StoryEffect::Log(_)))
    ));
    let expected = story.export_globals().unwrap();
    let screen = ui(&format!(
        "{declarations} canvas {{ button {{ text(\"Query\") }}.onClick {{ {assignments} }} }}"
    ));
    let (effects, actual) = invoke(&screen, &BTreeMap::new()).unwrap();
    assert!(effects.is_empty());
    for name in ["present", "preview", "issue"] {
        assert_eq!(
            actual.get(&format!("storage.{name}")),
            expected.get(&format!("storage_queries.{name}")),
            "{name}"
        );
    }
    expected
        .into_iter()
        .map(|(k, v)| (k.strip_prefix("storage_queries.").unwrap_or(&k).to_owned(), v))
        .collect()
}

#[test]
fn story_and_ui_queries_read_the_same_missing_valid_and_damaged_fixture_slot() {
    if !isolated("story_and_ui_queries_read_the_same_missing_valid_and_damaged_fixture_slot") {
        return;
    }
    let slot = FixtureSlot::new();
    let missing = queries(&slot.0);
    assert_eq!(missing["present"], Value::Bool(false));
    assert_eq!(missing["preview"], Value::Optional(None));
    assert_eq!(missing["issue"], Value::Optional(None));
    bevy::tasks::block_on(
        slot.write(&crate::state::SaveGameData {
            thumbnail_png: vec![137, 80, 78, 71],
            ..Default::default()
        })
        .wait(),
    )
    .unwrap();
    let valid = queries(&slot.0);
    assert_eq!(valid["present"], Value::Bool(true));
    assert_eq!(
        valid["preview"],
        Value::Optional(Some(Box::new(Value::String(format!(
            "save-thumbnail://{}",
            slot.0
        ),))))
    );
    assert_eq!(valid["issue"], Value::Optional(None));
    #[derive(serde::Deserialize)]
    struct Generation {
        generation: String,
    }
    let root = crate::storage::save_root_path();
    let index = root.join(format!(
        "slot-{}.hson",
        blake3::hash(slot.0.as_bytes()).to_hex()
    ));
    let generation: Generation =
        hiraku_script::hson::from_slice(&std::fs::read(index).unwrap()).unwrap();
    hiraku_storage::ByteStorage::write(
        &hiraku_storage::PlatformStorage::new(&root, "hiraku.save", "sav"),
        &format!("snapshot-{}", generation.generation),
        b"damaged fixture",
    )
    .unwrap();
    let damaged = queries(&slot.0);
    assert_eq!(damaged["present"], Value::Bool(true));
    assert!(
        matches!(&damaged["issue"], Value::Optional(Some(value)) if matches!(&**value, Value::String(error) if !error.is_empty()))
    );
}

#[test]
fn ui_mutations_are_ordered_synchronous_receipts_without_eager_storage_writes() {
    let slot = FixtureSlot::new();
    let screen = ui(&format!(
        r#"
            canvas {{ button {{ text("Mutate") }}.onClick {{
                let receipt = storage.save({0:?})
                storage.saveTitled({0:?}, "chapter")
                storage.setComment({0:?}, "annotation")
                storage.delete({0:?})
                storage.copy({0:?}, "other")
                storage.move("other", {0:?})
                storage.load({0:?})
            }} }}
        "#,
        slot.0
    ));
    let (effects, _) = invoke(&screen, &BTreeMap::new()).unwrap();
    assert_eq!(
        effects,
        vec![
            crate::ui::UiEffect::Save {
                slot: slot.0.clone()
            },
            crate::ui::UiEffect::SaveTitled { slot: slot.0.clone(), title: "chapter".into() },
            crate::ui::UiEffect::SetSlotComment { slot: slot.0.clone(), comment: "annotation".into() },
            crate::ui::UiEffect::DeleteSave {
                slot: slot.0.clone()
            },
            crate::ui::UiEffect::TransferSave {
                operation: crate::storage::SlotTransfer::Copy, source: slot.0.clone(), destination: "other".into(),
            },
            crate::ui::UiEffect::TransferSave {
                operation: crate::storage::SlotTransfer::Move, source: "other".into(), destination: slot.0.clone(),
            },
            crate::ui::UiEffect::Load {
                slot: slot.0.clone()
            },
        ]
    );
    assert!(!crate::storage::save_slot_exists(&slot.0).unwrap());
}

#[test]
fn ui_details_query_reads_saved_dialogue_and_defaults_for_missing_slots() {
    if !isolated("ui_details_query_reads_saved_dialogue_and_defaults_for_missing_slots") { return; }
    let slot = FixtureSlot::new();
    let screen = ui(&format!(r#"global var label = ""; canvas {{
        button {{ text("Details") }}.onClick {{
            let saved = storage.details({:?})
            label = "${{saved.title}}/${{saved.speaker}}/${{saved.line}}/${{saved.voice}}/${{saved.comment}}"
        }}
    }}"#, slot.0));
    let query = || invoke(&screen, &BTreeMap::new()).unwrap().1["storage.label"].clone();
    assert_eq!(query(), Value::String("////".into()));
    let mut data = crate::state::SaveGameData::default();
    data.scene.dialogue = Some(crate::state::DialogueSnapshot {
        speaker: "Alice".into(), text: "Wait!".into(), voice: "voice01".into(),
        summary: None,
    });
    bevy::tasks::block_on(slot.write(&data).wait()).unwrap();
    assert_eq!(query(), Value::String("/Alice/Wait!/voice01/".into()));
}

#[test]
fn peek_slot_renders_while_io_and_validation_are_blocked() {
    use crate::storage::ui_queries::{ReadMode, SlotView, peek_slot, problem};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    if !isolated("peek_slot_renders_while_io_and_validation_are_blocked") { return; }
    let occupied = FixtureSlot::new();
    let empty = FixtureSlot::new();
    let data = crate::state::SaveGameData { thumbnail_png: vec![1], ..Default::default() };
    bevy::tasks::block_on(occupied.write(&data).wait()).unwrap();
    let compute = bevy::tasks::AsyncComputeTaskPool::get_or_init(||
        bevy::tasks::TaskPoolBuilder::new().num_threads(1).build());
    let timeout = Duration::from_secs(10);
    let (release_compute, blocked_compute) = mpsc::channel();
    let (entered, started) = mpsc::channel();
    let compute_gate = compute.spawn(async move {
        entered.send(()).unwrap();
        blocked_compute.recv_timeout(timeout).unwrap();
    });
    started.recv_timeout(timeout).unwrap();
    let (release_io, blocked_io) = mpsc::channel();
    let (entered, started) = mpsc::channel();
    let io_gate = bevy::tasks::IoTaskPool::get().spawn(async move {
        entered.send(()).unwrap();
        blocked_io.recv_timeout(timeout).unwrap();
    });
    started.recv_timeout(timeout).unwrap();
    assert_eq!(peek_slot(&occupied.0).unwrap(), SlotView::default());
    assert_eq!(peek_slot(&empty.0).unwrap(), SlotView::default());
    let screen = ui(&format!(r#"        canvas {{
            let slot = storage.peekSlot({0:?})
            if slot.indexed && slot.occupied {{ text(slot.thumbnail ?: "no preview") }}
            button {{ text("Save") }}.onClick {{ if storage.exists({0:?}) {{ storage.delete({0:?}) }}; () }}
        }}"#, occupied.0));
    let renderer = screen.composition.unwrap();
    assert!(!renderer.requires_io(), "a deferred authoritative read must not gate page rendering");
    assert!(renderer.observes_service("slotView"));
    assert!(crate::storage::storage_ready(), "presentation work must not pause input");
    release_io.send(()).unwrap();
    bevy::tasks::block_on(io_gate);
    let deadline = Instant::now() + timeout;
    loop {
        let known = peek_slot(&occupied.0).unwrap();
        let vacant = peek_slot(&empty.0).unwrap();
        if known.indexed && vacant.indexed {
            assert!(known.occupied);
            assert_eq!(known.thumbnail, Some(format!("save-thumbnail://{}", occupied.0)));
            assert_eq!(known.problem, None);
            assert_eq!(vacant, SlotView { indexed: true, ..Default::default() });
            break;
        }
        assert!(Instant::now() < deadline, "preview and empty slot waited for validation");
        std::thread::yield_now();
    }
    assert!(matches!(problem(&occupied.0, ReadMode::Cached), Err(hiraku_script::native::NativeError::WouldBlock)));
    release_compute.send(()).unwrap();
    bevy::tasks::block_on(compute_gate);
    loop {
        if let Ok(issue) = problem(&occupied.0, ReadMode::Cached) {
            assert_eq!(issue, None);
            break;
        }
        assert!(Instant::now() < deadline, "slot validation did not publish");
        std::thread::yield_now();
    }
}

#[test]
fn concurrent_storage_publications_release_every_waiting_execution() {
    if !isolated("concurrent_storage_publications_release_every_waiting_execution") {
        return;
    }
    let first = FixtureSlot::new();
    let second = FixtureSlot::new();
    let code = crate::script::story::compile_story_bytecode(
        "concurrent_storage.hks",
        &format!(
            r#"
            let first = seq {{ storage.save({0:?}); log("first") }}
            let second = seq {{ storage.save({1:?}); log("second") }}
            first.await()
            second.await()
            log("joined")
        "#,
            first.0, second.0
        ),
    )
    .unwrap();
    let mut runtime = ScriptRuntimeState::default();
    runtime.start_story(StoryRuntime::new(code).unwrap());
    let mut requests = Vec::new();
    for _ in 0..32 {
        match runtime.story_mut().unwrap().step().unwrap() {
            Some(StoryRuntimeEvent::TaskEffect {
                instance,
                effect: StoryEffect::SaveSlot(slot),
                ..
            }) => {
                let request = runtime.register_effect_request(instance).unwrap();
                let data = crate::script::story::capture_runtime_storage_save(
                    &runtime,
                    &Default::default(),
                    &Default::default(),
                    request,
                )
                .unwrap();
                let receipt = if slot == first.0 {
                    first.write(&data)
                } else {
                    assert_eq!(slot, second.0);
                    second.write(&data)
                };
                runtime.storage_write_pending.insert(request, receipt);
                requests.push(request);
                if requests.len() == 2 {
                    break;
                }
            }
            None => {}
            event => panic!("save continuation ran before publication: {event:?}"),
        }
    }
    assert_eq!(
        requests.len(),
        2,
        "both independent saves reach the service"
    );
    assert!(runtime.response_inbox.is_empty());
    for receipt in runtime.storage_write_pending.values().cloned() {
        bevy::tasks::block_on(receipt.wait()).unwrap();
    }
    runtime.settle_storage_write();
    for request in requests {
        let response = runtime
            .response_inbox
            .remove(&request)
            .expect("each durable owner completes");
        runtime.consume_response(request, &response).unwrap();
    }
    let mut logs = Vec::new();
    for _ in 0..64 {
        match runtime.story_mut().unwrap().step().unwrap() {
            Some(StoryRuntimeEvent::Effect(StoryEffect::Log(value))) => logs.push(value),
            Some(StoryRuntimeEvent::Completed(_)) => break,
            None => {}
            event => panic!("unexpected post-publication event: {event:?}"),
        }
    }
    assert_eq!(logs.last().map(String::as_str), Some("joined"));
    assert_eq!(
        logs.into_iter().collect::<std::collections::BTreeSet<_>>(),
        ["first".into(), "second".into(), "joined".into()].into()
    );
}
