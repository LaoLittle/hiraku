#[test]
fn keyframe_images_overlay_instead_of_participating_in_flex_layout() {
    use super::*;
    for (x, y, width, height) in [(0.0, 0.0, 2560.0, 1440.0), (440.0, 240.0, 1380.0, 730.0)] {
        let mut node = Node::default();
        apply_screen_layout(
            &mut node,
            &ScreenLayout {
                keyframes: vec![crate::ui::UiKeyframe::Rect(0.0, x, y, width, height, 1.0)],
                ..default()
            },
        );
        assert_eq!(node.position_type, PositionType::Absolute);
        assert_eq!(node.flex_shrink, 0.0);
        assert_eq!(node.left, px(x as f32));
        assert_eq!(node.top, px(y as f32));
        assert_eq!(node.width, px(width as f32));
        assert_eq!(node.height, px(height as f32));
    }
}

use std::time::Duration;



use super::*;
use crate::{
    script::ui::{UiContext, evaluate_ui_component_named_with_args},
    state::StoredValue,
};
use std::collections::HashMap;

#[test]
fn closing_modal_restores_parent_entity_and_its_story_wait() {
    let mut world = World::new();
    let title = world.spawn_empty().id();
    let phone = world.spawn_empty().id();
    let settings = world.spawn_empty().id();
    let request = ScriptRequestId(42);
    let mut state = ScreenUiState {
        active_root: Some(settings),
        stack: vec![(title, Some(request)), (phone, None)],
        ..default()
    };
    let overlays = OverlayUiState {
        roots: HashMap::from([("dialogue".into(), title)]),
        ..default()
    };
    assert!(state.accepts_input(settings, &overlays));
    assert!(!state.accepts_input(phone, &overlays));
    assert!(!state.accepts_input(title, &overlays));
    close_screen_ui(&mut world.commands(), &mut state);
    world.flush();
    assert!(world.get_entity(settings).is_err());
    assert!(world.get_entity(phone).is_ok());
    assert_eq!(state.active_root, Some(phone));
    assert_eq!(state.waiting, None);
    assert_eq!(
        world.get::<GlobalZIndex>(phone).expect("active layer").0,
        SCREEN_MODAL_ACTIVE_Z + SCREEN_MODAL_STRIDE
    );

    close_screen_ui(&mut world.commands(), &mut state);
    world.flush();
    assert!(world.get_entity(phone).is_err());
    assert_eq!(state.active_root, Some(title));
    assert_eq!(state.waiting, Some(request));
    assert!(state.stack.is_empty());

    clear_screen_ui(&mut world.commands(), &mut state);
    world.flush();
    assert!(world.get_entity(title).is_err());
    assert_eq!(state.waiting, None);
}

#[test]
fn initially_empty_screen_recomposes_when_host_model_changes() {
    let model = |visible| {
        StoredValue::Map(BTreeMap::from([(
            "visible".into(),
            StoredValue::Bool(visible),
        )]))
    };
    let screen = evaluate_ui_component_named_with_args(
        "memory://dialogue.hks",
        "canvas { if dialogue.visible { text(\"Alice\") } }",
        UiContext::new(BTreeMap::from([("dialogue".into(), model(false))])),
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[StoredValue::Map(BTreeMap::new())],
    )
    .expect("empty UI is valid");
    assert!(screen.children.is_empty());
    let renderer = screen.composition.expect("composition");
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
        .init_resource::<TextureCatalog>()
        .init_resource::<TermCatalog>()
        .init_resource::<UiStyle>()
        .init_resource::<UiModels>()
        .init_resource::<crate::input::HirakuTextFocus>()
        .insert_resource(UiFonts {
            regular: Handle::default(),
            _fonts: vec![],
        })
        .add_systems(Update, recompose_screen_ui);
    let root = app
        .world_mut()
        .spawn((
            Node::default(),
            crate::scene::widgets::UiLocalState(renderer.globals.clone()),
            ScreenComposition {
                rendered: renderer.globals.clone(),
                renderer,
            },
        ))
        .id();
    for visible in [true, false, true] {
        app.world_mut()
            .resource_mut::<UiModels>()
            .set("dialogue", model(visible));
        app.update();
        let mut text = app.world_mut().query::<&Text>();
        assert_eq!(
            text.iter(app.world())
                .map(|text| text.0.as_str())
                .collect::<Vec<_>>(),
            if visible { vec!["Alice"] } else { vec![] },
        );
    }
    let child = app.world().get::<Children>(root).expect("visible children")[0];
    app.update();
    assert_eq!(
        app.world().get::<Children>(root).expect("stable children")[0],
        child
    );

    // Recomposition before the first layout must keep InitialScrollAnchor instead of
    // copying an unanchored (0, 0) ScrollPosition; after anchor removal, preserve scroll.
    let mut world = World::new();
    let scroll_root = world.spawn_empty().id();
    let old_anchored = world
        .spawn((
            ScreenUiScrollable { speed: 80.0 },
            crate::ui::InitialScrollAnchor(crate::ui::ScrollAnchor::Bottom),
            ScrollPosition::default(),
        ))
        .id();
    world.entity_mut(scroll_root).add_child(old_anchored);
    let next_anchored = world
        .spawn((
            ScreenUiScrollable { speed: 80.0 },
            crate::ui::InitialScrollAnchor(crate::ui::ScrollAnchor::Bottom),
            ScrollPosition::default(),
        ))
        .id();
    preserve_scroll_positions(&mut world, scroll_root, &[next_anchored]);
    assert!(
        world
            .get::<crate::ui::InitialScrollAnchor>(next_anchored)
            .is_some(),
        "unapplied InitialScrollAnchor must survive recomposition"
    );

    world
        .entity_mut(old_anchored)
        .remove::<crate::ui::InitialScrollAnchor>()
        .insert(ScrollPosition(Vec2::new(0.0, 240.0)));
    let next_scrolled = world
        .spawn((
            ScreenUiScrollable { speed: 80.0 },
            crate::ui::InitialScrollAnchor(crate::ui::ScrollAnchor::Bottom),
            ScrollPosition::default(),
        ))
        .id();
    preserve_scroll_positions(&mut world, scroll_root, &[next_scrolled]);
    assert!(
        world
            .get::<crate::ui::InitialScrollAnchor>(next_scrolled)
            .is_none()
    );
    assert_eq!(
        world.get::<ScrollPosition>(next_scrolled).unwrap().0,
        Vec2::new(0.0, 240.0)
    );
}

#[test]
fn looping_ui_audio_dies_with_its_owner_not_other_sounds() {
    let mut app = App::new();
    app.add_systems(Update, cleanup_ui_sounds);
    let root = app.world_mut().spawn(ScreenUiRoot).id();
    let sound = app.world_mut().spawn(UiSoundOwner(root)).id();
    let unrelated = app.world_mut().spawn_empty().id();
    app.update();
    assert!(app.world().entities().contains(sound));
    app.world_mut().despawn(root);
    app.update();
    assert!(!app.world().entities().contains(sound));
    assert!(app.world().entities().contains(unrelated));
}

#[test]
fn timed_overlay_operation_completes_only_after_its_root_is_removed() {
    let mut app = App::new();
    app.init_resource::<Time>()
        .init_resource::<OverlayUiState>()
        .add_message::<ScriptResponseMessage>()
        .add_message::<bevy::window::RequestRedraw>()
        .add_systems(Update, expire_overlays);
    let root = app
        .world_mut()
        .spawn((
            ScreenUiRoot,
            OverlayLifetime(Timer::new(Duration::from_nanos(1), TimerMode::Once)),
        ))
        .id();
    let done = crate::script::story::ScriptRequestId(2);
    app.world_mut().spawn(OverlayOperationWait {
        root: Some(root),
        done,
        until_removed: true,
    });
    app.world_mut()
        .resource_mut::<Time>()
        .advance_by(Duration::ZERO);
    app.update();
    assert!(app.world().get_entity(root).is_ok());
    assert!(
        app.world()
            .resource::<Messages<ScriptResponseMessage>>()
            .is_empty()
    );
    app.world_mut()
        .resource_mut::<Time>()
        .advance_by(Duration::from_nanos(1));
    app.update();
    assert!(app.world().get_entity(root).is_err());
    app.update();
    let responses: Vec<_> = app
        .world_mut()
        .resource_mut::<Messages<ScriptResponseMessage>>()
        .drain()
        .collect();
    assert_eq!(responses.len(), 1);
    assert_eq!(responses[0].request, done);
}

#[test]
fn reactive_opacity_updates_in_place_without_structural_recomposition() {
    let screen = evaluate_ui_component_named_with_args(
        "memory://opacity.hks",
        "global var alpha: Float = 0.25\ncanvas { text(\"Hello\").opacity(alpha) }",
        UiContext::default(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[StoredValue::Map(BTreeMap::new())],
    )
    .expect("reactive opacity UI is valid");
    let composition = screen.composition.as_ref().expect("composition");
    assert!(
        !composition
            .document
            .plan
            .structural_globals
            .iter()
            .any(|g| g.ends_with("alpha")),
        "reactive opacity must not make `alpha` a structural global: {:?}",
        composition.document.plan.structural_globals
    );

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
        .init_resource::<UiStyle>()
        .init_resource::<UiModels>()
        .insert_resource(UiFonts {
            regular: Handle::default(),
            _fonts: vec![],
        })
        .add_message::<bevy::window::RequestRedraw>()
        .add_systems(Update, update_ui_reactive_bindings);

    let spawned = {
        let world = app.world_mut();
        let asset_server = world.resource::<AssetServer>().clone();
        let ui_fonts = world.resource::<UiFonts>().clone();
        let ui_style = world.resource::<UiStyle>().clone();
        let mut commands = world.commands();
        let spawned = spawn_screen_ui(
            &mut commands,
            &asset_server,
            &ui_fonts,
            &ui_style,
            &screen,
            false,
        );
        world.flush();
        spawned
    };

    let (text_entity, initial_opacity) = {
        let mut q = app
            .world_mut()
            .query::<(Entity, &crate::scene::ui_keyframes::Opacity, &crate::ui::UiReactiveOpacityBinding)>();
        let (entity, opacity, _) = q.single(app.world()).expect("reactive opacity entity");
        (entity, opacity.0)
    };
    assert!((initial_opacity - 0.25).abs() < 1e-4);

    // Mutate local state directly (as `.onUpdate` does) and verify Opacity updates in place.
    {
        let mut local = app
            .world_mut()
            .get_mut::<crate::scene::widgets::UiLocalState>(spawned.root)
            .expect("local state");
        let key = local
            .0
            .keys()
            .find(|k| k.ends_with("alpha"))
            .cloned()
            .expect("alpha global");
        local.0.insert(key, hiraku_script::Value::Number(0.8));
    }
    app.update();
    let updated = app
        .world()
        .get::<crate::scene::ui_keyframes::Opacity>(text_entity)
        .expect("opacity component")
        .0;
    assert!((updated - 0.8).abs() < 1e-4, "expected 0.8, got {updated}");
}

#[test]
fn ui_visuals_finish_emits_choice_response_when_choice_index_is_set() {
    let mut app = App::new();
    app.init_resource::<ScreenUiState>()
        .add_message::<ScriptResponseMessage>();
    let root = app.world_mut().spawn(ScreenUiRoot).id();
    let request = ScriptRequestId(77);
    app.world_mut().resource_mut::<ScreenUiState>().active_root = Some(root);
    app.world_mut().resource_mut::<ScreenUiState>().waiting = Some(request);

    let payload = crate::script::ui::UiPayload::plain(&hiraku_script::Value::Int(1)).expect("payload");
    let mut system_state: bevy::ecs::system::SystemState<(
        Commands,
        ResMut<ScreenUiState>,
        MessageWriter<ScriptResponseMessage>,
    )> = bevy::ecs::system::SystemState::new(app.world_mut());
    {
        let (mut commands, mut screen, mut responses) = system_state.get_mut(app.world_mut()).unwrap();
        crate::scene::ui_visuals::finish(&mut commands, &mut screen, &mut responses, payload, true, Some(1));
    }
    system_state.apply(app.world_mut());

    let responses: Vec<_> = app
        .world_mut()
        .resource_mut::<Messages<ScriptResponseMessage>>()
        .drain()
        .collect();
    assert_eq!(responses.len(), 1);
    assert_eq!(responses[0].request, request);
    assert!(matches!(
        &responses[0].response,
        ScriptResponse::Choice(StoredValue::Int(1))
    ));
}

fn test_panel_texture_catalog() -> TextureCatalog {
    use hiraku_hdp::{Archive, PackOptions, PackageBuilder};
    use std::{path::PathBuf, sync::Arc};
    let mut package = PackageBuilder::new();
    package
        .add_file("settings.hson", br#".{ texturesDir: "textures" }"#)
        .expect("settings fixture");
    package
        .add_file(
            "textures/panel.texture.hson",
            br#".{ name: "panel", image: "panel.png", regions: .{} }"#,
        )
        .expect("texture descriptor");
    let bytes = package
        .build(PackOptions::default())
        .expect("fixture package");
    let archive =
        Archive::from_bytes(Arc::<[u8]>::from(bytes.volumes[0].clone())).expect("fixture archive");
    let store = crate::vfs::HdpArchiveStore::default();
    store
        .publish(Arc::new(archive), PathBuf::from("ui_shader_test.hdp"))
        .expect("publish fixture");
    let vfs = crate::vfs::HdpVfs::new_with_config_and_store(
        "unused",
        "hdp://ui_shader_test.hdp/settings.hson",
        "startup.hks",
        store,
    );
    crate::texture::load_texture_catalog(&vfs).expect("load texture catalog")
}

#[test]
fn ui_shader_param_encodes_declaration_order_std140_onto_material() {
    let textures = test_panel_texture_catalog();
    let mut expected = Vec::new();
    expected.extend_from_slice(&1.5_f32.to_le_bytes()); // intensity: f32 @ 0
    expected.extend_from_slice(&[0u8; 12]); // pad to 16 for vec3<f32>
    expected.extend_from_slice(&0.25_f32.to_le_bytes()); // tint.x @ 16
    expected.extend_from_slice(&0.5_f32.to_le_bytes()); // tint.y @ 20
    expected.extend_from_slice(&0.75_f32.to_le_bytes()); // tint.z @ 24
    expected.extend_from_slice(&3_i32.to_le_bytes()); // mode: i32 @ 28
    assert_eq!(expected.len(), 32);

    let after_shader_source = r#"
struct MyParams {
    intensity: Float,
    tint: (Float, Float, Float),
    mode: Int,
}
canvas {
    image("panel")
        .keyframes([.rect(0s, 0.0, 0.0, 200.0, 100.0, 1.0)])
        .shader("shaders/custom.wgsl", [], [.at(0s, 0.0, 0.0, 0.0, 0.0)])
        .shaderParam(MyParams.{ mode: 3, tint: (0.25, 0.5, 0.75), intensity: 1.5 })
}
"#;
    let before_shader_source = r#"
struct MyParams {
    intensity: Float,
    tint: (Float, Float, Float),
    mode: Int,
}
canvas {
    image("panel")
        .keyframes([.rect(0s, 0.0, 0.0, 200.0, 100.0, 1.0)])
        .shaderParam(MyParams.{ mode: 3, tint: (0.25, 0.5, 0.75), intensity: 1.5 })
        .shader("shaders/custom.wgsl", [], [.at(0s, 0.0, 0.0, 0.0, 0.0)])
}
"#;

    for (label, source) in [
        ("after_shader", after_shader_source),
        ("before_shader", before_shader_source),
    ] {
        let screen = evaluate_ui_component_named_with_args(
            &format!("memory://shader_param_{label}.hks"),
            source,
            UiContext::default(),
            &textures,
            &TermCatalog::default(),
            &[StoredValue::Map(BTreeMap::new())],
        )
        .unwrap_or_else(|e| panic!("{label} UI should evaluate cleanly: {e:?}"));

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<Shader>()
            .init_asset::<crate::render::ui_quad::UiQuadMaterial>()
            .init_resource::<UiStyle>()
            .insert_resource(UiFonts {
                regular: Handle::default(),
                _fonts: vec![],
            })
            .add_message::<bevy::window::RequestRedraw>()
            .add_systems(Update, crate::scene::ui_keyframes::tick);

        {
            let world = app.world_mut();
            let asset_server = world.resource::<AssetServer>().clone();
            let ui_fonts = world.resource::<UiFonts>().clone();
            let ui_style = world.resource::<UiStyle>().clone();
            let mut commands = world.commands();
            spawn_screen_ui(
                &mut commands,
                &asset_server,
                &ui_fonts,
                &ui_style,
                &screen,
                false,
            );
            world.flush();
        }

        // First tick promotes the keyframed shader image into a MaterialNode<UiQuadMaterial>.
        app.update();

        let (entity, handle) = {
            let mut q = app.world_mut().query::<(
                Entity,
                &bevy::ui_render::ui_material::MaterialNode<
                    crate::render::ui_quad::UiQuadMaterial,
                >,
            )>();
            let (entity, mat_node) = q
                .single(app.world())
                .unwrap_or_else(|e| panic!("{label}: expected UiQuadMaterial node: {e:?}"));
            (entity, mat_node.0.clone())
        };

        let material = app
            .world()
            .resource::<Assets<crate::render::ui_quad::UiQuadMaterial>>()
            .get(&handle)
            .expect("UiQuadMaterial asset");
        assert_eq!(
            material.custom_uniform.as_ref().map(|u| u.bytes()),
            Some(expected.as_slice()),
            "{label}: custom_uniform bytes must match WGSL std140 declaration order"
        );

        // Updating UiShaderSource.custom_uniform on an existing UI node (even after one-shot
        // keyframes finished) must propagate cleanly onto UiQuadMaterial.
        let updated_uniform = crate::EffectUniform::from_bytes(vec![42u8; 16]);
        app.world_mut()
            .entity_mut(entity)
            .get_mut::<crate::render::ui_quad::UiShaderSource>()
            .expect("UiShaderSource component")
            .custom_uniform = Some(updated_uniform.clone());
        app.update();

        let material = app
            .world()
            .resource::<Assets<crate::render::ui_quad::UiQuadMaterial>>()
            .get(&handle)
            .expect("UiQuadMaterial asset");
        assert_eq!(
            material.custom_uniform,
            Some(updated_uniform),
            "{label}: updated custom_uniform must propagate to UiQuadMaterial"
        );
    }
}

#[test]
fn ui_shader_param_rejects_invalid_types_and_nan_without_panicking() {
    let textures = test_panel_texture_catalog();
    let nan_context = || {
        UiContext::new(BTreeMap::from([(
            "bad".into(),
            StoredValue::Map(BTreeMap::from([("nan".into(), StoredValue::Float(f64::NAN))])),
        )]))
    };
    let cases = [
        (
            "string",
            r#"canvas {
                image("panel")
                    .keyframes([.rect(0s, 0.0, 0.0, 100.0, 100.0, 1.0)])
                    .shader("shaders/custom.wgsl", [], [.at(0s, 0.0, 0.0, 0.0, 0.0)])
                    .shaderParam("not-a-uniform")
            }"#,
            "unsupported type",
        ),
        (
            "nan",
            r#"canvas {
                image("panel")
                    .keyframes([.rect(0s, 0.0, 0.0, 100.0, 100.0, 1.0)])
                    .shader("shaders/custom.wgsl", [], [.at(0s, 0.0, 0.0, 0.0, 0.0)])
                    .shaderParam(bad.nan)
            }"#,
            "finite",
        ),
        (
            "non_image_node",
            r#"canvas {
                text("hello").shaderParam(1.0)
            }"#,
            "image node",
        ),
    ];

    for (label, source, expected_fragment) in cases {
        let err = evaluate_ui_component_named_with_args(
            &format!("memory://shader_param_invalid_{label}.hks"),
            source,
            nan_context(),
            &textures,
            &TermCatalog::default(),
            &[StoredValue::Map(BTreeMap::new())],
        )
        .expect_err(&format!("{label}: expected clean error"));
        let message = err.to_string();
        assert!(
            message.to_lowercase().contains(expected_fragment),
            "{label}: expected error containing `{expected_fragment}`, got `{message}`"
        );
    }
}

#[test]
fn allow_overlay_matches_canonical_function_reference_and_legacy_path() {
    use hiraku_hdp::{Archive, PackOptions, PackageBuilder};
    use std::{path::PathBuf, sync::Arc};

    let mut package = PackageBuilder::new();
    package
        .add_file("settings.hson", br#".{ startup: "startup.hks" }"#)
        .expect("settings fixture");
    package
        .add_file("startup.hks", b"\"hello\"")
        .expect("startup fixture");
    package
        .add_file(
            "ui/quickmenu.hks",
            br#"global fn main() -> UiNode { canvas { text("MENU") }.overlayOrder(15) }"#,
        )
        .expect("quickmenu fixture");
    package
        .add_file(
            "ui/other.hks",
            br#"global fn main() -> UiNode { canvas { text("OTHER") }.overlayOrder(5) }"#,
        )
        .expect("other fixture");
    package
        .add_file(
            "ui/choice.hks",
            br#"global fn main() -> UiNode { canvas { text("CHOICE") }.allowOverlay(@quickmenu.main) }"#,
        )
        .expect("choice fixture");
    let bytes = package
        .build(PackOptions::default())
        .expect("fixture package");
    let archive =
        Archive::from_bytes(Arc::<[u8]>::from(bytes.volumes[0].clone())).expect("fixture archive");
    let store = crate::vfs::HdpArchiveStore::default();
    store
        .publish(Arc::new(archive), PathBuf::from("allow_overlay_test.hdp"))
        .expect("publish fixture");
    let vfs = crate::vfs::HdpVfs::new_with_config_and_store(
        "unused",
        "hdp://allow_overlay_test.hdp/settings.hson",
        "startup.hks",
        store,
    );

    let quickmenu_spec = crate::script::ui::evaluate_ui_project_with_args(
        &vfs,
        "ui.quickmenu::main",
        UiContext::default(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[],
    )
    .expect("quickmenu evaluates");
    let other_spec = crate::script::ui::evaluate_ui_project_with_args(
        &vfs,
        "ui.other::main",
        UiContext::default(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[],
    )
    .expect("other evaluates");
    let choice_spec = crate::script::ui::evaluate_ui_project_with_args(
        &vfs,
        "ui.choice::main",
        UiContext::default(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[],
    )
    .expect("choice evaluates");

    let qm_overlay_order = quickmenu_spec.effective_overlay_order(false);
    let other_overlay_order = other_spec.effective_overlay_order(false);
    let qm_renderer = quickmenu_spec.composition.expect("quickmenu composition");
    let other_renderer = other_spec.composition.expect("other composition");
    assert_eq!(
        qm_renderer.path,
        "hdp://allow_overlay_test.hdp/ui/quickmenu.hks"
    );
    assert_eq!(qm_renderer.component_ref().as_deref(), Some("ui.quickmenu::main"));
    assert_eq!(choice_spec.allowed_overlays, vec!["ui.quickmenu::main".to_string()]);
    assert!(qm_renderer.matches_allowed_overlay("ui.quickmenu::main"));
    assert!(qm_renderer.matches_allowed_overlay("ui/quickmenu.hks"));
    assert!(qm_renderer.matches_allowed_overlay("hdp://allow_overlay_test.hdp/ui/quickmenu.hks"));
    assert!(!other_renderer.matches_allowed_overlay("ui.quickmenu::main"));

    let mut app = App::new();
    app.init_resource::<ScreenUiState>()
        .init_resource::<OverlayUiState>()
        .add_systems(Update, sync_allowed_overlays);

    let modal_root = app
        .world_mut()
        .spawn((
            ScreenUiRoot,
            AllowedOverlays(choice_spec.allowed_overlays),
            GlobalZIndex(SCREEN_MODAL_ACTIVE_Z),
            Node::default(),
        ))
        .id();
    let qm_root = app
        .world_mut()
        .spawn((
            ScreenUiRoot,
            ScreenComposition {
                rendered: qm_renderer.globals.clone(),
                renderer: qm_renderer,
            },
            OverlayOrder(qm_overlay_order),
            GlobalZIndex(SCREEN_ACTIVE_Z),
            Node::default(),
        ))
        .id();
    let other_root = app
        .world_mut()
        .spawn((
            ScreenUiRoot,
            ScreenComposition {
                rendered: other_renderer.globals.clone(),
                renderer: other_renderer,
            },
            OverlayOrder(other_overlay_order),
            GlobalZIndex(SCREEN_ACTIVE_Z),
            Node::default(),
        ))
        .id();

    app.world_mut().resource_mut::<ScreenUiState>().active_root = Some(modal_root);
    app.world_mut().resource_mut::<OverlayUiState>().roots = HashMap::from([
        ("quickmenu".into(), qm_root),
        ("other".into(), other_root),
    ]);

    app.update();

    let state = app.world().resource::<ScreenUiState>();
    let overlays = app.world().resource::<OverlayUiState>();
    assert!(state.allowed_overlay_roots.contains(&qm_root));
    assert!(!state.allowed_overlay_roots.contains(&other_root));
    assert!(state.accepts_input(qm_root, overlays));
    assert!(!state.accepts_input(other_root, overlays));
    let qm_z = app.world().get::<GlobalZIndex>(qm_root).unwrap().0;
    let other_z = app.world().get::<GlobalZIndex>(other_root).unwrap().0;
    assert!(qm_z > SCREEN_MODAL_ACTIVE_Z, "admitted overlay must sit above modal (got {qm_z})");
    assert!(other_z < SCREEN_MODAL_ACTIVE_Z, "unadmitted overlay must stay below modal (got {other_z})");
}

#[test]
fn mid_choice_language_switch_recomposes_choice_options_and_choice_model_screens() {
    use crate::{
        localization::Localization,
        scene::{DialogueHistoryState, DialogueState},
        script::story::{ScriptRuntimeState, StoryRuntime, StoryRuntimeEvent, compile_story_bytecode},
        state::SceneSharedState,
    };

    let (_dir, vfs) = crate::localization::tests::project(Some(
        "id,original,zh-TW,zh-HK\n\
         q,去哪？,去哪？呢,去邊度？\n\
         a,左边,左邊,左面\n\
         b,右边,右邊,右面\n",
    ));
    let loc_tw = Localization::load(&vfs, Some("zh-TW"), None).unwrap();
    let loc_hk = Localization::load(&vfs, Some("zh-HK"), None).unwrap();
    let loc_cn = Localization::load(&vfs, Some("zh-CN"), None).unwrap();

    let code = compile_story_bytecode(
        "mid_choice.hks",
        "choice(\"#id[q]去哪？\") {\n    option(\"#id[a]左边\") { log(\"l\") }\n    option(\"#id[b]右边\") { log(\"r\") }\n}\n",
    )
    .unwrap();
    let mut story = StoryRuntime::new(code).unwrap();
    assert!(matches!(story.step().unwrap(), Some(StoryRuntimeEvent::Choice { .. })));

    let initial_choice = story.active_choice_model(&loc_tw).expect("initial choice model");
    let mut models = UiModels::default();
    models.set_localization(loc_tw);

    let mut context = UiContext::new(BTreeMap::from([("choice".into(), initial_choice)]));
    context.update_models(&models);
    let choice_options_screen = evaluate_ui_component_named_with_args(
        "memory://choice_options_ui.hks",
        r#"canvas { choiceOptions { index: Int, label: String -> button(index) { text(label) } } }"#,
        context.clone(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[StoredValue::Map(BTreeMap::new())],
    )
    .expect("choiceOptions screen");
    let direct_choice_screen = evaluate_ui_component_named_with_args(
        "memory://direct_choice_ui.hks",
        r#"canvas { column { text(choice.prompt); text(item(choice.options, 0)) } }"#,
        context.clone(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[StoredValue::Map(BTreeMap::new())],
    )
    .expect("direct choice.options screen");
    let loop_choice_screen = evaluate_ui_component_named_with_args(
        "memory://loop_choice_ui.hks",
        r#"canvas {
            var i: Int = 0
            while i < count(choice.options) {
                let label = item(choice.options, i)
                text(label)
                i = i + 1
            }
        }"#,
        context,
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[StoredValue::Map(BTreeMap::new())],
    )
    .expect("loop choice.options screen");

    let mut runtime = ScriptRuntimeState::default();
    runtime.start_story(story);

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
        .init_resource::<TextureCatalog>()
        .init_resource::<TermCatalog>()
        .init_resource::<UiStyle>()
        .init_resource::<SceneSharedState>()
        .init_resource::<DialogueState>()
        .init_resource::<DialogueHistoryState>()
        .init_resource::<UserSettings>()
        .init_resource::<crate::input::HirakuTextFocus>()
        .insert_resource(models)
        .insert_resource(runtime)
        .insert_resource(UiFonts {
            regular: Handle::default(),
            _fonts: vec![],
        })
        .add_message::<bevy::window::RequestRedraw>()
        .add_systems(
            Update,
            (
                update_builtin_ui_models,
                recompose_screen_ui,
                update_ui_text_bindings,
                update_ui_reactive_bindings,
            )
                .chain(),
        );

    let spawn_screen = |world: &mut World, screen: &ScreenSpec| {
        let server = world.resource::<AssetServer>().clone();
        let fonts = UiFonts {
            regular: Handle::default(),
            _fonts: vec![],
        };
        let style = UiStyle::default();
        let spawned = spawn_screen_ui(&mut world.commands(), &server, &fonts, &style, screen, true);
        world.flush();
        spawned.root
    };
    let options_root = spawn_screen(app.world_mut(), &choice_options_screen);
    let direct_root = spawn_screen(app.world_mut(), &direct_choice_screen);
    let loop_root = spawn_screen(app.world_mut(), &loop_choice_screen);

    let collect_texts = |world: &mut World, root: Entity| -> Vec<String> {
        let mut texts = Vec::new();
        let mut stack = vec![root];
        while let Some(entity) = stack.pop() {
            if let Some(value) = world
                .get::<crate::scene::rich_text::RichTextSource>(entity)
                .map(|rich| rich.source.as_str())
                .or_else(|| world.get::<Text>(entity).map(|text| text.0.as_str()))
                && !value.is_empty()
            {
                texts.push(value.to_owned());
            }
            if let Some(children) = world.get::<Children>(entity) {
                for child in children.iter().rev() {
                    stack.push(child);
                }
            }
        }
        texts
    };

    assert_eq!(collect_texts(app.world_mut(), options_root), vec!["左邊", "右邊"]);
    assert_eq!(collect_texts(app.world_mut(), direct_root), vec!["去哪？呢", "左邊"]);
    assert_eq!(collect_texts(app.world_mut(), loop_root), vec!["左邊", "右邊"]);

    // Switch language mid-choice to zh-HK: choiceOptions, reactive choice.* bindings,
    // and structural choice.options loops all update immediately.
    app.world_mut()
        .resource_mut::<UiModels>()
        .set_localization(loc_hk);
    app.update();
    assert_eq!(collect_texts(app.world_mut(), options_root), vec!["左面", "右面"]);
    assert_eq!(collect_texts(app.world_mut(), direct_root), vec!["去邊度？", "左面"]);
    assert_eq!(collect_texts(app.world_mut(), loop_root), vec!["左面", "右面"]);

    // Switch language mid-choice back to original zh-CN.
    app.world_mut()
        .resource_mut::<UiModels>()
        .set_localization(loc_cn);
    app.update();
    assert_eq!(collect_texts(app.world_mut(), options_root), vec!["左边", "右边"]);
    assert_eq!(collect_texts(app.world_mut(), direct_root), vec!["去哪？", "左边"]);
    assert_eq!(collect_texts(app.world_mut(), loop_root), vec!["左边", "右边"]);
}
