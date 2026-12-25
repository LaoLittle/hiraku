use super::*;
use std::{path::PathBuf, sync::{Arc, mpsc}, time::{Duration, Instant}};

fn isolated(name: &str, run: impl FnOnce()) {
    const CHILD: &str = "HIRAKU_EXIT_TEST_CHILD";
    if std::env::var(CHILD).ok().as_deref() != Some(name) {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--nocapture", "--test-threads=1"])
            .env(CHILD, name).status().expect("isolated shutdown process");
        assert!(status.success(), "shutdown process failed");
        return;
    }
    run();
}

struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("hiraku-exit-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        Self(root)
    }
}
impl Drop for Directory {
    fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
}

fn app() -> (App, mpsc::Receiver<()>) {
    let (wake, ready) = mpsc::channel();
    hiraku_storage::set_runtime_waker(Some(Arc::new(move || { let _ = wake.send(()); })));
    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    install(&mut app);
    (app, ready)
}

fn finish(app: &mut App, ready: &mpsc::Receiver<()>) -> AppExit {
    let deadline = Instant::now() + Duration::from_secs(10);
    while app.world().resource::<Messages<AppExit>>().is_empty() {
        ready.recv_timeout(deadline.saturating_duration_since(Instant::now())).expect("shutdown completion wake");
        app.update();
    }
    hiraku_storage::set_runtime_waker(None);
    app.world_mut().resource_mut::<Messages<AppExit>>().drain()
        .reduce(|previous, next| if previous.is_error() { previous } else { next }).unwrap()
}

#[test]
fn exit_waits_for_preparation_and_its_later_accepted_publication() {
    isolated("runtime_control::exit::tests::exit_waits_for_preparation_and_its_later_accepted_publication", || {
        let root = Directory::new();
        let store = hiraku_storage::BufferedStorage::new(&root.0, "shutdown", "bin");
        hiraku_storage::initialize_runtime("shutdown", vec![store.clone()]);
        let lease = hiraku_storage::begin_runtime_activity().unwrap();
        let (mut app, ready) = app();
        app.world_mut().write_message(AppExit::Success);
        app.update();
        assert!(app.world().resource::<Messages<AppExit>>().is_empty(), "preparation is not a durable write yet");
        let receipt = store.enqueue_write("preferences", b"accepted before shutdown").unwrap();
        drop(lease);
        assert_eq!(finish(&mut app, &ready), AppExit::Success);
        assert!(receipt.try_result().expect("publication settled before exit").is_ok());
        assert_eq!(std::fs::read(root.0.join("preferences.bin")).unwrap(), b"accepted before shutdown");
    });
}

#[test]
fn a_failed_domain_does_not_skip_healthy_writes_or_downgrade_error_exit() {
    isolated("runtime_control::exit::tests::a_failed_domain_does_not_skip_healthy_writes_or_downgrade_error_exit", || {
        let root = Directory::new();
        let bad_root = root.0.join("bad");
        std::fs::write(&bad_root, b"not a directory").unwrap();
        let bad = hiraku_storage::BufferedStorage::new(bad_root, "shutdown", "bin");
        let good = hiraku_storage::BufferedStorage::new(root.0.join("good"), "shutdown", "bin");
        hiraku_storage::initialize_runtime("shutdown", vec![bad.clone(), good.clone()]);
        let failed = bad.enqueue_write("value", b"cannot publish").unwrap();
        let bytes = vec![0x5a; 2 * 1024 * 1024];
        let healthy = good.enqueue_write("value", &bytes).unwrap();
        let (mut app, ready) = app();
        let error_exit = AppExit::Error(std::num::NonZeroU8::new(7).unwrap());
        app.world_mut().write_message(error_exit.clone());
        app.world_mut().write_message(AppExit::Success);
        app.update();
        assert_eq!(finish(&mut app, &ready), error_exit);
        assert!(failed.try_result().expect("failed publication settled").is_err());
        assert!(healthy.try_result().expect("healthy publication must not be skipped").is_ok());
        assert_eq!(std::fs::read(root.0.join("good/value.bin")).unwrap(), bytes);
    });
}

#[test]
fn close_publishes_armed_story_once_before_app_exit() {
    isolated("runtime_control::exit::tests::close_publishes_armed_story_once_before_app_exit", || {
        use crate::script::story::{ScriptRequestId, ScriptRuntimeState, StoryRuntime, StoryRuntimeEvent, compile_story_bytecode};
        let root = Directory::new();
        let original = std::env::current_dir().unwrap();
        std::env::set_current_dir(&root.0).unwrap();
        hiraku_storage::initialize_runtime("close-suspension", vec![]);
        let (mut app, ready) = app();
        let code = compile_story_bytecode("game.hks", "storage.setSuspendSlot(\"continue\")\nchoice { option(\"Continue\") { \"after\" } }").unwrap();
        let mut story = StoryRuntime::new(code.clone()).unwrap();
        assert!(matches!(story.step().unwrap(), Some(StoryRuntimeEvent::Choice { .. })));
        story.bind_boundary_request(ScriptRequestId(1)).unwrap();
        let mut runtime = ScriptRuntimeState::default();
        runtime.start_story(story);
        runtime.current_script = Some("game.hks".into());
        app.insert_resource(runtime).init_resource::<crate::state::SceneSharedState>()
            .init_resource::<crate::scene::DialogueHistoryState>()
            .init_resource::<crate::scene::PendingScriptCommands>();
        assert!(!crate::storage::save_slot_exists("continue").unwrap());
        app.world_mut().write_message(AppExit::Success);
        app.update();
        assert_eq!(finish(&mut app, &ready), AppExit::Success);
        let save = crate::storage::load_save_data("continue").unwrap();
        let mut player = crate::scene::suspend::load_in_player(save, code);
        let restored = player.story_mut().unwrap();
        assert_eq!(restored.suspend_slot(), Some("continue"));
        assert!(matches!(restored.step().unwrap(), Some(StoryRuntimeEvent::Choice { .. })));
        std::env::set_current_dir(original).unwrap();
    });
}

#[test]
fn notify_host_session_exit_drains_storage_and_suspend_before_emitting_hiraku_exit() {
    isolated(
        "runtime_control::exit::tests::notify_host_session_exit_drains_storage_and_suspend_before_emitting_hiraku_exit",
        || {
            use crate::runtime_control::{HirakuExit, RuntimeExitPolicy, request_exit};
            use crate::script::story::{
                ScriptRequestId, ScriptRuntimeState, StoryRuntime, StoryRuntimeEvent,
                compile_story_bytecode,
            };

            let root = Directory::new();
            let original = std::env::current_dir().unwrap();
            std::env::set_current_dir(&root.0).unwrap();
            let store = hiraku_storage::BufferedStorage::new(&root.0, "notify-exit", "bin");
            hiraku_storage::initialize_runtime("notify-exit", vec![store.clone()]);
            let lease = hiraku_storage::begin_runtime_activity().unwrap();

            let (mut app, ready) = app();
            app.add_message::<bevy::window::RequestRedraw>()
                .insert_resource(RuntimeExitPolicy::NotifyHost);

            let code = compile_story_bytecode(
                "game.hks",
                "storage.setSuspendSlot(\"continue\")\nchoice { option(\"Continue\") { \"after\" } }",
            )
            .unwrap();
            let mut story = StoryRuntime::new(code.clone()).unwrap();
            assert!(matches!(story.step().unwrap(), Some(StoryRuntimeEvent::Choice { .. })));
            story.bind_boundary_request(ScriptRequestId(1)).unwrap();
            let mut runtime = ScriptRuntimeState::default();
            runtime.start_story(story);
            runtime.current_script = Some("game.hks".into());
            app.insert_resource(runtime)
                .init_resource::<crate::state::SceneSharedState>()
                .init_resource::<crate::scene::DialogueHistoryState>()
                .init_resource::<crate::scene::PendingScriptCommands>();

            // Trigger script exit() via request_exit with ExitDrain present.
            fn trigger_once(
                mut done: Local<bool>,
                policy: Res<RuntimeExitPolicy>,
                mut drain: ResMut<ExitDrain>,
                mut requests: MessageWriter<HirakuExit>,
                mut app_exit: MessageWriter<AppExit>,
            ) {
                if !*done {
                    *done = true;
                    request_exit(&policy, Some(&mut drain), &mut requests, &mut app_exit);
                }
            }
            app.add_systems(Update, trigger_once);
            app.update();

            assert!(
                app.world().resource::<ExitDrain>().is_pending(),
                "ExitDrain must be pending while draining"
            );
            assert!(
                app.world().resource::<Messages<HirakuExit>>().is_empty(),
                "HirakuExit must NOT emit before durability drain finishes"
            );
            assert!(
                app.world().resource::<Messages<AppExit>>().is_empty(),
                "NotifyHost must never emit AppExit"
            );

            let receipt = store
                .enqueue_write("preferences", b"durable-before-hiraku-exit")
                .unwrap();
            drop(lease);

            let deadline = Instant::now() + Duration::from_secs(10);
            let mut redraw_cursor =
                bevy::ecs::message::MessageCursor::<bevy::window::RequestRedraw>::default();
            let mut saw_redraw = false;
            while app.world().resource::<Messages<HirakuExit>>().is_empty() {
                ready
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .expect("session exit completion wake");
                app.update();
                saw_redraw |= redraw_cursor
                    .read(app.world().resource::<Messages<bevy::window::RequestRedraw>>())
                    .next()
                    .is_some();
            }

            assert!(saw_redraw, "emitting HirakuExit must request a redraw for reactive hosts");
            assert_eq!(
                app.world_mut()
                    .resource_mut::<Messages<HirakuExit>>()
                    .drain()
                    .count(),
                1
            );
            assert!(
                app.world().resource::<Messages<AppExit>>().is_empty(),
                "NotifyHost must NOT emit AppExit"
            );
            assert!(
                !app.world().resource::<ExitDrain>().is_pending(),
                "ExitDrain must reset back to idle after emitting HirakuExit"
            );
            assert!(
                receipt
                    .try_result()
                    .expect("write settled before HirakuExit")
                    .is_ok()
            );
            assert_eq!(
                std::fs::read(root.0.join("preferences.bin")).unwrap(),
                b"durable-before-hiraku-exit"
            );
            let save = crate::storage::load_save_data("continue").unwrap();
            let mut player = crate::scene::suspend::load_in_player(save, code);
            assert_eq!(player.story_mut().unwrap().suspend_slot(), Some("continue"));

            // If a standalone host immediately translates HirakuExit -> AppExit::Success on the
            // next frame, ExitDrain must let it pass through without capturing a second suspend.
            app.world_mut().write_message(AppExit::Success);
            app.update();
            assert_eq!(
                app.world_mut()
                    .resource_mut::<Messages<AppExit>>()
                    .drain()
                    .collect::<Vec<_>>(),
                vec![AppExit::Success]
            );

            hiraku_storage::set_runtime_waker(None);
            std::env::set_current_dir(original).unwrap();
        },
    );
}

#[test]
fn notify_host_reset_allows_subsequent_exit_and_window_close_drain() {
    isolated(
        "runtime_control::exit::tests::notify_host_reset_allows_subsequent_exit_and_window_close_drain",
        || {
            use crate::runtime_control::{HirakuExit, RuntimeExitPolicy, request_exit};

            let root = Directory::new();
            let store = hiraku_storage::BufferedStorage::new(&root.0, "reusable-drain", "bin");
            hiraku_storage::initialize_runtime("reusable-drain", vec![store.clone()]);

            let (mut app1, ready1) = app();
            app1.insert_resource(RuntimeExitPolicy::NotifyHost);

            // First session exit drains and emits HirakuExit.
            app1.world_mut()
                .resource_mut::<ExitDrain>()
                .request_session_exit(RuntimeExitPolicy::NotifyHost);
            app1.update();
            let deadline = Instant::now() + Duration::from_secs(10);
            while app1.world().resource::<Messages<HirakuExit>>().is_empty() {
                ready1
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .expect("first session exit wake");
                app1.update();
            }
            assert_eq!(
                app1.world_mut()
                    .resource_mut::<Messages<HirakuExit>>()
                    .drain()
                    .count(),
                1
            );
            assert!(!app1.world().resource::<ExitDrain>().is_pending());

            // Simulate returning to launcher (`clear_world`) and then closing the OS window while a write is active.
            clear_world(app1.world_mut());
            let lease = hiraku_storage::begin_runtime_activity().unwrap();
            app1.world_mut().write_message(AppExit::Success);
            app1.update();
            assert!(
                app1.world().resource::<Messages<AppExit>>().is_empty(),
                "window close after session unload must still drain active storage"
            );
            let receipt = store.enqueue_write("after_unload", b"ok").unwrap();
            drop(lease);
            assert_eq!(finish(&mut app1, &ready1), AppExit::Success);
            assert!(receipt.try_result().expect("settled").is_ok());

            // Also verify ExitApplication drains and emits BOTH HirakuExit and AppExit::Success.
            let (mut app2, ready2) = app();
            app2.insert_resource(RuntimeExitPolicy::ExitApplication);
            let lease2 = hiraku_storage::begin_runtime_activity().unwrap();
            fn trigger_app_exit(
                mut done: Local<bool>,
                policy: Res<RuntimeExitPolicy>,
                mut drain: ResMut<ExitDrain>,
                mut requests: MessageWriter<HirakuExit>,
                mut app_exit: MessageWriter<AppExit>,
            ) {
                if !*done {
                    *done = true;
                    request_exit(&policy, Some(&mut drain), &mut requests, &mut app_exit);
                }
            }
            app2.add_systems(Update, trigger_app_exit);
            app2.update();
            assert!(app2.world().resource::<Messages<HirakuExit>>().is_empty());
            assert!(app2.world().resource::<Messages<AppExit>>().is_empty());
            drop(lease2);
            assert_eq!(finish(&mut app2, &ready2), AppExit::Success);
            assert_eq!(
                app2.world_mut()
                    .resource_mut::<Messages<HirakuExit>>()
                    .drain()
                    .count(),
                1,
                "ExitApplication must emit both HirakuExit and AppExit::Success"
            );
        },
    );
}
