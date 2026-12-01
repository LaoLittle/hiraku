use super::*;
use hiraku_hdp::dependencies::{ResourceGraph, ResourceNode};
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

struct Directory(std::path::PathBuf);
impl Directory {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("hiraku-manifest-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        Self(root)
    }
    fn manifest(&self, version: u32, image: bool) {
        let manifest = DependencyManifest {
            version,
            exports: BTreeMap::new(),
            resident: BTreeSet::new(),
            conservative: BTreeMap::new(),
            scripts: BTreeMap::new(),
            image_bytes: if image {
                BTreeMap::from([("lookahead.png".into(), 4)])
            } else {
                BTreeMap::new()
            },
            windows: BTreeMap::from([(
                "scene.hks".into(),
                ResourceGraph {
                    entry: image.then_some(0),
                    functions: BTreeMap::new(),
                    nodes: if image {
                        vec![ResourceNode {
                            span: [0, 7],
                            images: BTreeSet::from(["lookahead.png".into()]),
                            next: vec![],
                            calls: BTreeSet::new(),
                        }]
                    } else {
                        vec![]
                    },
                },
            )]),
        };
        let path = self.0.join(DEPENDENCY_MANIFEST);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, hiraku_script::bhson::to_vec(&manifest).unwrap()).unwrap();
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn isolated(name: &str) -> bool {
    const CHILD: &str = "HIRAKU_MANIFEST_TEST_CHILD";
    let name = format!("{}::{name}", module_path!().split_once("::").unwrap().1);
    if std::env::var(CHILD).ok().as_deref() == Some(name.as_str()) {
        return true;
    }
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &name, "--nocapture", "--test-threads=1"])
        .env(CHILD, &name)
        .status()
        .unwrap();
    assert!(status.success(), "isolated manifest process failed");
    false
}

fn pool() -> mpsc::Receiver<()> {
    hiraku_storage::initialize_runtime("manifest-fixture", vec![]);
    bevy::tasks::IoTaskPool::get_or_init(|| {
        bevy::tasks::TaskPoolBuilder::new()
            .num_threads(1)
            .thread_name("manifest-test-io".into())
            .build()
    });
    let (completed, completion) = mpsc::channel();
    hiraku_storage::set_runtime_waker(Some(Arc::new(move || {
        if std::thread::current()
            .name()
            .is_some_and(|name| name.starts_with("manifest-test-io"))
        {
            let _ = completed.send(());
        }
    })));
    completion
}

fn app(directory: &Directory) -> App {
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        bevy::asset::AssetPlugin {
            file_path: directory.0.to_str().unwrap().into(),
            ..default()
        },
        bevy::image::ImagePlugin::default(),
    ))
    .init_resource::<ScriptDependencies>()
    .init_resource::<LoadingScreen>()
    .insert_resource(crate::vfs::VfsResource(HdpVfs::new(&directory.0).into()))
    .add_message::<bevy::window::RequestRedraw>()
    .register_asset_loader(bevy::image::ImageLoader::new(
        bevy::image::CompressedImageFormats::NONE,
    ));
    app
}

#[derive(Resource, Default)]
struct Observed {
    frames: u32,
    result: Option<Result<(), String>>,
}
fn prepare(
    mut state: ResMut<ScriptDependencies>,
    vfs: Res<crate::vfs::VfsResource>,
    assets: Res<AssetServer>,
    mut observed: ResMut<Observed>,
) {
    observed.frames += 1;
    if observed.result.is_some() {
        return;
    }
    match state.prepare(&vfs.0, &assets, "scene.hks") {
        Ok(false) => {}
        Ok(true) => observed.result = Some(Ok(())),
        Err(error) => {
            state.loading = false;
            observed.result = Some(Err(error));
        }
    }
}

#[test]
fn mandatory_manifest_read_keeps_frames_responsive_and_explicit_repair_can_retry() {
    if !isolated("mandatory_manifest_read_keeps_frames_responsive_and_explicit_repair_can_retry") {
        return;
    }
    let directory = Directory::new();
    directory.manifest(DEPENDENCY_VERSION + 1, false);
    let completion = pool();
    let mut app = app(&directory);
    app.init_resource::<Observed>()
        .add_systems(Update, (prepare, loading_screen).chain());
    let (started, worker_started) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    let blocker = bevy::tasks::IoTaskPool::get().spawn(async move {
        started.send(()).unwrap();
        blocked.recv().unwrap();
    });
    worker_started.recv_timeout(Duration::from_secs(5)).unwrap();
    app.update();
    app.update();
    assert_eq!(app.world().resource::<Observed>().frames, 2);
    assert!(app.world().resource::<Observed>().result.is_none());
    assert!(
        app.world_mut()
            .query_filtered::<Entity, With<LoadingScreenRoot>>()
            .single(app.world())
            .is_ok()
    );
    assert!(
        app.world()
            .resource::<Messages<bevy::window::RequestRedraw>>()
            .is_empty(),
        "metadata IO must not busy-redraw a reactive host"
    );
    release.send(()).unwrap();
    futures_lite::future::block_on(blocker);
    completion.recv_timeout(Duration::from_secs(10)).unwrap();
    app.update();
    assert!(matches!(
        app.world().resource::<Observed>().result,
        Some(Err(_))
    ));
    assert!(
        !app.world()
            .resource::<ScriptDependencies>()
            .manifests
            .contains_key("")
    );
    directory.manifest(DEPENDENCY_VERSION, false);
    app.world_mut().resource_mut::<Observed>().result = None;
    app.update();
    completion.recv_timeout(Duration::from_secs(10)).unwrap();
    app.update();
    assert!(matches!(
        app.world().resource::<Observed>().result,
        Some(Ok(()))
    ));
    assert!(
        app.world_mut()
            .query_filtered::<Entity, With<LoadingScreenRoot>>()
            .iter(app.world())
            .next()
            .is_none()
    );
    hiraku_storage::set_runtime_waker(None);
}

#[test]
fn speculative_manifest_completion_updates_a_stationary_dialogue_and_loads_its_image() {
    if !isolated(
        "speculative_manifest_completion_updates_a_stationary_dialogue_and_loads_its_image",
    ) {
        return;
    }
    let directory = Directory::new();
    directory.manifest(DEPENDENCY_VERSION, true);
    // Package-wide metadata exceeds the generic single-document value quota.
    // Reading it must still reach the actual CPU image preload consumer.
    let path = directory.0.join(DEPENDENCY_MANIFEST);
    let mut manifest: DependencyManifest =
        hiraku_script::bhson::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    manifest.windows.get_mut("scene.hks").unwrap().nodes.extend(
        (1..100_000).map(|index| ResourceNode {
            span: [index * 8, index * 8 + 7],
            images: BTreeSet::new(),
            next: vec![],
            calls: BTreeSet::new(),
        }),
    );
    let encoded = hiraku_script::bhson::to_vec_with_limits(
        &manifest,
        hiraku_script::bhson::Limits {
            max_bytes: hiraku_hdp::dependencies::DEPENDENCY_MAX_BYTES,
            max_values: hiraku_hdp::dependencies::DEPENDENCY_MAX_VALUES,
            max_depth: hiraku_hdp::dependencies::DEPENDENCY_MAX_DEPTH,
        },
    ).unwrap();
    std::fs::write(path, encoded).unwrap();
    drop(manifest);
    image::RgbaImage::from_pixel(1, 1, image::Rgba([23, 42, 77, 255]))
        .save(directory.0.join("lookahead.png"))
        .unwrap();
    let completion = pool();
    let mut app = app(&directory);
    let code = crate::script::story::compile_story_bytecode("scene.hks", "\"first\"\n\"second\"").unwrap();
    let mut story = crate::script::story::StoryRuntime::new(code).unwrap();
    let mut waiting = false;
    for _ in 0..30 {
        if matches!(
            story.step().unwrap(),
            Some(crate::script::story::StoryRuntimeEvent::Wait(_))
        ) {
            waiting = true;
            break;
        }
    }
    assert!(waiting, "fixture must reach its dialogue boundary");
    let before = story.snapshot().unwrap();
    let mut runtime = crate::script::story::ScriptRuntimeState::default();
    runtime.start_story(story);
    app.insert_resource(runtime)
        .add_systems(Update, update_resource_window);
    app.update();
    assert!(
        !app.world().resource::<ScriptDependencies>().loading,
        "speculative metadata must not block the active dialogue"
    );
    completion.recv_timeout(Duration::from_secs(10)).unwrap();
    app.update();
    assert!(
        app.world()
            .resource::<ScriptDependencies>()
            .protects("lookahead.png")
    );
    assert_eq!(
        app.world()
            .resource::<crate::script::story::ScriptRuntimeState>()
            .story()
            .unwrap()
            .snapshot()
            .unwrap(),
        before
    );
    let image = app.world().resource::<ScriptDependencies>().handles["lookahead.png"]
        .clone()
        .typed::<Image>();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        app.update();
        if let Some(image) = app.world().resource::<Assets<Image>>().get(&image) {
            assert_eq!(image.data.as_deref(), Some([23, 42, 77, 255].as_slice()));
            break;
        }
        if let Some(LoadState::Failed(error)) = app
            .world()
            .resource::<AssetServer>()
            .get_load_state(image.id())
        {
            panic!("prefetched image failed CPU loading: {error}");
        }
        assert!(
            Instant::now() < deadline,
            "prefetched image did not finish CPU loading"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    hiraku_storage::set_runtime_waker(None);
}

#[test]
fn mandatory_navigation_retargets_the_entry_image_when_returning_through_a_call_stack() {
    if !isolated("mandatory_navigation_retargets_the_entry_image_when_returning_through_a_call_stack") {
        return;
    }
    let directory = Directory::new();
    directory.manifest(DEPENDENCY_VERSION, true);
    let path = directory.0.join(DEPENDENCY_MANIFEST);
    let mut manifest: DependencyManifest =
        hiraku_script::bhson::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let mut second = manifest.windows["scene.hks"].clone();
    second.nodes[0].images = BTreeSet::from(["second.png".into()]);
    manifest.windows.insert("second.hks".into(), second);
    manifest.image_bytes.insert("second.png".into(), 4);
    std::fs::write(path, hiraku_script::bhson::to_vec(&manifest).unwrap()).unwrap();
    for (name, pixel) in [("lookahead.png", [23, 42, 77, 255]), ("second.png", [91, 12, 33, 255])] {
        image::RgbaImage::from_pixel(1, 1, image::Rgba(pixel))
            .save(directory.0.join(name)).unwrap();
    }
    let _completion = pool();
    let mut app = app(&directory);
    let vfs = app.world().resource::<crate::vfs::VfsResource>().0.clone();
    let assets = app.world().resource::<AssetServer>().clone();
    for (target, image, pixel) in [
        ("scene.hks", "lookahead.png", [23, 42, 77, 255]),
        ("second.hks", "second.png", [91, 12, 33, 255]),
        ("scene.hks", "lookahead.png", [23, 42, 77, 255]),
    ] {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            app.update();
            if app.world_mut().resource_mut::<ScriptDependencies>()
                .prepare(&vfs, &assets, target).unwrap()
            {
                let image = app.world().resource::<ScriptDependencies>().handles[image]
                    .clone().typed::<Image>();
                assert_eq!(app.world().resource::<Assets<Image>>().get(&image).unwrap()
                    .data.as_deref(), Some(pixel.as_slice()), "wrong target {target}");
                break;
            }
            assert!(Instant::now() < deadline, "entry window for {target} never became ready");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    hiraku_storage::set_runtime_waker(None);
}
