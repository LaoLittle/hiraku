use super::*;
use crate::ui::ScreenNode;
use std::{path::PathBuf, sync::atomic::{AtomicU64, Ordering}};
use crate::{glossary::TermCatalog, script::story::{ScriptRequestId, UiCommand}};

fn isolated(name: &str) -> bool {
    const CHILD: &str = "HIRAKU_SCOPED_UI_CHILD";
    if std::env::var(CHILD).ok().as_deref() == Some(name) { return true; }
    let module = module_path!().split_once("::").unwrap().1;
    let name = format!("{module}::{name}");
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &name, "--nocapture", "--test-threads=1"])
        .env(CHILD, name.rsplit("::").next().unwrap()).status().unwrap();
    assert!(status.success(), "isolated scoped UI process failed");
    false
}

fn prepare_ui(mut pending: ResMut<PendingScriptCommands>, mut runtime: ResMut<ScriptRuntimeState>, mut redraw: crate::redraw::Redraw) {
    let _activities = pending.prepare_front_ui(&mut runtime, &mut redraw, |_| false);
}

const PERMANENT_UI: &str = r#"
    import ui.widgets.*
    type Result = Unit
    @ui global fn main(args: .{}) -> UiNode {
        canvas { text("Permanent menu") }
    }
"#;

const TEMPORARY_UI: &str = r#"
    import ui.widgets.*
    type Result = Unit
    @ui global fn main(args: .{}) -> UiNode {
        canvas { text("Temporary menu") }
    }
"#;

struct LiveProject {
    app: App,
    root: PathBuf,
}

impl Drop for LiveProject {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl LiveProject {
    fn new(entry: &str, files: &[(&str, &str)]) -> Self {
        static NEXT_FIXTURE: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "hiraku-ingress-scoped-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("fixture clock")
                .as_nanos(),
            NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed),
        ));
        std::fs::create_dir(&root).expect("isolated project directory");
        let mut fixture = Self { app: App::new(), root };
        for &(path, source) in files {
            let path = fixture.root.join(path);
            std::fs::create_dir_all(path.parent().expect("source parent"))
                .expect("source directory");
            std::fs::write(path, source).expect("synthetic source");
        }
        let vfs = VfsResource(crate::vfs::HdpVfs::new(&fixture.root).into());
        let program = crate::script::story::compile_story_program(&vfs.0, entry)
            .expect("complete synthetic project compiles");
        let mut runtime = ScriptRuntimeState::default();
        runtime.start_story(StoryRuntime::new(program).expect("real story runtime"));
        runtime.current_script = Some(entry.into());
        fixture.app
            .add_plugins(MinimalPlugins)
            .init_resource::<crate::dependencies::ScriptDependencies>()
            .insert_resource(runtime)
            .add_message::<ScriptResponseMessage>()
            .init_resource::<PendingScriptCommands>()
            .insert_resource(vfs)
            .init_resource::<UserSettings>()
            .init_resource::<crate::ui::UiModels>()
            .init_resource::<SceneSharedState>()
            .init_resource::<DialogueHistoryState>()
            .init_resource::<TextureCatalog>()
            .init_resource::<TermCatalog>()
            .add_systems(Update, (poll_story_completions, drive_story_runtime).chain())
            .add_systems(PostUpdate, prepare_ui);
        fixture
    }

    fn runtime(&self) -> &ScriptRuntimeState {
        self.app.world().resource::<ScriptRuntimeState>()
    }

    fn take_screen(&mut self, expected_component: &str, expected_text: &str) -> ScriptRequestId {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while self.app.world().resource::<PendingScriptCommands>().is_preparing() {
            self.app.update();
            assert!(std::time::Instant::now() < deadline, "UI preparation did not settle");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(self.runtime().failure(), None, "live ingress must render the UI");
        assert_eq!(self.runtime().pending_ui_screen.as_deref(), Some(expected_component));
        let mut pending = self.app.world_mut().resource_mut::<PendingScriptCommands>();
        let queued = pending.dispatch_next().expect("rendered modal command");
        let QueuedSceneCommand::Script(ScriptCommand::Ui(UiCommand::ShowScreen { screen, done: Some(request), push: false })) = queued.command else {
            panic!("expected a modal UI command, got {:?}", queued.command);
        };
        assert!(pending.items.is_empty(), "one open produces one modal surface");
        drop(pending);
        assert_eq!(screen.children.len(), 1, "the actual component produces one text node");
        let ScreenNode::Text(text) = &screen.children[0] else {
            panic!("expected the component's rendered text node, got {:?}", screen.children);
        };
        assert_eq!(text.text, expected_text, "inspect evaluated UiNode content, not just path resolution");
        assert_eq!(self.runtime().pending_request(), Some(request));
        request
    }

    fn close_screen(&mut self, request: ScriptRequestId) {
        self.app.world_mut().write_message(ScriptResponseMessage {
            request,
            response: ScriptResponse::UiResult(crate::script::ui::UiPayload::unit()),
        });
        self.app.update();
    }
}

#[test]
fn typed_role_set_and_scope_exit_change_the_live_modal_component() {
    if !isolated("typed_role_set_and_scope_exit_change_the_live_modal_component") { return; }
    let story = r#"
        global var finished = false
        ui.set(.menu, "permanent.ui.hks")
        ui.open(.menu, .{})
        ui.withRole(.menu, "temporary.ui.hks") {
            ui.open(.menu, .{})
            ()
        }
        ui.open(.menu, .{})
        finished = true
    "#;
    let mut fixture = LiveProject::new("main.hks", &[
        ("main.hks", story),
        ("permanent.ui.hks", PERMANENT_UI),
        ("temporary.ui.hks", TEMPORARY_UI),
    ]);

    fixture.app.update();
    assert_eq!(fixture.runtime().ui_registry.get("menu").map(String::as_str), Some("permanent.ui.hks"));
    let first = fixture.take_screen("permanent.ui.hks", "Permanent menu");
    fixture.close_screen(first);

    assert_eq!(fixture.runtime().ui_registry.get("menu").map(String::as_str), Some("temporary.ui.hks"));
    let scoped = fixture.take_screen("temporary.ui.hks", "Temporary menu");
    fixture.close_screen(scoped);

    assert_eq!(fixture.runtime().ui_registry.get("menu").map(String::as_str), Some("permanent.ui.hks"));
    let restored = fixture.take_screen("permanent.ui.hks", "Permanent menu");
    fixture.close_screen(restored);
    assert_eq!(fixture.runtime().failure(), None);
    assert_eq!(fixture.runtime().pending_request(), None);
    assert_eq!(fixture.runtime().story().unwrap().export_global("finished").unwrap(), Some(hiraku_script::Value::Bool(true)));
    assert_eq!(fixture.runtime().ui_registry.get("menu").map(String::as_str), Some("permanent.ui.hks"));
}

#[test]
fn terminal_scope_failure_restores_existing_and_absent_live_bindings() {
    if !isolated("terminal_scope_failure_restores_existing_and_absent_live_bindings") { return; }
    for baseline in [false, true] {
        let setup = if baseline { "ui.set(.menu, \"permanent.ui.hks\")" } else { "" };
        let story = format!(r#"
            {setup}
            ui.withRole(.menu, "temporary.ui.hks") {{
                ui.open(.menu, .{{}})
                panic("scoped menu failed")
            }}
        "#);
        let mut fixture = LiveProject::new("main.hks", &[
            ("main.hks", &story),
            ("permanent.ui.hks", PERMANENT_UI),
            ("temporary.ui.hks", TEMPORARY_UI),
        ]);

        fixture.app.update();
        assert_eq!(fixture.runtime().ui_registry.get("menu").map(String::as_str), Some("temporary.ui.hks"));
        let request = fixture.take_screen("temporary.ui.hks", "Temporary menu");
        fixture.close_screen(request);

        assert!(fixture.runtime().failure().is_some_and(|error| error.contains("scoped menu failed")));
        assert_eq!(
            fixture.runtime().ui_registry.get("menu").map(String::as_str),
            baseline.then_some("permanent.ui.hks"),
            "terminal cleanup must not retain a temporary role or manufacture an absent base binding",
        );
        assert_eq!(fixture.runtime().pending_ui_screen, None);
        assert!(fixture.app.world().resource::<PendingScriptCommands>().items.is_empty());
    }
}

#[test]
fn library_ui_open_renders_the_definition_neighbor_not_the_story_neighbor() {
    if !isolated("library_ui_open_renders_the_definition_neighbor_not_the_story_neighbor") { return; }
    const HELPER_UI: &str = r#"
        import ui.widgets.*
        type Result = Unit
        @ui global fn main(args: .{}) -> UiNode {
            canvas { text("Library neighbor") }
        }
    "#;
    const CALLER_UI: &str = r#"
        import ui.widgets.*
        type Result = Unit
        @ui global fn main(args: .{}) -> UiNode {
            canvas { text("Wrong story neighbor") }
        }
    "#;
    let mut fixture = LiveProject::new("stories/main.hks", &[
        ("stories/main.hks", "import menus.*\nshowMenu()"),
        ("library/menus.hks", r#"
            module menus
            global fn showMenu() -> Unit {
                ui.open("panel.ui.hks", .{})
            }
        "#),
        ("library/panel.ui.hks", HELPER_UI),
        ("stories/panel.ui.hks", CALLER_UI),
    ]);

    fixture.app.update();
    let request = fixture.take_screen("library/panel.ui.hks", "Library neighbor");
    fixture.close_screen(request);
    assert_eq!(fixture.runtime().failure(), None);
    assert_eq!(fixture.runtime().pending_request(), None);
}

#[test]
fn loaded_line_appears_without_input_or_advancing_the_story() {
    if !isolated("loaded_line_appears_without_input_or_advancing_the_story") { return; }
    use crate::scene::{screen_ui, UiFonts, UiStyle};
    use crate::script::story::{ScriptBootstrap, start_story_runtime};
    let mut fixture = LiveProject::new("main.hks", &[
        ("main.hks", "ui.set(.dialogue, \"printer.ui.hks\")\n\"Saved line\"\n\"Next line\""),
        ("printer.ui.hks", r#"import ui.widgets.*
            type Result = Unit
            @ui global fn main(args: .{}) -> UiNode {
                canvas { if dialogue.visible { text(dialogue.text).reveal(dialogue.revealedCharacters) } }
            }"#),
    ]);
    let world = fixture.app.world_mut();
    let mut runtime = world.remove_resource::<ScriptRuntimeState>().unwrap();
    let story = runtime.story_mut().unwrap();
    while !matches!(story.step().unwrap().expect("reach saved dialogue"),
        StoryRuntimeEvent::Wait(crate::script::capabilities::StoryWait::DialogueAdvance)) {}
    let mut save = crate::state::SaveGameData {
        resume_script: "main.hks".into(), vm_snapshot: Some(story.snapshot().unwrap()),
        ui_registry: BTreeMap::from([("dialogue".into(), "printer.ui.hks".into())]),
        ..Default::default()
    };
    save.scene.printer_visible = true;
    save.scene.dialogue = Some(crate::state::DialogueSnapshot { text: "Saved line".into(), ..Default::default() });
    start_story_runtime(world.resource::<VfsResource>(), &mut runtime,
        ScriptBootstrap::take_from_save(&mut save).unwrap(), &UserSettings::default()).unwrap();
    world.resource_mut::<SceneSharedState>().0 = save.scene;
    world.insert_resource(runtime);
    fixture.app.add_plugins(bevy::asset::AssetPlugin::default())
        .init_resource::<crate::scene::DialogueState>()
        .init_resource::<crate::input::HirakuTextFocus>()
        .init_resource::<UiStyle>()
        .insert_resource(UiFonts { regular: Handle::default(), _fonts: vec![] })
        .add_systems(Update, (screen_ui::update_builtin_ui_models, screen_ui::recompose_screen_ui,
            screen_ui::update_ui_reactive_bindings, crate::scene::rich_text::update).chain());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        fixture.app.update();
        assert_eq!(fixture.runtime().failure(), None);
        let world = fixture.app.world_mut();
        let mut pending = world.resource_mut::<PendingScriptCommands>();
        if !pending.is_preparing() && let Some(queued) = pending.dispatch_next() {
            let QueuedSceneCommand::Script(ScriptCommand::Ui(UiCommand::ShowOverlay { name, screen, .. })) = queued.command
                else { panic!("saved UI must be mounted before awaiting input: {:?}", queued.command); };
            assert_eq!(name, screen_ui::printer_visibility::DIALOGUE_OVERLAY);
            assert!(!screen.children.is_empty(), "saved dialogue is visible in the initial composition");
            let mut queue = bevy::ecs::world::CommandQueue::default();
            screen_ui::spawn_screen_ui(&mut Commands::new(&mut queue, world),
                world.resource(), world.resource(), world.resource(), &screen, false);
            queue.apply(world);
            break;
        }
        assert!(std::time::Instant::now() < deadline, "printer preparation timed out");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    fixture.app.update();
    let world = fixture.app.world_mut();
    assert_eq!(world.query::<&TextSpan>().iter(world).map(|span| span.0.as_str()).collect::<String>(), "Saved line");
    assert!(fixture.runtime().story().unwrap().is_waiting_for_host_response());
}
