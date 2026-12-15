use super::*;
use std::{
    sync::{Arc, mpsc},
    time::Duration,
};
use crate::{storage::UserSettings, script::navigation::{NavigationRequest, NavigationReset}};

#[derive(Resource, Default)]
struct Observed {
    frames: u32,
    logs: Vec<String>,
}

fn pump(
    mut queue: ResMut<PendingScriptCommands>,
    mut runtime: ResMut<ScriptRuntimeState>,
    vfs: Res<VfsResource>,
    settings: Res<UserSettings>,
    mut redraw: crate::redraw::Redraw,
    mut observed: ResMut<Observed>,
) {
    observed.frames += 1;
    let prepared = match queue.navigation_program(&vfs, &runtime, &settings, &mut redraw) {
        NavigationProgram::Waiting => return,
        NavigationProgram::Cancelled => {
            queue.discard_failed_story_commands();
            return;
        }
        NavigationProgram::Ready(result) => Some(result),
        NavigationProgram::NotRequired => None,
    };
    let Some(queued) = queue.dispatch_next() else {
        return;
    };
    let QueuedSceneCommand::Script(ScriptCommand::Runtime(RuntimeCommand::Navigate {
        request,
        program,
    })) = queued.command
    else {
        panic!("navigation fixture command")
    };
    let mut story = prepared.unwrap_or_else(|| crate::script::story::StoryRuntime::prepare_navigation(
        *program.unwrap(), runtime.story(), &request, &settings,
    ).map_err(|error| error.to_string())).unwrap();
    let Some(crate::script::story::StoryRuntimeEvent::Effect(
        crate::script::capabilities::StoryEffect::Log(text),
    )) = story.step().unwrap()
    else {
        panic!("actual compiled script must run its first effect")
    };
    observed.logs.push(text);
    runtime.start_story(story);
}

fn isolated(name: &str) -> bool {
    const CHILD: &str = "HIRAKU_NAVIGATION_SOURCE_CHILD";
    let full = format!("{}::{name}", module_path!().split_once("::").unwrap().1);
    if std::env::var(CHILD).ok().as_deref() == Some(full.as_str()) {
        return true;
    }
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &full, "--nocapture", "--test-threads=1"])
        .env(CHILD, &full)
        .status()
        .unwrap();
    assert!(
        status.success(),
        "isolated navigation source process failed"
    );
    false
}

fn scenario(cancel: bool) {
    struct Directory(std::path::PathBuf);
    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let directory = Directory(
        std::env::temp_dir().join(format!("hiraku-navigation-source-{}", uuid::Uuid::new_v4())),
    );
    std::fs::create_dir(&directory.0).unwrap();
    std::fs::write(directory.0.join("entry.hks"), "log(\"cold script\")").unwrap();
    hiraku_storage::initialize_runtime("navigation-source-fixture", vec![]);
    bevy::tasks::IoTaskPool::get_or_init(|| {
        bevy::tasks::TaskPoolBuilder::new()
            .num_threads(1)
            .thread_name("navigation-test-io".into())
            .build()
    });
    let (completed, completion) = mpsc::channel();
    hiraku_storage::set_runtime_waker(Some(Arc::new(move || {
        if std::thread::current()
            .name()
            .is_some_and(|name| name.starts_with("navigation-test-io"))
        {
            let _ = completed.send(());
        }
    })));
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .init_resource::<PendingScriptCommands>()
        .init_resource::<ScriptRuntimeState>()
        .init_resource::<UserSettings>()
        .init_resource::<Observed>()
        .init_resource::<crate::dependencies::ScriptDependencies>()
        .init_resource::<crate::dependencies::LoadingScreen>()
        .add_message::<bevy::window::RequestRedraw>()
        .insert_resource(VfsResource(crate::vfs::HdpVfs::new(&directory.0).into()))
        .add_systems(Update, (pump, crate::dependencies::loading_screen).chain());
    app.world_mut()
        .resource_mut::<PendingScriptCommands>()
        .enqueue(ScriptCommand::Runtime(RuntimeCommand::Navigate {
            request: NavigationRequest {
                path: "entry.hks".into(),
                kind: NavigationKind::Goto,
                reset: NavigationReset::Session,
                preload: Some(false),
                origin: None,
            },
            program: None,
        }));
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
    assert!(app.world().resource::<Observed>().logs.is_empty());
    let root = app
        .world_mut()
        .query_filtered::<Entity, With<crate::dependencies::LoadingScreenRoot>>()
        .single(app.world())
        .unwrap();
    assert_eq!(app.world().get::<Node>(root).unwrap().width, percent(100));
    assert!(
        app.world()
            .resource::<Messages<bevy::window::RequestRedraw>>()
            .is_empty(),
        "reactive source wait must not busy-redraw"
    );
    if cancel {
        app.world_mut()
            .resource_mut::<ScriptRuntimeState>()
            .cancel_pending_requests()
            .unwrap();
        let program =
            crate::script::story::compile_story_fixture("recovery.hks", "log(\"fresh script\")", &[])
                .unwrap();
        app.world_mut()
            .resource_mut::<PendingScriptCommands>()
            .enqueue_host(ScriptCommand::Runtime(RuntimeCommand::Navigate {
                request: NavigationRequest {
                    path: "recovery.hks".into(),
                    kind: NavigationKind::Goto,
                    reset: NavigationReset::Session,
                    preload: Some(false),
                    origin: None,
                },
                program: Some(Box::new(program)),
            }));
        app.update();
        app.update();
        assert_eq!(app.world().resource::<Observed>().logs, ["fresh script"]);
        release.send(()).unwrap();
        futures_lite::future::block_on(blocker);
    } else {
        release.send(()).unwrap();
        futures_lite::future::block_on(blocker);
        completion.recv_timeout(Duration::from_secs(10)).unwrap();
        app.update();
        assert_eq!(app.world().resource::<Observed>().logs, ["cold script"]);
    }
    assert!(
        !app.world()
            .resource::<PendingScriptCommands>()
            .is_preparing_navigation()
    );
    assert!(
        app.world_mut()
            .query_filtered::<Entity, With<crate::dependencies::LoadingScreenRoot>>()
            .iter(app.world())
            .next()
            .is_none()
    );
    hiraku_storage::set_runtime_waker(None);
}

#[test]
fn cold_program_read_keeps_runner_responsive_and_applies_on_first_completion_wake() {
    if isolated("cold_program_read_keeps_runner_responsive_and_applies_on_first_completion_wake") {
        scenario(false);
    }
}

#[test]
fn cancelled_source_cannot_replace_new_owner_or_block_explicit_host_recovery() {
    if isolated("cancelled_source_cannot_replace_new_owner_or_block_explicit_host_recovery") {
        scenario(true);
    }
}
