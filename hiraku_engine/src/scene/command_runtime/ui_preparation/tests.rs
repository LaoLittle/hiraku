use super::*;
use std::{
    sync::{Arc, mpsc},
    time::Duration,
};
use crate::{glossary::TermCatalog, script::story::RuntimeCommand};

fn pump(
    mut queue: ResMut<PendingScriptCommands>,
    mut runtime: ResMut<ScriptRuntimeState>,
    mut redraw: crate::redraw::Redraw,
    mut commands: Commands,
) {
    let _activities = queue.prepare_front_ui(&mut runtime, &mut redraw,
        |root| commands.get_entity(root).is_ok());
}

#[test]
fn completed_body_keeps_exit_barrier_until_acceptance_and_cannot_reopen_a_dead_parent() {
    const NAME: &str = "scene::command_runtime::ui_preparation::tests::completed_body_keeps_exit_barrier_until_acceptance_and_cannot_reopen_a_dead_parent";
    const CHILD: &str = "HIRAKU_UI_PREPARATION_CHILD";
    if std::env::var(CHILD).ok().as_deref() != Some(NAME) {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", NAME, "--nocapture", "--test-threads=1"])
            .env(CHILD, NAME)
            .status()
            .unwrap();
        assert!(status.success(), "isolated UI preparation process failed");
        return;
    }
    struct Directory(std::path::PathBuf);
    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let directory = Directory(
        std::env::temp_dir().join(format!("hiraku-ui-preparation-{}", uuid::Uuid::new_v4())),
    );
    std::fs::create_dir(&directory.0).unwrap();
    std::fs::write(directory.0.join("menu.ui.hks"), "import ui.widgets.*\ntype Result = Unit\n@ui global fn main(args: .{}) -> UiNode { canvas { text(\"old menu\") } }").unwrap();
    hiraku_storage::initialize_runtime("ui-preparation-fixture", vec![]);
    bevy::tasks::IoTaskPool::get_or_init(|| {
        bevy::tasks::TaskPoolBuilder::new()
            .num_threads(1)
            .thread_name("ui-preparation-test-io".into())
            .build()
    });
    let (completed, completion) = mpsc::channel();
    hiraku_storage::set_runtime_waker(Some(Arc::new(move || {
        if std::thread::current()
            .name()
            .is_some_and(|name| name.starts_with("ui-preparation-test-io"))
        {
            let _ = completed.send(());
        }
    })));
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .init_resource::<PendingScriptCommands>()
        .init_resource::<ScriptRuntimeState>()
        .add_systems(Update, pump);
    let parent = app.world_mut().spawn_empty().id();
    let vfs = VfsResource(
        crate::vfs::HdpVfs::new_with_config(&directory.0, "settings.hson", "startup.hks").into(),
    );
    let input = UiInput::capture(
        "menu.ui.hks",
        app.world().resource::<ScriptRuntimeState>(),
        &vfs,
        &UserSettings::default(),
        &crate::ui::UiModels::default(),
        Some(&TextureCatalog::default()),
        Some(&TermCatalog::default()),
        BTreeMap::new(),
        None,
    )
    .unwrap();
    app.world_mut()
        .resource_mut::<PendingScriptCommands>()
        .enqueue_ui(
            input,
            UiPlacement::Screen {
                done: None,
                push: true,
            },
            UiFailure::Input {
                description: "fixture UI failed".into(),
                root: Some(parent),
            },
        );
    app.update();
    completion.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(
        hiraku_storage::runtime_status(),
        hiraku_storage::RuntimeStorageStatus::Writing
    );
    let mut drain = Box::pin(hiraku_storage::wait_for_durability());
    assert!(
        futures_lite::future::block_on(futures_lite::future::poll_once(drain.as_mut())).is_none(),
        "exit cannot overtake a completed body whose result has not been accepted or discarded"
    );
    app.world_mut().despawn(parent);
    app.world_mut()
        .resource_mut::<PendingScriptCommands>()
        .enqueue_host(ScriptCommand::Runtime(RuntimeCommand::Log(
            "host recovery".into(),
        )));
    app.update();
    let mut queue = app.world_mut().resource_mut::<PendingScriptCommands>();
    let command = queue
        .dispatch_next()
        .expect("host recovery survives discarded UI");
    assert!(
        matches!(&command.command, QueuedSceneCommand::Script(ScriptCommand::Runtime(RuntimeCommand::Log(text))) if text == "host recovery")
    );
    assert!(
        queue.dispatch_next().is_none(),
        "dead parent must not enqueue its prepared modal"
    );
    drop(queue);
    futures_lite::future::block_on(drain).unwrap();
    hiraku_storage::set_runtime_waker(None);
}

#[test]
fn ui_input_capture_forwards_localization_to_prepared_screens() {
    struct Directory(std::path::PathBuf);
    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let directory = Directory(
        std::env::temp_dir().join(format!("hiraku-ui-l10n-{}", uuid::Uuid::new_v4())),
    );
    std::fs::create_dir(&directory.0).unwrap();
    std::fs::write(
        directory.0.join("settings.hson"),
        r#".{localization: .{original: "zh-CN", languages: [.{id: "zh-CN", name: "简体中文"}, .{id: "zh-TW", name: "繁體中文", fallback: "zh-CN"}]}}"#,
    )
    .unwrap();
    std::fs::write(
        directory.0.join("settings.ui.hks"),
        "import ui.widgets.*\ntype Result = Unit\n@ui global fn main(args: .{}) -> UiNode { canvas { text(item(localization.languages(), 1).name) } }",
    )
    .unwrap();
    let vfs = VfsResource(
        crate::vfs::HdpVfs::new_with_config(&directory.0, "settings.hson", "startup.hks").into(),
    );
    let mut models = crate::ui::UiModels::default();
    models.set_localization(crate::localization::Localization::load(&vfs.0, None, None).unwrap());
    let input = UiInput::capture(
        "settings.ui.hks",
        &ScriptRuntimeState::default(),
        &vfs,
        &UserSettings::default(),
        &models,
        Some(&TextureCatalog::default()),
        Some(&TermCatalog::default()),
        BTreeMap::new(),
        None,
    )
    .unwrap();
    let screen = crate::script::ui::evaluate_ui_project_with_args(
        &input.vfs,
        &input.target,
        input.context,
        &input.textures,
        &input.terms,
        &input.arguments,
    )
    .expect("prepared UI sees declared localization languages");
    let composition = screen.composition.expect("composition");
    assert!(
        !composition.models_changed(&models),
        "prepared UI must not spuriously recompose on localization revision"
    );
}
