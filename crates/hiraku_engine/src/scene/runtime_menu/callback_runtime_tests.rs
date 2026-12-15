use super::*;
use crate::script::ui::UiContext;
use crate::{scene::UiFonts, ui::ScreenSpec};
use bevy::ecs::world::CommandQueue;
use std::{
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

const SOURCE: &str = r#"global var count = 0
canvas {
    text(count.toString())
    button { text("run") }.onClick {
        count += 1
        let before: Int = profile.read("counter") ?: default()
        profile.write("counter", before + 1)
        count += 1
    }.onHoverChange { hovered: Bool -> if hovered { count += 10 } else { count += 100 } }
}"#;

struct Workspace {
    root: std::path::PathBuf,
    previous: std::path::PathBuf,
    store: hiraku_storage::BufferedStorage,
}
impl Workspace {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("hiraku-callback-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let previous = std::env::current_dir().unwrap();
        std::env::set_current_dir(&root).unwrap();
        let store = hiraku_storage::BufferedStorage::new(
            root.join("saves"),
            "hiraku.profile.bhson",
            "bhson",
        );
        Self {
            root,
            previous,
            store,
        }
    }
}
impl Drop for Workspace {
    fn drop(&mut self) {
        std::env::set_current_dir(&self.previous).unwrap();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn isolated(name: &str) -> bool {
    const CHILD: &str = "HIRAKU_CALLBACK_RUNTIME_CHILD";
    let name = format!("{}::{name}", module_path!().split_once("::").unwrap().1);
    if std::env::var(CHILD).ok().as_deref() == Some(name.as_str()) {
        return true;
    }
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &name, "--nocapture", "--test-threads=1"])
        .env(CHILD, &name)
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success(), "isolated callback process failed");
            return false;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("callback scenario blocked its runner");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn app(workspace: &Workspace) -> (App, ScreenSpec, mpsc::Receiver<()>) {
    hiraku_storage::initialize_runtime("callback-fixture", vec![workspace.store.clone()]);
    bevy::tasks::IoTaskPool::get_or_init(|| {
        bevy::tasks::TaskPoolBuilder::new()
            .num_threads(1)
            .thread_name("callback-test-io".into())
            .build()
    });
    let (wake, wakeups) = mpsc::channel();
    hiraku_storage::set_runtime_waker(Some(Arc::new(move || {
        let _ = wake.send(());
    })));
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
        .init_resource::<crate::scene::save_preview::SavePreview>()
        .init_resource::<TextureCatalog>()
        .init_resource::<TermCatalog>()
        .init_resource::<SceneSharedState>()
        .init_resource::<ScriptRuntimeState>()
        .init_resource::<FrontendState>()
        .init_resource::<UserSettings>()
        .init_resource::<crate::ui::UiModels>()
        .init_resource::<UiStyle>()
        .init_resource::<DialogueHistoryState>()
        .init_resource::<StageState>()
        .init_resource::<PendingWaits>()
        .init_resource::<PendingScriptCommands>()
        .init_resource::<DialogueState>()
        .init_resource::<SceneChoiceState>()
        .init_resource::<ScreenUiState>()
        .init_resource::<OverlayUiState>()
        .init_resource::<AnimationState>()
        .init_resource::<VoiceState>()
        .init_resource::<PendingCharacterShows>()
        .insert_resource(VfsResource(crate::vfs::HdpVfs::new(&workspace.root).into()))
        .add_message::<crate::scene::screen_ui::UiEffectMessage>()
        .add_message::<ScriptResponseMessage>()
        .add_message::<PointerClick>()
        .add_message::<crate::scene::widgets::UiCallbackRequest>()
        .add_message::<bevy::window::RequestRedraw>()
        .add_systems(
            Update,
            (
                handle_runtime_menu_buttons,
                crate::scene::screen_ui::update_ui_reactive_bindings,
                crate::scene::rich_text::update,
            )
                .chain(),
        );
    app.world_mut()
        .resource_mut::<SceneSharedState>()
        .0
        .input_mode
        .enabled = true;
    let screen = crate::script::ui::evaluate_ui_component_named_with_args(
        "memory://callback.hks",
        SOURCE,
        UiContext::default(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[StoredValue::Map(BTreeMap::new())],
    )
    .unwrap();
    (app, screen, wakeups)
}

fn mount(app: &mut App, screen: &ScreenSpec) -> Entity {
    let assets = app.world().resource::<AssetServer>().clone();
    let mut queue = CommandQueue::default();
    let root = {
        let mut commands = Commands::new(&mut queue, app.world());
        crate::scene::screen_ui::spawn_screen_ui(
            &mut commands,
            &assets,
            &UiFonts {
                regular: Handle::default(),
                _fonts: vec![],
            },
            &UiStyle::default(),
            screen,
            true,
        )
        .root
    };
    queue.apply(app.world_mut());
    app.world_mut().resource_mut::<ScreenUiState>().active_root = Some(root);
    root
}

fn invoke(app: &mut App, root: Entity) {
    let (entity, callback) = app
        .world_mut()
        .query::<(Entity, &RuntimeMenuButton)>()
        .iter(app.world())
        .find(|(_, button)| button.screen_root == Some(root))
        .map(|(entity, button)| (entity, button.callback.clone()))
        .unwrap();
    app.world_mut()
        .write_message(crate::scene::widgets::UiCallbackRequest {
            entity,
            root,
            callback,
            arguments: Vec::new(),
            kind: crate::scene::widgets::UiCallbackKind::Input,
        });
}

fn count(app: &App, root: Entity) -> i64 {
    let globals = &app
        .world()
        .get::<crate::scene::widgets::UiLocalState>(root)
        .unwrap()
        .0;
    let value = globals
        .get("count")
        .or_else(|| {
            globals
                .iter()
                .find(|(k, _)| k.ends_with(".count"))
                .map(|(_, v)| v)
        })
        .expect("counter global present");
    match value {
        hiraku_script::Value::Int(value) => *value,
        value => panic!("counter value: {value:?}"),
    }
}

fn wait(app: &mut App, root: Entity, value: i64, wakeups: &mpsc::Receiver<()>) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        app.update();
        if count(app, root) == value {
            break;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "callback did not settle");
        wakeups.recv_timeout(remaining).unwrap_or_else(|error| panic!(
            "callback wake {error}: expected {value}, got {}, storage {:?}, active {:?}, profile file {}",
            count(app, root), hiraku_storage::runtime_status(),
            app.world().resource::<ScreenUiState>().active_root,
            std::path::Path::new("saves/profile.bhson").exists(),
        ));
    }
    assert!(
        app.world_mut()
            .query::<&Text>()
            .iter(app.world())
            .any(|text| text.0 == value.to_string()),
        "actual reactive text must receive the callback's owned state"
    );
}

#[test]
fn io_callback_keeps_frames_live_and_resumes_owned_state_without_restarting() {
    if !isolated("io_callback_keeps_frames_live_and_resumes_owned_state_without_restarting") {
        return;
    }
    let workspace = Workspace::new();
    let (mut app, screen, wakeups) = app(&workspace);
    let root = mount(&mut app, &screen);
    let (started, worker_started) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    let blocker = bevy::tasks::IoTaskPool::get().spawn(async move {
        started.send(()).unwrap();
        blocked.recv().unwrap();
    });
    worker_started.recv_timeout(Duration::from_secs(5)).unwrap();
    invoke(&mut app, root);
    app.update();
    app.update();
    assert_eq!(
        count(&app, root),
        0,
        "partial callback state is not committed before completion"
    );
    assert!(!workspace.root.join("saves/profile.bhson").exists());
    release.send(()).unwrap();
    futures_lite::future::block_on(blocker);
    wait(&mut app, root, 2, &wakeups);
    futures_lite::future::block_on(hiraku_storage::wait_for_durability()).unwrap();
    assert_eq!(crate::storage::profile::read_int("counter").unwrap(), 1);
    invoke(&mut app, root);
    wait(&mut app, root, 4, &wakeups);
    futures_lite::future::block_on(hiraku_storage::wait_for_durability()).unwrap();
    assert_eq!(crate::storage::profile::read_int("counter").unwrap(), 2);
    hiraku_storage::set_runtime_waker(None);
}

#[test]
fn hover_exit_is_not_lost_while_an_earlier_callback_awaits_io() {
    if !isolated("hover_exit_is_not_lost_while_an_earlier_callback_awaits_io") { return; }
    let workspace = Workspace::new();
    let (mut app, screen, wakeups) = app(&workspace);
    let root = mount(&mut app, &screen);
    let (started, worker_started) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    let blocker = bevy::tasks::IoTaskPool::get().spawn(async move {
        started.send(()).unwrap();
        blocked.recv().unwrap();
    });
    worker_started.recv_timeout(Duration::from_secs(5)).unwrap();
    invoke(&mut app, root);
    app.update();
    let (entity, handler) = app.world_mut().query::<(Entity, &crate::ui::HoverHandler)>()
        .single(app.world()).map(|(entity, handler)| (entity, handler.clone())).unwrap();
    for hovered in [true, false] {
        app.world_mut().write_message(crate::scene::widgets::UiCallbackRequest {
            entity, root, callback: handler.callback.clone(),
            arguments: vec![hiraku_script::Value::Bool(hovered)],
            kind: crate::scene::widgets::UiCallbackKind::Hover(handler.site, handler.occurrence),
        });
        app.update();
    }
    assert_eq!(count(&app, root), 0);
    release.send(()).unwrap();
    futures_lite::future::block_on(blocker);
    wait(&mut app, root, 2, &wakeups);
    wait(&mut app, root, 112, &wakeups);
    app.update();
    assert_eq!(count(&app, root), 112, "neither edge replays");
    hiraku_storage::set_runtime_waker(None);
}

#[cfg(unix)]
#[test]
fn retired_callback_does_not_touch_fresh_root_but_started_profile_body_drains() {
    use std::io::Write;
    if !isolated("retired_callback_does_not_touch_fresh_root_but_started_profile_body_drains") {
        return;
    }
    let workspace = Workspace::new();
    let (mut app, screen, _wakeups) = app(&workspace);
    let root = mount(&mut app, &screen);
    let path = workspace.root.join("saves/profile.bhson");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&path)
            .status()
            .unwrap()
            .success()
    );
    workspace.store.invalidate_cache();
    invoke(&mut app, root);
    app.update();
    let mut writer = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    app.world_mut().despawn(root);
    let fresh = mount(&mut app, &screen);
    app.update();
    let mut drain = Box::pin(hiraku_storage::wait_for_durability());
    assert!(
        futures_lite::future::block_on(futures_lite::future::poll_once(drain.as_mut())).is_none()
    );
    #[derive(serde::Serialize)]
    struct EmptyProfile {
        version: u32,
        entries: BTreeMap<String, hiraku_script::hson::HsonValue>,
    }
    writer
        .write_all(
            &hiraku_script::bhson::to_vec(&EmptyProfile {
                version: 1,
                entries: BTreeMap::new(),
            })
            .unwrap(),
        )
        .unwrap();
    drop(writer);
    futures_lite::future::block_on(drain).unwrap();
    app.update();
    assert_eq!(count(&app, fresh), 0);
    assert_eq!(crate::storage::profile::read_int("counter").unwrap(), 1);
    assert!(
        app.world_mut()
            .query::<&Text>()
            .iter(app.world())
            .all(|text| text.0 != "2")
    );
    hiraku_storage::set_runtime_waker(None);
}

#[test]
fn cold_native_properties_and_structure_keep_frames_live_then_publish_current_data() {
    if !isolated("cold_native_properties_and_structure_keep_frames_live_then_publish_current_data")
    {
        return;
    }
    let workspace = Workspace::new();
    let (mut app, _, wakeups) = app(&workspace);
    crate::storage::profile::write_bool("allowed", true).unwrap();
    futures_lite::future::block_on(workspace.store.wait_for_durability()).unwrap();
    let screen = crate::script::ui::evaluate_ui_component_named_with_args(
        "memory://cold_properties.hks",
        r#"global var frame = 0
canvas {
    text((profile.read<Int>("counter") ?: default()).toString())
    button { text("restricted") }.enabled(profile.read("allowed") ?: default()).onClick { () }
    if (profile.read<Int>("counter") ?: default()) == 0 { text("empty") } else { text("occupied") }
    text(storage.exists("slot").toString())
}.onUpdate { dt: Duration -> frame += 1 }"#,
        UiContext::default(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[StoredValue::Map(BTreeMap::new())],
    )
    .unwrap();
    let root = mount(&mut app, &screen);
    app.insert_resource(UiFonts {
        regular: Handle::default(),
        _fonts: vec![],
    })
    .init_asset::<Image>()
    .init_asset::<bevy::shader::Shader>()
    .init_resource::<crate::input::HirakuTextFocus>()
    .add_systems(First, crate::storage::poll_runtime_storage)
    .add_systems(Update, crate::scene::ui_timers::update.before(handle_runtime_menu_buttons))
    .add_systems(
        Update,
        (
            crate::scene::screen_ui::update_builtin_ui_models,
            crate::scene::screen_ui::recompose_screen_ui,
        )
            .chain()
            .after(handle_runtime_menu_buttons)
            .before(crate::scene::screen_ui::update_ui_reactive_bindings),
    );
    assert!(
        app.world_mut()
            .query::<&crate::ui::ScreenUiButton>()
            .iter(app.world())
            .all(|button| button.enabled)
    );
    crate::storage::profile::write_int("counter", 9).unwrap();
    crate::storage::profile::write_bool("allowed", false).unwrap();
    futures_lite::future::block_on(workspace.store.wait_for_durability()).unwrap();
    workspace.store.invalidate_cache();
    let slots =
        hiraku_storage::BufferedStorage::new(workspace.root.join("saves"), "hiraku.save", "hson");
    slots
        .enqueue_write(
            &format!("slot-{}", blake3::hash(b"slot").to_hex()),
            b"corrupt index",
        )
        .unwrap();
    futures_lite::future::block_on(slots.wait_for_durability()).unwrap();
    let (started, worker_started) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    let blocker = bevy::tasks::IoTaskPool::get().spawn(async move {
        started.send(()).unwrap();
        blocked.recv().unwrap();
    });
    worker_started.recv_timeout(Duration::from_secs(5)).unwrap();
    app.update();
    app.update();
    assert_eq!(
        app.world().resource::<ScreenUiState>().active_root,
        Some(root)
    );
    assert!(
        app.world_mut()
            .query::<&Text>()
            .iter(app.world())
            .any(|text| text.0 == "empty")
    );
    assert!(
        app.world_mut()
            .query::<&crate::ui::ScreenUiButton>()
            .iter(app.world())
            .all(|button| !button.enabled),
        "cold enabled queries fail closed"
    );
    let button = app
        .world_mut()
        .query::<(Entity, &crate::ui::ScreenUiButton)>()
        .single(app.world())
        .unwrap()
        .0;
    app.world_mut()
        .entity_mut(button)
        .insert(PickingInteraction::Pressed);
    release.send(()).unwrap();
    futures_lite::future::block_on(blocker);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !crate::storage::storage_ready() {
        assert!(
            Instant::now() < deadline,
            "ready recomposition must release IO admission while a control is held"
        );
        let _ = wakeups.recv_timeout(Duration::from_millis(20));
        app.update();
    }
    assert!(
        app.world_mut()
            .query::<&Text>()
            .iter(app.world())
            .any(|text| text.0 == "empty"),
        "a held interaction keeps its existing subtree"
    );
    app.world_mut()
        .entity_mut(button)
        .insert(PickingInteraction::None);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        app.update();
        let mut texts = app.world_mut().query::<&Text>();
        let texts = texts
            .iter(app.world())
            .map(|text| text.0.as_str())
            .collect::<Vec<_>>();
        if texts.contains(&"9") && texts.contains(&"occupied") && texts.contains(&"true") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "cold query completion did not update visible UI: {texts:?}"
        );
        let _ = wakeups.recv_timeout(Duration::from_millis(20));
    }
    assert!(matches!(app.world().get::<crate::scene::widgets::UiLocalState>(root).unwrap().0["cold_properties.frame"],
        hiraku_script::Value::Int(n) if n > 0), "the mounted clock ran while the page changed");
    assert_eq!(
        app.world().resource::<ScreenUiState>().active_root,
        Some(root)
    );
    assert!(
        app.world_mut()
            .query::<&crate::ui::ScreenUiButton>()
            .iter(app.world())
            .all(|button| !button.enabled)
    );
    // Corrupt indexes occupy a deletable slot, but never advertise a preview.
    use crate::storage::ui_queries::{self, ReadMode};
    assert_eq!(
        ui_queries::thumbnail("slot", ReadMode::Prepare).unwrap(),
        None
    );
    assert!(matches!(
        ui_queries::problem("slot", ReadMode::Prepare),
        Err(hiraku_script::native::NativeError::WouldBlock)
    ));
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        app.update();
        match ui_queries::problem("slot", ReadMode::Prepare) {
            Ok(Some(problem)) => {
                assert!(!problem.is_empty());
                break;
            }
            Err(hiraku_script::native::NativeError::WouldBlock) => {}
            result => panic!("corrupt publication must report its error: {result:?}"),
        }
        assert!(
            Instant::now() < deadline,
            "slot validation did not complete"
        );
        let _ = wakeups.recv_timeout(Duration::from_millis(20));
    }
    // A retired owner must not receive a late structural replacement.
    crate::storage::profile::write_int("counter", 11).unwrap();
    futures_lite::future::block_on(workspace.store.wait_for_durability()).unwrap();
    workspace.store.invalidate_cache();
    let (started, worker_started) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    let blocker = bevy::tasks::IoTaskPool::get().spawn(async move {
        started.send(()).unwrap();
        blocked.recv().unwrap();
    });
    worker_started.recv_timeout(Duration::from_secs(5)).unwrap();
    app.update();
    let fresh = crate::script::ui::evaluate_ui_component_named_with_args(
        "memory://fresh.hks",
        "canvas { text(\"fresh\") }",
        UiContext::default(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[StoredValue::Map(BTreeMap::new())],
    )
    .unwrap();
    app.world_mut().entity_mut(root).despawn();
    let fresh = mount(&mut app, &fresh);
    app.update();
    release.send(()).unwrap();
    futures_lite::future::block_on(blocker);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !crate::storage::storage_ready() {
        assert!(
            Instant::now() < deadline,
            "retired recomposition did not settle"
        );
        let _ = wakeups.recv_timeout(Duration::from_millis(20));
        app.update();
    }
    app.update();
    app.update();
    assert_eq!(
        app.world().resource::<ScreenUiState>().active_root,
        Some(fresh)
    );
    assert_eq!(
        app.world_mut()
            .query::<&Text>()
            .single(app.world())
            .unwrap()
            .0,
        "fresh"
    );
    hiraku_storage::set_runtime_waker(None);
}

#[test]
fn cold_query_after_private_input_change_refreshes_without_rebuilding_its_widget() {
    if !isolated("cold_query_after_private_input_change_refreshes_without_rebuilding_its_widget") {
        return;
    }
    let workspace = Workspace::new();
    let (mut app, _, wakeups) = app(&workspace);
    let slots =
        hiraku_storage::BufferedStorage::new(workspace.root.join("saves"), "hiraku.save", "hson");
    slots
        .enqueue_write(
            &format!("slot-{}", blake3::hash(b"slot").to_hex()),
            b"corrupt index",
        )
        .unwrap();
    futures_lite::future::block_on(slots.wait_for_durability()).unwrap();
    let screen = crate::script::ui::evaluate_ui_component_named_with_args(
        "memory://private_query.hks",
        r#"global var slotName = "empty"
global let exists = { slot: String -> storage.exists(slot) }
canvas {
    text(exists(slotName).toString())
    button { text("change") }.onClick { slotName = "slot" }
}"#,
        UiContext::default(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[StoredValue::Map(BTreeMap::new())],
    )
    .unwrap();
    let root = mount(&mut app, &screen);
    app.insert_resource(UiFonts {
        regular: Handle::default(),
        _fonts: vec![],
    })
    .init_resource::<crate::input::HirakuTextFocus>()
    .add_systems(First, crate::storage::poll_runtime_storage)
    .add_systems(
        Update,
        (
            crate::scene::screen_ui::update_builtin_ui_models,
            crate::scene::screen_ui::recompose_screen_ui,
        )
            .chain()
            .after(handle_runtime_menu_buttons)
            .before(crate::scene::screen_ui::update_ui_reactive_bindings),
    );
    app.update();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !crate::storage::storage_ready() {
        assert!(
            Instant::now() < deadline,
            "initial composition did not settle"
        );
        let _ = wakeups.recv_timeout(Duration::from_millis(20));
        app.update();
    }
    app.update();
    let text = app
        .world_mut()
        .query::<(Entity, &Text)>()
        .iter(app.world())
        .find(|(_, text)| text.0 == "false")
        .map(|(entity, _)| entity)
        .unwrap();
    let (started, worker_started) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    let blocker = bevy::tasks::IoTaskPool::get().spawn(async move {
        started.send(()).unwrap();
        blocked.recv().unwrap();
    });
    worker_started.recv_timeout(Duration::from_secs(5)).unwrap();
    invoke(&mut app, root);
    app.update();
    app.update();
    assert_eq!(app.world().get::<Text>(text).unwrap().0, "false");
    release.send(()).unwrap();
    futures_lite::future::block_on(blocker);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        app.update();
        let visible = &app
            .world()
            .get::<Text>(text)
            .expect("a property update keeps its widget")
            .0;
        if visible == "true" {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "native alias query did not refresh: {visible}"
        );
        let _ = wakeups.recv_timeout(Duration::from_millis(20));
    }
    hiraku_storage::set_runtime_waker(None);
}
