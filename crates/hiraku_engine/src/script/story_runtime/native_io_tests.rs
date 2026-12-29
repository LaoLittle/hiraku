use super::*;
use crate::script::story::ScriptRuntimeState;
use bevy::prelude::*;
use std::{
    path::PathBuf,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

struct Workspace {
    root: PathBuf,
    previous: PathBuf,
    profile: hiraku_storage::BufferedStorage,
    slots: hiraku_storage::BufferedStorage,
}

impl Workspace {
    fn new(profile: Option<Vec<u8>>) -> Self {
        let root =
            std::env::temp_dir().join(format!("hiraku-story-native-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("saves")).unwrap();
        if let Some(profile) = profile {
            std::fs::write(root.join("saves/profile.bhson"), profile).unwrap();
        }
        let previous = std::env::current_dir().unwrap();
        std::env::set_current_dir(&root).unwrap();
        let profile = hiraku_storage::BufferedStorage::new(
            root.join("saves"),
            "hiraku.profile.bhson",
            "bhson",
        );
        let slots = hiraku_storage::BufferedStorage::new(root.join("saves"), "hiraku.save", "sav");
        hiraku_storage::initialize_runtime(
            "story-native-fixture",
            vec![profile.clone(), slots.clone()],
        );
        bevy::tasks::IoTaskPool::get_or_init(|| {
            bevy::tasks::TaskPoolBuilder::new()
                .num_threads(1)
                .thread_name("story-native-test-io".into())
                .build()
        });
        Self {
            root,
            previous,
            profile,
            slots,
        }
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        hiraku_storage::set_runtime_waker(None);
        std::env::set_current_dir(&self.previous).unwrap();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn document(entries: impl IntoIterator<Item = (&'static str, Value)>) -> Vec<u8> {
    #[derive(Serialize)]
    struct Document {
        version: u32,
        entries: BTreeMap<String, hiraku_script::hson::HsonValue>,
    }
    hiraku_script::bhson::to_vec(&Document {
        version: 1,
        entries: entries
            .into_iter()
            .map(|(key, value)| {
                (
                    key.into(),
                    hiraku_script::persistence::to_value(&value, &Default::default()).unwrap(),
                )
            })
            .collect(),
    })
    .unwrap()
}

fn isolated(name: &str) -> bool {
    const CHILD: &str = "HIRAKU_STORY_NATIVE_CHILD";
    let full = format!("{}::{name}", module_path!().split_once("::").unwrap().1);
    if std::env::var(CHILD).ok().as_deref() == Some(full.as_str()) {
        return true;
    }
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &full, "--nocapture", "--test-threads=1"])
        .env(CHILD, &full)
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success(), "isolated Story native process failed");
            return false;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("Story native IO blocked the Main runner");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

struct Blocker {
    release: Option<mpsc::Sender<()>>,
    task: Option<bevy::tasks::Task<()>>,
}
impl Blocker {
    fn new() -> Self {
        let (started, starts) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let task = bevy::tasks::IoTaskPool::get().spawn(async move {
            started.send(()).unwrap();
            wait.recv().unwrap();
        });
        starts.recv_timeout(Duration::from_secs(5)).unwrap();
        Self {
            release: Some(release),
            task: Some(task),
        }
    }
    fn release(mut self) {
        self.release.take().unwrap().send(()).unwrap();
        futures_lite::future::block_on(self.task.take().unwrap());
    }
}
impl Drop for Blocker {
    fn drop(&mut self) {
        if let Some(release) = self.release.take() {
            let _ = release.send(());
        }
    }
}

#[derive(Resource, Default)]
struct Observed {
    frames: usize,
    logs: Vec<String>,
    completions: usize,
    errors: Vec<String>,
    effects: Vec<(EffectInstanceId, StoryEffect)>,
    inputs: Vec<(crate::script::replay::ReplayPoint, crate::state::StoredValue)>,
}

// This is a headless host of the real StoryRuntime, not a simulated VM or a
// storage helper. It uses the same out-of-gate completion pump as ECS ingress.
fn host(mut runtime: ResMut<ScriptRuntimeState>, mut observed: ResMut<Observed>) {
    observed.frames += 1;
    let Some(story) = runtime.story_mut() else {
        return;
    };
    if let Err(error) = story.poll_native_io() {
        observed.errors.push(error.to_string());
        runtime.fail(error.to_string());
        return;
    }
    if !crate::storage::storage_ready() {
        return;
    }
    let mut budget = 10_000;
    for _ in 0..64 {
        let Some(story) = runtime.story_mut() else {
            break;
        };
        let event = story.step_with_budget(&mut budget);
        let (inputs, unrecordable) = story.take_native_trace();
        assert!(
            !unrecordable,
            "fixtures must retain their real native inputs"
        );
        observed.inputs.extend(inputs);
        match event {
            Ok(Some(StoryRuntimeEvent::Effect(StoryEffect::Log(text)))) => observed.logs.push(text),
            Ok(Some(StoryRuntimeEvent::TaskEffect {
                instance, effect, ..
            })) => {
                observed.effects.push((instance, effect));
                return;
            }
            Ok(Some(StoryRuntimeEvent::Completed(_))) => {
                observed.completions += 1;
                return;
            }
            Ok(None | Some(StoryRuntimeEvent::Wait(_))) => return,
            Ok(event) => panic!("unexpected fixture event: {event:?}"),
            Err(error) => {
                observed.errors.push(error.to_string());
                runtime.fail(error.to_string());
                return;
            }
        }
    }
}

fn app(code: impl Into<crate::script::story::StoryProgram>) -> (App, mpsc::Receiver<()>) {
    let (wake, wakeups) = mpsc::channel();
    hiraku_storage::set_runtime_waker(Some(Arc::new(move || {
        let _ = wake.send(());
    })));
    let mut runtime = ScriptRuntimeState::default();
    runtime.start_story(StoryRuntime::new(code).unwrap());
    let mut app = App::new();
    app.insert_resource(runtime)
        .init_resource::<Observed>()
        .add_systems(Update, host);
    (app, wakeups)
}

fn until(app: &mut App, wakes: &mpsc::Receiver<()>, done: impl Fn(&World) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        app.update();
        if done(app.world()) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "Story continuation failed to settle"
        );
        let _ = wakes.recv_timeout(Duration::from_millis(10));
    }
}

fn global(app: &App, name: &str) -> Value {
    let story = app
        .world()
        .resource::<ScriptRuntimeState>()
        .retained_story()
        .unwrap();
    if let Some(value) = story.export_global(name).unwrap() {
        return value;
    }
    let suffix = format!(".{name}");
    story
        .export_globals()
        .unwrap()
        .into_iter()
        .find(|(k, _)| k.ends_with(&suffix))
        .map(|(_, v)| v)
        .unwrap_or_else(|| panic!("global `{name}` missing"))
}

#[test]
fn cold_profile_and_every_write_suspend_the_exact_story_without_replaying_its_prefix() {
    if !isolated(
        "cold_profile_and_every_write_suspend_the_exact_story_without_replaying_its_prefix",
    ) {
        return;
    }
    let workspace = Workspace::new(Some(document([
        ("counter", Value::Int(41)),
        ("flag", Value::Bool(true)),
        (
            "record",
            Value::Map(hiraku_script::IndexMap::from([("points".into(), Value::Int(8))])),
        ),
    ])));
    let code = crate::script::project::compile_story_fixture(
        "profile_io.hks",
        r#"
        global var runs = 0
        global var value = 0
        global var after = false
        runs += 1
        log("before")
        value = profile.read<Int>("counter") ?: default()
        let flag: Bool = profile.read("flag") ?: default()
        let record: .{ points: Int } = profile.read("record") ?: default()
        log("read")
        profile.write("counter", value + 1)
        profile.write("flag", !flag)
        profile.write("record", .{ points: record.points + 1 })
        after = true
        log("done")
    "#,
        &[],
    )
    .unwrap();
    let (mut app, wakes) = app(code);
    let blocker = Blocker::new();
    app.update();
    app.update();
    app.update();
    assert_eq!(app.world().resource::<Observed>().frames, 3);
    assert_eq!(app.world().resource::<Observed>().logs, ["before"]);
    assert_eq!(global(&app, "runs"), Value::Int(1));
    assert_eq!(global(&app, "after"), Value::Bool(false));
    assert!(matches!(
        app.world()
            .resource::<ScriptRuntimeState>()
            .story()
            .unwrap()
            .snapshot(),
        Err(StoryRuntimeError::NotAtSnapshotBoundary)
    ));
    blocker.release();
    // Wait for the cold read publication without letting Main consume it yet.
    let deadline = Instant::now() + Duration::from_secs(10);
    while crate::storage::ui_queries::profile_record(
        "counter",
        crate::storage::ui_queries::ReadMode::Cached,
    )
    .is_err()
    {
        assert!(Instant::now() < deadline);
        let _ = wakes.recv_timeout(Duration::from_millis(10));
    }
    let writes_blocked = Blocker::new();
    app.world_mut()
        .resource_mut::<ScriptRuntimeState>()
        .story_mut()
        .unwrap()
        .execution
        .pause(ExecutionId::MAIN)
        .unwrap();
    app.update();
    assert_eq!(
        app.world().resource::<Observed>().logs,
        ["before"],
        "publishing a native reply must not fetch instructions from a paused VM"
    );
    app.world_mut()
        .resource_mut::<ScriptRuntimeState>()
        .story_mut()
        .unwrap()
        .execution
        .unpause(ExecutionId::MAIN)
        .unwrap();
    // Profile RAM cache is now warm from the preceding reads, so all three
    // `profile.write` calls complete synchronously in RAM without blocking on
    // IoTaskPool or suspending the Story VM, then flush durably on durability wait.
    app.update();
    assert_eq!(app.world().resource::<Observed>().completions, 1);
    assert_eq!(
        app.world().resource::<Observed>().logs,
        ["before", "read", "done"]
    );
    assert_eq!(global(&app, "runs"), Value::Int(1));
    assert_eq!(global(&app, "value"), Value::Int(41));
    assert_eq!(global(&app, "after"), Value::Bool(true));
    assert_eq!(crate::storage::profile::read_int("counter").unwrap(), 42);
    assert!(!crate::storage::profile::read_bool("flag").unwrap());
    assert_eq!(
        crate::storage::profile::read_object("record", &Default::default()).unwrap(),
        Some(Value::Map(hiraku_script::IndexMap::from([(
            "points".into(),
            Value::Int(9)
        )])))
    );
    writes_blocked.release();
    futures_lite::future::block_on(hiraku_storage::wait_for_durability()).unwrap();
    assert_eq!(app.world().resource::<Observed>().inputs.len(), 3);
    app.update();
    assert_eq!(app.world().resource::<Observed>().completions, 1);

    // Cold `profile.write` (when RAM cache is cold) still suspends via IoTaskPool
    // without replaying its prefix.
    workspace.profile.invalidate_cache();
    let cold_write_code = crate::script::project::compile_story_fixture(
        "cold_write.hks",
        r#"
        global var runs = 0
        global var done = false
        runs += 1
        profile.write("counter", 43)
        done = true
    "#,
        &[],
    )
    .unwrap();
    let (mut cold_app, cold_wakes) = self::app(cold_write_code);
    let cold_blocker = Blocker::new();
    cold_app.update();
    cold_app.update();
    assert_eq!(global(&cold_app, "runs"), Value::Int(1));
    assert_eq!(global(&cold_app, "done"), Value::Bool(false));
    cold_blocker.release();
    until(&mut cold_app, &cold_wakes, |world| {
        world.resource::<Observed>().completions == 1
    });
    futures_lite::future::block_on(hiraku_storage::wait_for_durability()).unwrap();
    assert_eq!(global(&cold_app, "runs"), Value::Int(1));
    assert_eq!(global(&cold_app, "done"), Value::Bool(true));
    assert_eq!(crate::storage::profile::read_int("counter").unwrap(), 43);
    // Restore counter to 42 for the polling ingress check below.
    crate::storage::profile::write_int("counter", 42).unwrap();
    futures_lite::future::block_on(hiraku_storage::wait_for_durability()).unwrap();
    // Exercise the production ingress gate as well: no runtime waker may be
    // installed, and a pending activity reports Writing before its VM resumes.
    workspace.profile.invalidate_cache();
    hiraku_storage::set_runtime_waker(None);
    let code = crate::script::project::compile_story_fixture(
        "poll_profile.hks",
        r#"
        global var prefix = 0
        global var after = false
        prefix += 1
        global var result: Int = profile.read("counter") ?: default()
        after = true
    "#,
        &[],
    )
    .unwrap();
    let mut runtime = ScriptRuntimeState::default();
    runtime.start_story(StoryRuntime::new(code).unwrap());
    let mut ingress = App::new();
    ingress
        .insert_resource(runtime)
        .init_resource::<Observed>()
        .init_resource::<crate::dependencies::ScriptDependencies>()
        .init_resource::<crate::scene::PendingScriptCommands>()
        .init_resource::<crate::storage::UserSettings>()
        .init_resource::<crate::ui::UiModels>()
        .init_resource::<crate::scene::DialogueHistoryState>()
        .init_resource::<crate::state::SceneSharedState>()
        .insert_resource(crate::VfsResource(Arc::new(crate::vfs::HdpVfs::new(
            &workspace.root,
        ))))
        .add_message::<crate::script::story::ScriptResponseMessage>()
        .add_message::<bevy::window::RequestRedraw>()
        .add_systems(
            Update,
            (
                crate::scene::poll_story_completions,
                crate::scene::drive_story_runtime,
                |mut observed: ResMut<Observed>| {
                    observed.frames += 1;
                },
            )
                .chain(),
        );
    let blocker = Blocker::new();
    ingress.update();
    ingress.update();
    assert_eq!(ingress.world().resource::<Observed>().frames, 2);
    assert_eq!(global(&ingress, "prefix"), Value::Int(1));
    assert_eq!(global(&ingress, "after"), Value::Bool(false));
    assert!(
        !ingress
            .world()
            .resource::<Messages<bevy::window::RequestRedraw>>()
            .is_empty(),
        "hosts without a waker must retain frame polling"
    );
    blocker.release();
    until(&mut ingress, &wakes, |world| {
        world
            .resource::<ScriptRuntimeState>()
            .story()
            .is_some_and(|story| !story.has_executions())
    });
    assert_eq!(global(&ingress, "prefix"), Value::Int(1));
    assert_eq!(global(&ingress, "result"), Value::Int(42));
    assert_eq!(global(&ingress, "after"), Value::Bool(true));
    assert_eq!(
        ingress
            .world()
            .resource::<ScriptRuntimeState>()
            .replay
            .as_ref()
            .unwrap()
            .events
            .iter()
            .filter(|event| matches!(
                event,
                crate::script::replay::ReplayEvent::Input {
                    kind: crate::script::replay::InputKind::Native,
                    ..
                }
            ))
            .count(),
        1
    );
}

#[test]
fn each_cold_slot_query_uses_io_and_its_hot_story_successor_needs_no_executor() {
    if !isolated("each_cold_slot_query_uses_io_and_its_hot_story_successor_needs_no_executor") {
        return;
    }
    let workspace = Workspace::new(None);
    let root = crate::storage::save_root_path();
    for slot in ["exists", "thumbnail", "problem"] {
        let receipt = crate::storage::write_save_data_to_root(
            &root,
            slot,
            &crate::state::SaveGameData {
                thumbnail_png: vec![137, 80, 78, 71],
                ..Default::default()
            },
        )
        .unwrap();
        futures_lite::future::block_on(receipt.wait()).unwrap();
    }
    workspace.slots.invalidate_cache();
    for (query, expected) in [
        ("exists", Value::Bool(true)),
        (
            "thumbnail",
            Value::Optional(Some(Box::new(Value::String(
                "save-thumbnail://thumbnail".into(),
            )))),
        ),
        ("problem", Value::Optional(None)),
    ] {
        let code = crate::script::story::compile_story_bytecode(
            "slot_query.hks",
            &format!(
                r#"
            global var attempts = 0
            attempts += 1
            global var result = storage.{query}("{query}")
            log("done")
        "#
            ),
        )
        .unwrap();
        let (mut app, wakes) = app(code.clone());
        let blocker = Blocker::new();
        app.update();
        app.update();
        assert_eq!(global(&app, "attempts"), Value::Int(1));
        assert!(app.world().resource::<Observed>().logs.is_empty());
        assert!(
            app.world()
                .resource::<ScriptRuntimeState>()
                .story()
                .unwrap()
                .has_pending_native_io()
        );
        blocker.release();
        until(&mut app, &wakes, |world| {
            world.resource::<Observed>().completions == 1
        });
        assert_eq!(global(&app, "result"), expected);
        assert_eq!(app.world().resource::<Observed>().logs, ["done"]);
        assert_eq!(app.world().resource::<Observed>().inputs.len(), 1);
        let blocker = Blocker::new();
        app.world_mut()
            .resource_mut::<ScriptRuntimeState>()
            .start_story(StoryRuntime::new(code).unwrap());
        app.update();
        assert_eq!(global(&app, "result"), expected);
        assert_eq!(app.world().resource::<Observed>().logs, ["done", "done"]);
        assert!(
            !app.world()
                .resource::<ScriptRuntimeState>()
                .story()
                .unwrap()
                .has_pending_native_io()
        );
        blocker.release();
    }
}

#[cfg(unix)]
#[test]
fn replaced_story_cannot_consume_old_completion_but_started_profile_write_still_drains() {
    use std::io::Write;
    if !isolated(
        "replaced_story_cannot_consume_old_completion_but_started_profile_write_still_drains",
    ) {
        return;
    }
    let workspace = Workspace::new(None);
    let path = workspace.root.join("saves/profile.bhson");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&path)
            .status()
            .unwrap()
            .success()
    );
    workspace.profile.invalidate_cache();
    let code = crate::script::project::compile_story_fixture(
        "old.hks",
        r#"
        global var marker = 1
        profile.write("counter", 9)
        marker = 99
        log("old")
    "#,
        &[],
    )
    .unwrap();
    let (mut app, wakes) = app(code);
    app.update();
    let mut writer = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    app.world_mut()
        .resource_mut::<ScriptRuntimeState>()
        .cancel_pending_requests()
        .unwrap();
    let replacement =
        crate::script::story::compile_story_bytecode("new.hks", "global var marker = 7\nlog(\"new\")")
            .unwrap();
    app.world_mut()
        .resource_mut::<ScriptRuntimeState>()
        .start_story(StoryRuntime::new(replacement).unwrap());
    app.update();
    let mut drain = Box::pin(hiraku_storage::wait_for_durability());
    assert!(
        futures_lite::future::block_on(futures_lite::future::poll_once(drain.as_mut())).is_none()
    );
    writer.write_all(&document([])).unwrap();
    drop(writer);
    futures_lite::future::block_on(drain).unwrap();
    until(&mut app, &wakes, |world| {
        world.resource::<Observed>().completions == 1
    });
    assert_eq!(global(&app, "marker"), Value::Int(7));
    assert_eq!(app.world().resource::<Observed>().logs, ["new"]);
    assert_eq!(crate::storage::profile::read_int("counter").unwrap(), 9);
    app.update();
    assert_eq!(global(&app, "marker"), Value::Int(7));
    assert_eq!(app.world().resource::<Observed>().completions, 1);
}

#[test]
fn profile_continuations_keep_main_seq_par_save_boundaries_and_replay_skips_durable_writes() {
    if !isolated(
        "profile_continuations_keep_main_seq_par_save_boundaries_and_replay_skips_durable_writes",
    ) {
        return;
    }
    let _workspace = Workspace::new(None);
    for (index, (begin, end)) in [
        ("", ""),
        ("let task = seq {", "}; task.await()"),
        ("let task = par {", "}; task.await()"),
    ]
    .into_iter()
    .enumerate()
    {
        crate::storage::profile::write_int("counter", 41).unwrap();
        futures_lite::future::block_on(hiraku_storage::wait_for_durability()).unwrap();
        let slot = format!("checkpoint-{index}");
        let code = crate::script::project::compile_story_fixture(
            "save_profile.hks",
            &format!(
                r#"
            global var before = 0
            global var after = false
            log("prefix")
            {begin}
            before = profile.read<Int>("counter") ?: default()
            profile.write("counter", before + 1)
            storage.save("{slot}")
            after = true
            {end}
            log("joined")
        "#
            ),
            &[],
        )
        .unwrap();
        let (mut app, wakes) = app(code.clone());
        until(&mut app, &wakes, |world| {
            !world.resource::<Observed>().effects.is_empty()
        });
        let (instance, effect) = app.world().resource::<Observed>().effects[0].clone();
        assert!(matches!(&effect, StoryEffect::SaveSlot(saved) if saved == &slot));
        assert_eq!(global(&app, "before"), Value::Int(41));
        assert_eq!(global(&app, "after"), Value::Bool(false));
        assert_eq!(crate::storage::profile::read_int("counter").unwrap(), 42);
        let request = app
            .world_mut()
            .resource_mut::<ScriptRuntimeState>()
            .register_effect_request(instance)
            .unwrap();
        let snapshot = app
            .world()
            .resource::<ScriptRuntimeState>()
            .story()
            .unwrap()
            .snapshot()
            .unwrap();
        let mut waiting = StoryRuntime::restore(code.clone(), snapshot).unwrap();
        assert!(matches!(
            waiting.step().unwrap(),
            Some(StoryRuntimeEvent::TaskEffect {
                effect: StoryEffect::SaveSlot(_),
                ..
            })
        ));
        assert_eq!(waiting.step().unwrap(), None);
        let data = crate::script::story::capture_runtime_storage_save(
            app.world().resource::<ScriptRuntimeState>(),
            &Default::default(),
            &Default::default(),
            request,
        )
        .unwrap();
        let receipt = crate::storage::write_save_data_to_root(
            &crate::storage::save_root_path(),
            &slot,
            &data,
        )
        .unwrap();
        app.world_mut()
            .resource_mut::<ScriptRuntimeState>()
            .storage_write_pending
            .insert(request, receipt.clone());
        app.update();
        assert_eq!(global(&app, "after"), Value::Bool(false));
        futures_lite::future::block_on(receipt.wait()).unwrap();
        let response = {
            let mut runtime = app.world_mut().resource_mut::<ScriptRuntimeState>();
            runtime.settle_storage_write();
            runtime.response_inbox.remove(&request).unwrap()
        };
        app.world_mut()
            .resource_mut::<ScriptRuntimeState>()
            .consume_response(request, &response)
            .unwrap();
        until(&mut app, &wakes, |world| {
            world.resource::<Observed>().completions == 1
        });
        assert_eq!(global(&app, "after"), Value::Bool(true));
        assert_eq!(
            app.world().resource::<Observed>().logs,
            ["prefix", "joined"]
        );
        let recorded = app.world().resource::<Observed>().inputs.clone();
        assert_eq!(recorded.len(), 1);
        crate::storage::profile::write_int("counter", 99).unwrap();
        futures_lite::future::block_on(hiraku_storage::wait_for_durability()).unwrap();
        let blocker = Blocker::new();
        let mut restored = StoryRuntime::restore(code.clone(), data.vm_snapshot.unwrap()).unwrap();
        let mut replay = StoryRuntime::new(code).unwrap();
        replay.replay_inputs(recorded);
        for runtime in [&mut restored, &mut replay] {
            let mut logs = Vec::new();
            loop {
                match runtime.step().unwrap() {
                    Some(StoryRuntimeEvent::Effect(StoryEffect::Log(text))) => logs.push(text),
                    Some(StoryRuntimeEvent::Completed(_)) => break,
                    event => {
                        panic!("save/replay must not rerun IO or wait for a second save: {event:?}")
                    }
                }
            }
            assert_eq!(
                runtime.export_global("save_profile.before").unwrap(),
                Some(Value::Int(41))
            );
            assert_eq!(
                runtime.export_global("save_profile.after").unwrap(),
                Some(Value::Bool(true))
            );
            assert_eq!(logs.last().map(String::as_str), Some("joined"));
            assert!(!runtime.has_pending_native_io());
        }
        assert_eq!(crate::storage::profile::read_int("counter").unwrap(), 99);
        blocker.release();
    }
    // Both real save receipts become ready before either continuation gets a
    // frame. Suspending one profile writer must retain the other completion.
    let code = crate::script::project::compile_story_fixture(
        "concurrent_profile.hks",
        r#"
        global var left = 0
        global var right = 0
        let first = seq {
            storage.save("left")
            left = profile.read<Int>("counter") ?: default()
            profile.write("counter", left + 1)
            log("left")
        }
        let second = par {
            storage.save("right")
            right = profile.read<Int>("counter") ?: default()
            profile.write("counter", right + 1)
            log("right")
        }
        first.await()
        second.await()
        log("joined")
    "#,
        &[],
    )
    .unwrap();
    let (mut app, wakes) = app(code);
    let mut requests = Vec::new();
    for index in 0..2 {
        until(&mut app, &wakes, |world| {
            world.resource::<Observed>().effects.len() > index
        });
        let (instance, effect) = app.world().resource::<Observed>().effects[index].clone();
        let StoryEffect::SaveSlot(slot) = effect else {
            panic!("concurrent save boundary");
        };
        let request = app
            .world_mut()
            .resource_mut::<ScriptRuntimeState>()
            .register_effect_request(instance)
            .unwrap();
        let data = crate::script::story::capture_runtime_storage_save(
            app.world().resource::<ScriptRuntimeState>(),
            &Default::default(),
            &Default::default(),
            request,
        )
        .unwrap();
        let receipt = crate::storage::write_save_data_to_root(
            &crate::storage::save_root_path(),
            &slot,
            &data,
        )
        .unwrap();
        futures_lite::future::block_on(receipt.clone().wait()).unwrap();
        app.world_mut()
            .resource_mut::<ScriptRuntimeState>()
            .storage_write_pending
            .insert(request, receipt);
        requests.push(request);
    }
    // Force a cold profile cache so the first resumed branch suspends on IO
    // while retaining the sibling continuation's completion.
    _workspace.profile.invalidate_cache();
    let blocker = Blocker::new();
    {
        let mut runtime = app.world_mut().resource_mut::<ScriptRuntimeState>();
        runtime.settle_storage_write();
        for request in requests {
            let response = runtime
                .response_inbox
                .remove(&request)
                .expect("each saved execution retains its completion");
            runtime.consume_response(request, &response).unwrap();
        }
    }
    app.update();
    app.update();
    assert!(
        app.world()
            .resource::<ScriptRuntimeState>()
            .story()
            .unwrap()
            .has_pending_native_io()
    );
    assert!(app.world().resource::<Observed>().logs.is_empty());
    blocker.release();
    until(&mut app, &wakes, |world| {
        world.resource::<Observed>().completions == 1
    });
    assert_eq!(global(&app, "left"), Value::Int(99));
    assert_eq!(global(&app, "right"), Value::Int(100));
    assert_eq!(crate::storage::profile::read_int("counter").unwrap(), 101);
    assert_eq!(
        app.world().resource::<Observed>().logs,
        ["left", "right", "joined"]
    );
    assert_eq!(app.world().resource::<Observed>().inputs.len(), 2);
}

#[test]
fn cold_profile_errors_fail_once_without_fabricated_values_and_explicit_replacement_recovers() {
    if !isolated(
        "cold_profile_errors_fail_once_without_fabricated_values_and_explicit_replacement_recovers",
    ) {
        return;
    }
    let workspace = Workspace::new(Some(b"broken profile document".to_vec()));
    let code = crate::script::project::compile_story_fixture(
        "corrupt.hks",
        r#"
        global var prefix = 0
        global var after = false
        prefix += 1
        log("before")
        let result: Int = profile.read("counter") ?: default()
        after = true
        log("incorrect")
    "#,
        &[],
    )
    .unwrap();
    let (mut app, wakes) = app(code);
    let blocker = Blocker::new();
    app.update();
    app.update();
    assert!(!app.world().resource::<ScriptRuntimeState>().is_failed());
    blocker.release();
    until(&mut app, &wakes, |world| {
        world.resource::<ScriptRuntimeState>().is_failed()
    });
    assert_eq!(global(&app, "prefix"), Value::Int(1));
    assert_eq!(global(&app, "after"), Value::Bool(false));
    assert_eq!(app.world().resource::<Observed>().logs, ["before"]);
    assert_eq!(app.world().resource::<Observed>().errors.len(), 1);
    assert!(app.world().resource::<Observed>().inputs.is_empty());
    app.update();
    assert_eq!(app.world().resource::<Observed>().errors.len(), 1);
    std::fs::write(
        workspace.root.join("saves/profile.bhson"),
        document([("counter", Value::Int(12))]),
    )
    .unwrap();
    workspace.profile.invalidate_cache();
    let replacement = crate::script::project::compile_story_fixture(
        "recover.hks",
        "global var result: Int = profile.read(\"counter\") ?: default()\nlog(\"recovered\")",
        &[],
    )
    .unwrap();
    app.world_mut()
        .resource_mut::<ScriptRuntimeState>()
        .start_story(StoryRuntime::new(replacement).unwrap());
    until(&mut app, &wakes, |world| {
        world.resource::<Observed>().completions == 1
    });
    assert_eq!(global(&app, "result"), Value::Int(12));
    assert_eq!(
        app.world().resource::<Observed>().logs,
        ["before", "recovered"]
    );
    assert_eq!(app.world().resource::<Observed>().errors.len(), 1);
}
