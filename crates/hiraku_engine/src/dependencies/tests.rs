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
    state.manifests.insert(String::new(), Some(manifest()));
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
    state.manifests.insert(String::new(), Some(manifest()));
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
    state.manifests.insert(String::new(), Some(manifest));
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
