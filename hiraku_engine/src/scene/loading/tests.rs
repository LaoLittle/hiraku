use super::*;
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

#[derive(Resource, Default)]
struct Frames(u32);

fn tick(mut frames: ResMut<Frames>) {
    frames.0 += 1;
}

fn loading_source(label: &str) -> String {
    format!(
        "import ui.widgets.*\ntype Result = Unit\n@ui global fn main(args: .{{ fraction: Float }}) -> UiNode {{ canvas {{ text({label:?}) }} }}"
    )
}

#[test]
fn cold_loading_ui_does_not_block_frames_and_restarts_after_owner_cancellation() {
    const NAME: &str = "scene::loading::tests::cold_loading_ui_does_not_block_frames_and_restarts_after_owner_cancellation";
    const CHILD: &str = "HIRAKU_LOADING_TEST_CHILD";
    if std::env::var(CHILD).ok().as_deref() != Some(NAME) {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", NAME, "--nocapture", "--test-threads=1"])
            .env(CHILD, NAME)
            .status()
            .unwrap();
        assert!(status.success(), "isolated loading process failed");
        return;
    }
    struct Directory(std::path::PathBuf);
    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let directory =
        Directory(std::env::temp_dir().join(format!("hiraku-loading-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir_all(directory.0.join("ui")).unwrap();
    let source = directory.0.join("ui/loading.ui.hks");
    std::fs::write(&source, loading_source("old owner")).unwrap();
    hiraku_storage::initialize_runtime("loading-fixture", vec![]);
    bevy::tasks::IoTaskPool::get_or_init(|| {
        bevy::tasks::TaskPoolBuilder::new().num_threads(1).build()
    });
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
        .init_resource::<ScriptRuntimeState>()
        .init_resource::<UserSettings>()
        .init_resource::<crate::ui::UiModels>()
        .init_resource::<TextureCatalog>()
        .init_resource::<TermCatalog>()
        .init_resource::<UiStyle>()
        .init_resource::<crate::dependencies::ScriptDependencies>()
        .init_resource::<Frames>()
        .insert_resource(UiFonts {
            regular: Handle::default(),
            _fonts: vec![],
        })
        .insert_resource(VfsResource(
            crate::vfs::HdpVfs::new_with_config(&directory.0, "settings.hson", "startup.hks")
                .into(),
        ))
        .add_systems(Update, (sync, tick).chain());
    app.world_mut()
        .resource_mut::<ScriptRuntimeState>()
        .ui_registry
        .insert("loading".into(), "ui/loading.ui.hks".into());
    app.world_mut()
        .resource_mut::<crate::dependencies::ScriptDependencies>()
        .loading = true;

    // Occupy the actual IO executor: UI admission must still return to the runner.
    let (started, worker_started) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    let blocker = bevy::tasks::IoTaskPool::get().spawn(async move {
        started.send(()).unwrap();
        blocked.recv().unwrap();
    });
    worker_started.recv_timeout(Duration::from_secs(5)).unwrap();
    app.update();
    app.update();
    assert_eq!(app.world().resource::<Frames>().0, 2);
    assert!(
        app.world_mut()
            .query_filtered::<Entity, With<LoadingUi>>()
            .iter(app.world())
            .next()
            .is_none()
    );
    app.world_mut()
        .resource_mut::<ScriptRuntimeState>()
        .cancel_pending_requests()
        .unwrap();
    app.update();
    std::fs::write(&source, loading_source("new owner")).unwrap();
    release.send(()).unwrap();
    futures_lite::future::block_on(blocker);
    futures_lite::future::block_on(hiraku_storage::wait_for_durability()).unwrap();

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        app.update();
        let texts: Vec<_> = app
            .world_mut()
            .query::<&Text>()
            .iter(app.world())
            .map(|text| text.0.clone())
            .collect();
        assert!(!texts.iter().any(|text| text == "old owner"));
        if texts.iter().any(|text| text == "new owner") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "loading UI did not recover: status {:?}, frames {}",
            hiraku_storage::runtime_status(),
            app.world().resource::<Frames>().0
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    let root = app
        .world_mut()
        .query_filtered::<Entity, With<LoadingUi>>()
        .single(app.world())
        .unwrap();
    assert_eq!(
        *app.world().get::<Visibility>(root).unwrap(),
        Visibility::Inherited
    );
    app.world_mut()
        .resource_mut::<crate::dependencies::ScriptDependencies>()
        .loading = false;
    app.update();
    assert!(
        app.world_mut()
            .query::<&Text>()
            .iter(app.world())
            .next()
            .is_none()
    );
    futures_lite::future::block_on(hiraku_storage::wait_for_durability()).unwrap();
}
