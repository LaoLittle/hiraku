use super::*;
use hiraku_hdp::dependencies::{ResourceGraph, ResourceNode};

fn node(start: usize, image: &str, next: &[usize]) -> ResourceNode {
    ResourceNode {
        span: [start, start + 10],
        images: BTreeSet::from([image.into()]),
        next: next.to_vec(),
        calls: BTreeSet::new(),
    }
}
fn manifest() -> DependencyManifest {
    DependencyManifest {
        version: DEPENDENCY_VERSION,
        image_bytes: BTreeMap::from([("alice.png".into(), 16), ("bob.png".into(), 16)]),
        exports: BTreeMap::new(),
        resident: BTreeSet::from(["ui.png".into()]),
        conservative: BTreeMap::new(),
        scripts: BTreeMap::new(),
        windows: BTreeMap::from([(
            "scene.hks".into(),
            ResourceGraph {
                entry: Some(0),
                functions: BTreeMap::new(),
                nodes: vec![node(0, "alice.png", &[1]), node(10, "bob.png", &[])],
            },
        )]),
    }
}

#[test]
fn prefetch_uses_cpu_assets_for_loose_parts_and_render_assets_for_atlases() {
    use crate::scene::character_composite::source::AtlasSource;
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
        .init_asset::<Image>()
        .init_asset::<AtlasSource>();
    let assets = app.world().resource::<AssetServer>();
    let mut state = ScriptDependencies {
        lookahead_steps: 1,
        ..default()
    };
    state.set_cpu_sources(BTreeSet::from(["alice.png".into()]));
    state.manifests.insert(String::new(), Some(LoadedManifest::new(manifest())));
    state.move_window(BTreeSet::from([("scene.hks".into(), 0)]), assets);
    let demand = assets.load::<AtlasSource>("alice.png");
    assert_eq!(state.handles["alice.png"].id(), demand.id().untyped());
    assert_eq!(
        state.handles["bob.png"].id().type_id(),
        std::any::TypeId::of::<Image>()
    );
}

#[test]
fn changing_the_ceiling_rebalances_current_and_historical_prefetch() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
        .init_asset::<Image>();
    let assets = app.world().resource::<AssetServer>();
    let mut state = ScriptDependencies {
        preload_budget_bytes: 32,
        lookahead_steps: 0,
        retain_steps: 1,
        ..default()
    };
    // Supply a known headroom independent of the machine running this test.
    state.budget.limit(32, bevy::platform::time::Instant::now(), || Some(256));
    state.manifests.insert(String::new(), Some(LoadedManifest::new(manifest())));
    let frontier = |node| BTreeSet::from([("scene.hks".to_owned(), node)]);
    state.move_window(frontier(0), assets);
    state.move_window(frontier(1), assets);
    assert!(state.protects("alice.png") && state.protects("bob.png"));
    state.preload_budget_bytes = 0;
    state.move_window(frontier(0), assets);
    assert_eq!(state.retained_images(), 0);
    state.preload_budget_bytes = 16;
    state.move_window(frontier(1), assets);
    assert_eq!(state.retained_images(), 1);
    assert!(state.protects("bob.png"));
}

#[test]
fn innermost_source_span_selects_the_branch_not_its_parent() {
    let mut graph = ResourceGraph::default();
    graph.nodes = vec![node(0, "parent.png", &[]), node(2, "child.png", &[])];
    graph.nodes[0].span = [0, 50];
    assert_eq!(window::locate(&graph, 3), Some(1));
    assert_eq!(window::locate(&graph, 49), Some(0));
    assert_eq!(window::locate(&graph, 50), None);
}

#[test]
fn navigation_does_not_wait_for_retained_background_prefetch() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
        .init_asset::<Image>();
    let assets = app.world().resource::<AssetServer>();
    let mut manifest = manifest();
    manifest
        .windows
        .insert("common.hks".into(), ResourceGraph::default());
    let mut state = ScriptDependencies::default();
    state.manifests.insert(String::new(), Some(LoadedManifest::new(manifest)));
    state.move_window(BTreeSet::from([("scene.hks".into(), 0)]), assets);
    assert!(!state.handles.is_empty());
    let vfs = Arc::new(HdpVfs::new("unused-fixture-root"));
    assert!(
        state
            .prepare(&vfs, assets, "common.hks")
            .expect("helper entry")
    );
    assert!(!state.loading);
    assert!(
        !state.handles.is_empty(),
        "retain earlier speculative loads without waiting on them"
    );
}

#[test]
fn real_vm_waits_and_restores_report_the_current_source_statement() {
    use crate::script::{story::{StoryRuntime, StoryRuntimeEvent, compile_story_bytecode}};
    let source = "\"first\"\n\"second\"";
    let code = compile_story_bytecode("scene.hks", source).expect("compile fixture");
    let mut runtime = StoryRuntime::new(code.clone()).expect("runtime");
    fn wait(runtime: &mut StoryRuntime) {
        for _ in 0..30 {
            if matches!(
                runtime.step().expect("step"),
                Some(StoryRuntimeEvent::Wait(_))
            ) {
                return;
            }
        }
        panic!("dialogue did not wait");
    }
    wait(&mut runtime);
    assert!(
        runtime
            .resource_positions()
            .contains(&("scene.hks".into(), 0)),
        "positions: {:?}",
        runtime.resource_positions()
    );
    let snapshot = runtime.snapshot().expect("wait boundary");
    let mut restored = StoryRuntime::restore(code, snapshot).expect("restore");
    assert_eq!(runtime.resource_positions(), restored.resource_positions());
    restored
        .resume(hiraku_script::Value::Unit)
        .expect("next dialogue");
    wait(&mut restored);
    assert!(
        restored
            .resource_positions()
            .contains(&("scene.hks".into(), 8))
    );
}

#[test]
fn stage_preserving_navigation_loading_screen_blocks_input_without_black_flash() {
    use crate::script::{
        navigation::{NavigationKind, NavigationRequest, NavigationReset},
        story::{RuntimeCommand, ScriptCommand},
    };
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .init_resource::<ScriptDependencies>()
        .init_resource::<LoadingScreen>()
        .init_resource::<crate::scene::PendingScriptCommands>()
        .add_message::<bevy::window::RequestRedraw>()
        .add_systems(Update, loading_screen);

    // Seamless stage-preserving goto (`reset: NavigationReset::None`) preloading assets.
    app.world_mut()
        .resource_mut::<crate::scene::PendingScriptCommands>()
        .enqueue(ScriptCommand::Runtime(RuntimeCommand::Navigate {
            request: NavigationRequest {
                path: "next.hks".into(),
                kind: NavigationKind::Goto,
                reset: NavigationReset::None,
                preload: Some(true),
                origin: None,
            },
            program: None,
        }));
    app.world_mut().resource_mut::<ScriptDependencies>().loading = true;
    app.update();

    let bg = app
        .world_mut()
        .query_filtered::<&BackgroundColor, With<LoadingScreenRoot>>()
        .single(app.world())
        .expect("input-blocking loading root must exist");
    assert_eq!(
        bg.0,
        Color::NONE,
        "stage-preserving navigation must not paint a solid black flash over the live stage"
    );

    // Even when waiting on manifest probe, root must remain transparent.
    app.world_mut()
        .resource_mut::<crate::scene::PendingScriptCommands>()
        .clear();
    app.world_mut()
        .resource_mut::<ScriptDependencies>()
        .waiting_manifest = true;
    app.update();
    let bg = app
        .world_mut()
        .query_filtered::<&BackgroundColor, With<LoadingScreenRoot>>()
        .single(app.world())
        .expect("loading root remains active during manifest probe");
    assert_eq!(bg.0, Color::NONE);

    // Clearing loading despawns the root.
    app.world_mut().resource_mut::<ScriptDependencies>().loading = false;
    app.world_mut()
        .resource_mut::<ScriptDependencies>()
        .waiting_manifest = false;
    app.update();
    assert!(
        app.world_mut()
            .query_filtered::<Entity, With<LoadingScreenRoot>>()
            .iter(app.world())
            .next()
            .is_none()
    );
}

#[test]
fn hyphenated_hdp_scripts_resolve_in_prepare_move_window_and_lookahead() {
    use crate::script::navigation::{NavigationRequest, resolve_navigation_path};
    use hiraku_script::runtime::{BuiltinCall, BuiltinId, CallArgument, Value};

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
        .init_asset::<Image>();
    let assets = app.world().resource::<AssetServer>();

    let manifest = DependencyManifest {
        version: DEPENDENCY_VERSION,
        image_bytes: BTreeMap::from([
            ("bg/scn001-entry.png".into(), 16),
            ("bg/scn001-next.png".into(), 16),
            ("bg/unlock-ch01.png".into(), 16),
        ]),
        exports: BTreeMap::new(),
        resident: BTreeSet::new(),
        conservative: BTreeMap::new(),
        scripts: BTreeMap::new(),
        windows: BTreeMap::from([
            (
                "scripts/scn001-end.hks".into(),
                ResourceGraph {
                    entry: Some(0),
                    functions: BTreeMap::new(),
                    nodes: vec![
                        node(0, "bg/scn001-entry.png", &[1]),
                        node(10, "bg/scn001-next.png", &[]),
                    ],
                },
            ),
            (
                "scripts/common/unlock-book-ch01.hks".into(),
                ResourceGraph {
                    entry: Some(0),
                    functions: BTreeMap::new(),
                    nodes: vec![node(0, "bg/unlock-ch01.png", &[])],
                },
            ),
        ]),
    };

    let mut state = ScriptDependencies {
        preload_budget_bytes: 1024,
        lookahead_steps: 4,
        ..default()
    };
    state
        .budget
        .limit(1024, bevy::platform::time::Instant::now(), || Some(4096));
    state
        .manifests
        .insert("hdp://main.hdp/".into(), Some(LoadedManifest::new(manifest)));

    let vfs = Arc::new(HdpVfs::new("unused-hyphen-fixture-root"));

    // Simulate `story.goto(@scripts.scn001_end)` originating from inside `main.hdp`.
    let goto_call = BuiltinCall {
        builtin: BuiltinId(0),
        receiver: None,
        arguments: vec![CallArgument {
            label: None,
            value: Value::Module("scripts.scn001_end".into()),
        }],
    };
    let request = NavigationRequest::from_goto_call(&goto_call).expect("goto request");
    assert_eq!(request.path, "scripts/scn001_end.hks");
    let resolved = resolve_navigation_path(&vfs, Some("hdp://main.hdp/startup.hks"), &request.path);
    assert_eq!(resolved, "hdp://main.hdp/scripts/scn001_end.hks");

    // `prepare` must resolve the hyphenated manifest key and populate BOTH entry and lookahead images.
    let _ready = state
        .prepare(&vfs, assets, &resolved)
        .expect("prepare must resolve hyphenated script in dependency manifest");
    assert!(
        state.protects("hdp://main.hdp/bg/scn001-entry.png"),
        "entry image should be admitted into preload window"
    );
    assert!(
        state.protects("hdp://main.hdp/bg/scn001-next.png"),
        "lookahead image from window::collect should be admitted into preload window"
    );

    // Direct `move_window` with an underscore path must also resolve via `LoadedManifest`.
    state.move_window(
        BTreeSet::from([("hdp://main.hdp/scripts/common/unlock_book_ch01.hks".into(), 0)]),
        assets,
    );
    assert!(
        state.protects("hdp://main.hdp/bg/unlock-ch01.png"),
        "move_window must resolve hyphenated script key for lookahead"
    );
}
