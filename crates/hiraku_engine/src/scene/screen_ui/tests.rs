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
        "box { if dialogue.visible { text(\"Alice\") } }",
        UiContext::new(BTreeMap::from([("dialogue".into(), model(false))])),
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[StoredValue::Map(BTreeMap::new())],
    )
    .expect("empty UI is valid");
    assert!(screen.root_children().is_empty());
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
            ScreenUiScrollable { speed: 80.0, axis: crate::ui::Axis::Vertical },
            crate::ui::InitialScrollAnchor { anchor: crate::ui::ScrollAnchor::End, axis: crate::ui::Axis::Vertical },
            ScrollPosition::default(),
        ))
        .id();
    world.entity_mut(scroll_root).add_child(old_anchored);
    let next_anchored = world
        .spawn((
            ScreenUiScrollable { speed: 80.0, axis: crate::ui::Axis::Vertical },
            crate::ui::InitialScrollAnchor { anchor: crate::ui::ScrollAnchor::End, axis: crate::ui::Axis::Vertical },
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
            ScreenUiScrollable { speed: 80.0, axis: crate::ui::Axis::Vertical },
            crate::ui::InitialScrollAnchor { anchor: crate::ui::ScrollAnchor::End, axis: crate::ui::Axis::Vertical },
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
        "global var alpha: Float = 0.25\nbox { text(\"Hello\").opacity(alpha) }",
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
        crate::scene::ui_visuals::finish(&mut commands, &mut screen, &mut responses, payload, true, Some(1), false);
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
box {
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
box {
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
            r#"box {
                image("panel")
                    .keyframes([.rect(0s, 0.0, 0.0, 100.0, 100.0, 1.0)])
                    .shader("shaders/custom.wgsl", [], [.at(0s, 0.0, 0.0, 0.0, 0.0)])
                    .shaderParam("not-a-uniform")
            }"#,
            "unsupported type",
        ),
        (
            "nan",
            r#"box {
                image("panel")
                    .keyframes([.rect(0s, 0.0, 0.0, 100.0, 100.0, 1.0)])
                    .shader("shaders/custom.wgsl", [], [.at(0s, 0.0, 0.0, 0.0, 0.0)])
                    .shaderParam(bad.nan)
            }"#,
            "finite",
        ),
        (
            "non_image_node",
            r#"box {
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
            br#"global fn main() -> UiNode { box { text("MENU") }.overlayOrder(15) }"#,
        )
        .expect("quickmenu fixture");
    package
        .add_file(
            "ui/other.hks",
            br#"global fn main() -> UiNode { box { text("OTHER") }.overlayOrder(5) }"#,
        )
        .expect("other fixture");
    package
        .add_file(
            "ui/choice.hks",
            br#"global fn main() -> UiNode { box { text("CHOICE") }.allowOverlay(@quickmenu.main) }"#,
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
        "choice {\n    prompt(\"#id[q]去哪？\")\n    option(\"#id[a]左边\") { log(\"l\") }\n    option(\"#id[b]右边\") { log(\"r\") }\n}\n",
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
        r#"box { choiceOptions { index: Int, label: String -> button(index) { text(label) } } }"#,
        context.clone(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[StoredValue::Map(BTreeMap::new())],
    )
    .expect("choiceOptions screen");
    let direct_choice_screen = evaluate_ui_component_named_with_args(
        "memory://direct_choice_ui.hks",
        r#"box { column { text(choice.prompt); text(item(choice.options, 0)) } }"#,
        context.clone(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[StoredValue::Map(BTreeMap::new())],
    )
    .expect("direct choice.options screen");
    let loop_choice_screen = evaluate_ui_component_named_with_args(
        "memory://loop_choice_ui.hks",
        r#"box {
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

#[test]
fn modal_close_retains_handoff_until_replacement_show_screen_without_blank_frame_or_recapture() {
    let screen = evaluate_ui_component_named_with_args(
        "memory://gallery.hks",
        "box { text(\"gallery\") }",
        UiContext::default(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[StoredValue::Map(BTreeMap::new())],
    )
    .expect("valid screen");

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
        .init_asset::<Image>()
        .init_asset::<Shader>()
        .init_resource::<ScreenUiState>()
        .init_resource::<OverlayUiState>()
        .init_resource::<ScriptRuntimeState>()
        .init_resource::<crate::scene::PendingScriptCommands>()
        .init_resource::<crate::scene::save_preview::SavePreview>()
        .init_resource::<crate::scene::SceneSharedState>()
        .add_message::<ScriptResponseMessage>()
        .add_message::<bevy::window::RequestRedraw>()
        .add_systems(Update, retire_unclaimed_handoff_screen_ui);

    let old_root = app
        .world_mut()
        .spawn((ScreenUiRoot, Visibility::Inherited))
        .id();
    let req1 = ScriptRequestId(10);
    let req2 = ScriptRequestId(11);
    {
        let mut state = app.world_mut().resource_mut::<ScreenUiState>();
        state.active_root = Some(old_root);
        state.waiting = Some(req1);
    }

    // 1. Closing a story-awaited modal retains old_root in handoff_root instead of despawning.
    {
        let mut system_state: bevy::ecs::system::SystemState<(
            Commands,
            ResMut<ScreenUiState>,
            MessageWriter<ScriptResponseMessage>,
        )> = bevy::ecs::system::SystemState::new(app.world_mut());
        {
            let (mut commands, mut state, mut writer) = system_state.get_mut(app.world_mut()).unwrap();
            crate::scene::ui_visuals::finish(
                &mut commands,
                &mut state,
                &mut writer,
                crate::script::ui::UiPayload::unit(),
                false,
                None,
                true,
            );
        }
        system_state.apply(app.world_mut());
    }
    assert!(app.world().get_entity(old_root).is_ok());
    {
        let state = app.world().resource::<ScreenUiState>();
        let overlays = app.world().resource::<OverlayUiState>();
        assert_eq!(state.active_root, None);
        assert_eq!(state.handoff_root, Some(old_root));
        assert!(state.has_modal());
        assert!(!state.accepts_input(old_root, overlays));
    }

    // 2. While a replacement Screen UI is queued, retire_unclaimed_handoff_screen_ui preserves old_root.
    app.world_mut()
        .resource_mut::<crate::scene::PendingScriptCommands>()
        .enqueue_host(ScriptCommand::Ui(crate::script::story::UiCommand::ShowScreen {
            screen: screen.clone(),
            done: Some(req2),
            push: false,
        }));
    app.update();
    assert_eq!(app.world().resource::<ScreenUiState>().handoff_root, Some(old_root));
    assert!(app.world().get_entity(old_root).is_ok());

    // 3. Dispatching the replacement ShowScreen adopts old_root as pending.previous
    //    and skips save_preview::capture (no spurious black-frame screenshot stall).
    let world = app.world_mut();
    let assets = world.resource::<AssetServer>().clone();
    let images = Assets::<Image>::default();
    let mut screen_state = world.remove_resource::<ScreenUiState>().unwrap();
    let mut overlay_state = world.remove_resource::<OverlayUiState>().unwrap();
    let mut preview = world
        .remove_resource::<crate::scene::save_preview::SavePreview>()
        .unwrap();
    let mut scene = world
        .remove_resource::<crate::scene::SceneSharedState>()
        .unwrap();
    let mut queue = bevy::ecs::world::CommandQueue::default();
    crate::scene::command_runtime::dispatch_ui_command(
        crate::script::story::UiCommand::ShowScreen {
            screen,
            done: Some(req2),
            push: false,
        },
        &mut Commands::new(&mut queue, world),
        &assets,
        &images,
        None,
        &UiFonts {
            regular: Handle::default(),
            _fonts: vec![],
        },
        &UiStyle::default(),
        &mut screen_state,
        &mut overlay_state,
        &crate::HirakuCanvas {
            image: Handle::default(),
            size: UVec2::ONE,
        },
        &mut preview,
        None,
        &mut scene,
    );
    queue.apply(world);
    assert!(preview.capture.is_none(), "modal handoff must not trigger save preview capture");
    assert_eq!(screen_state.handoff_root, None);
    let pending = screen_state
        .pending_root
        .as_ref()
        .expect("replacement screen enters pending_root with previous handoff");
    assert_eq!(pending.previous, Some(old_root));
    assert!(world.get_entity(old_root).is_ok());
}

#[test]
fn unclaimed_handoff_root_despawns_when_no_replacement_modal_is_queued() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
        .init_resource::<ScreenUiState>()
        .init_resource::<ScriptRuntimeState>()
        .init_resource::<crate::scene::PendingScriptCommands>()
        .add_systems(Update, retire_unclaimed_handoff_screen_ui);

    let old_root = app.world_mut().spawn(ScreenUiRoot).id();
    app.world_mut().resource_mut::<ScreenUiState>().handoff_root = Some(old_root);

    app.update();
    assert_eq!(app.world().resource::<ScreenUiState>().handoff_root, None);
    assert!(app.world().get_entity(old_root).is_err());
}

#[test]
fn pending_screen_waits_for_gpu_upload_before_promoting_over_previous() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
        .init_asset::<Image>()
        .init_asset::<Shader>()
        .init_resource::<ScreenUiState>()
        .init_resource::<ScriptRuntimeState>()
        .init_resource::<crate::scene::PendingScriptCommands>()
        .init_resource::<deferred_image::UploadedImages>()
        .add_message::<bevy::window::RequestRedraw>()
        .add_systems(Update, cleanup_stale_screen_ui);

    let image_handle = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(Image::default());
    let previous_root = app
        .world_mut()
        .spawn((ScreenUiRoot, Visibility::Inherited))
        .id();
    let pending_root = app
        .world_mut()
        .spawn((ScreenUiRoot, Visibility::Hidden))
        .id();
    app.world_mut().resource_mut::<ScreenUiState>().pending_root =
        Some(crate::ui::PendingScreenRoot {
            entity: pending_root,
            previous: Some(previous_root),
            wait_images: vec![image_handle.clone()],
            ready_frames_remaining: 0,
            done: Some(ScriptRequestId(77)),
        });

    // CPU-decoded in Assets<Image>, but not yet uploaded to GPU -> must stay hidden.
    app.update();
    {
        let state = app.world().resource::<ScreenUiState>();
        assert!(state.pending_root.is_some());
        assert_eq!(state.active_root, None);
        assert_eq!(
            app.world().get::<Visibility>(pending_root),
            Some(&Visibility::Hidden)
        );
    }

    // Once UploadedImages publishes the GPU texture, pending_root promotes seamlessly.
    app.world()
        .resource::<deferred_image::UploadedImages>()
        .mark_uploaded_for_test(image_handle.id());
    app.update();
    {
        let state = app.world().resource::<ScreenUiState>();
        assert!(state.pending_root.is_none());
        assert_eq!(state.active_root, Some(pending_root));
        assert_eq!(
            app.world().get::<Visibility>(pending_root),
            Some(&Visibility::Inherited)
        );
        assert_eq!(state.stale_roots.len(), 1);
        assert_eq!(state.stale_roots[0].entity, previous_root);
    }
}

#[test]
fn recomposed_sliders_spawn_at_current_value_without_zero_frame_flash() {
    let textures = test_panel_texture_catalog();
    let screen = evaluate_ui_component_named_with_args(
        "memory://sliders.hks",
        r#"
        box {
            slider(0.75, 0.0, 1.0).skin("panel", "panel", "panel")
            slider(6.0, 0.0, 12.0).vertical().skin(null, null, "panel")
            slider(0.4, 0.0, 1.0)
        }
        "#,
        UiContext::default(),
        &textures,
        &TermCatalog::default(),
        &[StoredValue::Map(BTreeMap::new())],
    )
    .expect("valid sliders screen");

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
        .init_asset::<Image>();
    let server = app.world().resource::<AssetServer>().clone();
    let fonts = UiFonts {
        regular: Handle::default(),
        _fonts: vec![],
    };
    let style = UiStyle::default();
    let spawned = spawn_screen_ui(
        &mut app.world_mut().commands(),
        &server,
        &fonts,
        &style,
        &screen,
        true,
    );
    app.world_mut().flush();

    let world = app.world_mut();
    let mut controls = Vec::new();
    let mut stack = vec![spawned.root];
    while let Some(entity) = stack.pop() {
        if let Some(control) = world.get::<crate::scene::widgets::InputControl>(entity) {
            controls.push((entity, control.spec.kind.clone(), control.spec.slider_skin.is_some()));
        }
        if let Some(children) = world.get::<Children>(entity) {
            for child in children.iter().rev() {
                stack.push(child);
            }
        }
    }
    assert_eq!(controls.len(), 3);

    // 1. Horizontal skinned slider at 75%: fill width & thumb left are already 75% on spawn frame.
    let horiz = controls[0].0;
    let horiz_children: Vec<Entity> = world.get::<Children>(horiz).unwrap().iter().collect();
    // children order: track (0), fill (1), thumb (2), label (3)
    assert_eq!(world.get::<Node>(horiz_children[1]).unwrap().width, percent(75.0));
    assert_eq!(world.get::<Node>(horiz_children[2]).unwrap().left, percent(75.0));

    // 2. Vertical skinned slider (null track/fill) at 6/12 = 50%: thumb top is already 50% on spawn frame.
    let vert = controls[1].0;
    let vert_children: Vec<Entity> = world.get::<Children>(vert).unwrap().iter().collect();
    // children order: thumb (0), label (1)
    assert_eq!(world.get::<Node>(vert_children[0]).unwrap().top, percent(50.0));

    // 3. Unskinned horizontal slider at 40%: fill width is 40% and label text is "0.40".
    let plain = controls[2].0;
    let plain_children: Vec<Entity> = world.get::<Children>(plain).unwrap().iter().collect();
    assert_eq!(world.get::<Node>(plain_children[0]).unwrap().width, percent(40.0));
    assert_eq!(world.get::<Text>(plain_children[1]).unwrap().0, "0.40");
}

#[test]
fn slider_drag_allows_live_structural_recomposition_and_preserves_drag_tracking() {
    use bevy::camera::NormalizedRenderTarget;
    use bevy::picking::pointer::{Location, PointerAction, PointerId, PointerInput};

    let screen = evaluate_ui_component_named_with_args(
        "memory://music_list.hks",
        r#"
        global var offset: Int = 0
        box {
            if offset == 0 { text("row0") }
            if offset == 1 { text("row1") }
            if offset == 2 { text("row2") }
            slider(offset.toFloat(), 0.0, 2.0).vertical()
                .onChange { v: Float -> offset = (v + 0.5).toInt() }
                .onCommit { v: Float -> () }
        }
        "#,
        UiContext::default(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[StoredValue::Map(BTreeMap::new())],
    )
    .expect("valid music list screen");

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
        .init_asset::<Image>()
        .init_resource::<TextureCatalog>()
        .init_resource::<TermCatalog>()
        .init_resource::<UiStyle>()
        .init_resource::<UiModels>()
        .init_resource::<ScreenUiState>()
        .init_resource::<OverlayUiState>()
        .init_resource::<ScriptRuntimeState>()
        .init_resource::<crate::input::HirakuTextFocus>()
        .insert_resource(UiFonts {
            regular: Handle::default(),
            _fonts: vec![],
        })
        .add_message::<bevy::window::RequestRedraw>()
        .add_message::<PointerPress>()
        .add_message::<PointerClick>()
        .add_message::<PointerDrag>()
        .add_message::<PointerDragEnd>()
        .add_message::<PointerRelease>()
        .add_message::<PointerInput>()
        .add_message::<crate::input::HirakuTextInput>()
        .add_message::<crate::scene::widgets::UiCallbackRequest>()
        .add_systems(
            Update,
            (
                crate::scene::widgets::input_events,
                recompose_screen_ui,
                crate::scene::widgets::sync_inputs,
            )
                .chain(),
        );

    let server = app.world().resource::<AssetServer>().clone();
    let fonts = UiFonts {
        regular: Handle::default(),
        _fonts: vec![],
    };
    let style = UiStyle::default();
    let spawned = spawn_screen_ui(
        &mut app.world_mut().commands(),
        &server,
        &fonts,
        &style,
        &screen,
        true,
    );
    app.world_mut().flush();
    app.world_mut().resource_mut::<ScreenUiState>().active_root = Some(spawned.root);

    let find_slider = |world: &mut World| -> Entity {
        world
            .query_filtered::<Entity, With<crate::scene::widgets::InputControl>>()
            .single(world)
            .expect("one slider")
    };
    let collect_texts = |world: &mut World| -> Vec<String> {
        world
            .query::<&Text>()
            .iter(world)
            .map(|t| t.0.clone())
            .filter(|t| t.starts_with("row"))
            .collect()
    };

    assert_eq!(collect_texts(app.world_mut()), vec!["row0"]);
    let old_slider = find_slider(app.world_mut());

    // Simulate dragging outside the slider's own hit area: Bevy picking sets
    // `PickingInteraction::Pressed` on the hovered non-slider root/sibling while
    // the mouse button is held down, and the slider owns `drag = Some(Mouse)`.
    app.world_mut()
        .entity_mut(spawned.root)
        .insert(PickingInteraction::Pressed);
    app.world_mut()
        .get_mut::<crate::scene::widgets::InputControl>(old_slider)
        .unwrap()
        .drag = Some(PointerId::Mouse);
    let offset_key = app
        .world()
        .get::<crate::scene::widgets::UiLocalState>(spawned.root)
        .unwrap()
        .0
        .keys()
        .find(|key| key.ends_with("offset"))
        .expect("offset global key")
        .clone();
    app.world_mut()
        .get_mut::<crate::scene::widgets::UiLocalState>(spawned.root)
        .unwrap()
        .0
        .insert(offset_key, hiraku_script::Value::Int(1));

    app.update();

    // Structural list updated LIVE during drag, and drag ownership transferred to the new slider!
    assert_eq!(collect_texts(app.world_mut()), vec!["row1"]);
    let new_slider = find_slider(app.world_mut());
    assert_ne!(new_slider, old_slider);
    assert_eq!(
        app.world()
            .get::<crate::scene::widgets::InputControl>(new_slider)
            .unwrap()
            .drag,
        Some(PointerId::Mouse)
    );

    // Give the replacement slider layout geometry and send a global PointerInput Move + Release.
    app.world_mut().entity_mut(new_slider).insert((
        ComputedNode {
            size: Vec2::new(20.0, 200.0),
            inverse_scale_factor: 1.0,
            ..default()
        },
        UiGlobalTransform::from(bevy::math::Affine2::from_translation(Vec2::new(10.0, 100.0))),
    ));
    let location = Location {
        target: NormalizedRenderTarget::None {
            width: 1280,
            height: 720,
        },
        position: Vec2::new(10.0, 200.0), // bottom of 0..200 track -> value 2.0
    };
    app.world_mut().write_message(PointerInput::new(
        PointerId::Mouse,
        location.clone(),
        PointerAction::Move { delta: Vec2::new(0.0, 100.0) },
    ));
    app.world_mut().write_message(PointerInput::new(
        PointerId::Mouse,
        location,
        PointerAction::Release(PointerButton::Primary),
    ));
    app.update();

    assert_eq!(
        app.world()
            .get::<crate::scene::widgets::InputControl>(new_slider)
            .unwrap()
            .drag,
        None,
        "PointerInput Release must complete the preserved slider drag"
    );
    let callbacks: Vec<_> = app
        .world_mut()
        .resource_mut::<Messages<crate::scene::widgets::UiCallbackRequest>>()
        .drain()
        .collect();
    assert_eq!(
        callbacks.len(),
        2,
        "preserved slider drag must fire onChange for Move and onCommit for Release"
    );
    assert_eq!(callbacks[0].arguments, vec![hiraku_script::Value::Number(2.0)]);
    assert_eq!(callbacks[1].arguments, vec![hiraku_script::Value::Number(2.0)]);
}

#[test]
fn slider_rebuild_during_fade_commits_once() {
    use bevy::camera::NormalizedRenderTarget;
    use bevy::picking::backend::HitData;
    use bevy::picking::pointer::{Location, PointerAction, PointerId, PointerInput};

    let screen = evaluate_ui_component_named_with_args(
        "memory://fade_slider.hks",
        r#"
        global var tab: Int = 0
        global var changed: Float = 0.0
        global var committed: Float = 0.0
        box {
            if tab == 0 { text("tab0") }
            if tab == 1 { text("tab1") }
            slider(0.25, 0.0, 1.0)
                .onChange { v: Float -> changed = v }
                .onCommit { v: Float -> committed = v }
        }.contentTransition(.fade).time(200ms)
        "#,
        UiContext::default(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[StoredValue::Map(BTreeMap::new())],
    )
    .expect("valid faded slider screen");

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
        .init_asset::<Image>()
        .init_resource::<TextureCatalog>()
        .init_resource::<TermCatalog>()
        .init_resource::<UiStyle>()
        .init_resource::<UiModels>()
        .init_resource::<ScreenUiState>()
        .init_resource::<OverlayUiState>()
        .init_resource::<ScriptRuntimeState>()
        .init_resource::<crate::input::HirakuTextFocus>()
        .insert_resource(UiFonts {
            regular: Handle::default(),
            _fonts: vec![],
        })
        .add_message::<bevy::window::RequestRedraw>()
        .add_message::<PointerPress>()
        .add_message::<PointerClick>()
        .add_message::<PointerDrag>()
        .add_message::<PointerDragEnd>()
        .add_message::<PointerRelease>()
        .add_message::<PointerInput>()
        .add_message::<crate::input::HirakuTextInput>()
        .add_message::<crate::scene::widgets::UiCallbackRequest>()
        .add_systems(
            Update,
            (
                crate::scene::widgets::input_events,
                recompose_screen_ui,
                crate::scene::widgets::sync_inputs,
            )
                .chain(),
        );

    let server = app.world().resource::<AssetServer>().clone();
    let fonts = UiFonts {
        regular: Handle::default(),
        _fonts: vec![],
    };
    let style = UiStyle::default();
    let spawned = spawn_screen_ui(
        &mut app.world_mut().commands(),
        &server,
        &fonts,
        &style,
        &screen,
        true,
    );
    app.world_mut().flush();
    app.world_mut().resource_mut::<ScreenUiState>().active_root = Some(spawned.root);

    let old_slider = app
        .world_mut()
        .query_filtered::<Entity, With<crate::scene::widgets::InputControl>>()
        .single(app.world())
        .expect("initial slider");
    let (on_change_callable, on_commit_callable) = {
        let ctrl = app
            .world()
            .get::<crate::scene::widgets::InputControl>(old_slider)
            .unwrap();
        (
            ctrl.spec.on_change.as_ref().unwrap().callable.clone(),
            ctrl.spec.on_commit.as_ref().unwrap().callable.clone(),
        )
    };
    app.world_mut().entity_mut(old_slider).insert((
        ComputedNode {
            size: Vec2::new(100.0, 20.0),
            inverse_scale_factor: 1.0,
            ..default()
        },
        UiGlobalTransform::from(bevy::math::Affine2::from_translation(Vec2::new(50.0, 10.0))),
    ));

    let target = NormalizedRenderTarget::None {
        width: 1280,
        height: 720,
    };
    let hit = HitData {
        camera: old_slider,
        depth: 0.0,
        position: None,
        normal: None,
        extra: None,
    };
    let press_loc = Location {
        target: target.clone(),
        position: Vec2::new(50.0, 10.0), // 0.5
    };
    app.world_mut().write_message(PointerInput::new(
        PointerId::Mouse,
        press_loc.clone(),
        PointerAction::Press(PointerButton::Primary),
    ));
    app.world_mut().write_message(PointerPress {
        entity: old_slider,
        pointer: Pointer::new(PointerId::Mouse, press_loc),
        button: PointerButton::Primary,
        hit: hit.clone(),
        count: 1,
    });

    // Trigger structural recomposition while contentTransition(.fade) keeps old_slider alive!
    let tab_key = app
        .world()
        .get::<crate::scene::widgets::UiLocalState>(spawned.root)
        .unwrap()
        .0
        .keys()
        .find(|key| key.ends_with("tab"))
        .expect("tab global key")
        .clone();
    app.world_mut()
        .get_mut::<crate::scene::widgets::UiLocalState>(spawned.root)
        .unwrap()
        .0
        .insert(tab_key, hiraku_script::Value::Int(1));

    app.update();
    let _ = app
        .world_mut()
        .resource_mut::<Messages<crate::scene::widgets::UiCallbackRequest>>()
        .drain()
        .count();

    // Both old_slider (retired inside content fade) and new_slider MUST exist simultaneously,
    // and drag ownership MUST have been MOVED (not copied!) from old_slider to new_slider.
    let all_sliders: Vec<Entity> = app
        .world_mut()
        .query_filtered::<Entity, With<crate::scene::widgets::InputControl>>()
        .iter(app.world())
        .collect();
    assert_eq!(
        all_sliders.len(),
        2,
        "contentTransition(.fade) keeps retired slider alive alongside replacement slider"
    );
    assert!(app.world().get_entity(old_slider).is_ok());
    let new_slider = all_sliders
        .into_iter()
        .find(|&e| e != old_slider)
        .expect("replacement slider");

    assert_eq!(
        app.world()
            .get::<crate::scene::widgets::InputControl>(old_slider)
            .unwrap()
            .drag,
        None,
        "retired slider must relinquish drag ownership on rebuild"
    );
    assert_eq!(
        app.world()
            .get::<crate::scene::widgets::InputControl>(new_slider)
            .unwrap()
            .drag,
        Some(PointerId::Mouse),
        "replacement slider must uniquely own the active drag"
    );

    // Give replacement slider layout geometry and emit Move + Release (including stale
    // Bevy picking events still referencing `old_slider`!).
    app.world_mut().entity_mut(new_slider).insert((
        ComputedNode {
            size: Vec2::new(100.0, 20.0),
            inverse_scale_factor: 1.0,
            ..default()
        },
        UiGlobalTransform::from(bevy::math::Affine2::from_translation(Vec2::new(50.0, 10.0))),
    ));
    let release_loc = Location {
        target,
        position: Vec2::new(75.0, 10.0), // 0.75
    };
    app.world_mut().write_message(PointerDrag {
        entity: old_slider,
        pointer: Pointer::new(PointerId::Mouse, release_loc.clone()),
        button: PointerButton::Primary,
        distance: Vec2::new(25.0, 0.0),
        delta: Vec2::new(25.0, 0.0),
    });
    app.world_mut().write_message(PointerInput::new(
        PointerId::Mouse,
        release_loc.clone(),
        PointerAction::Move {
            delta: Vec2::new(25.0, 0.0),
        },
    ));
    app.world_mut().write_message(PointerInput::new(
        PointerId::Mouse,
        release_loc.clone(),
        PointerAction::Release(PointerButton::Primary),
    ));
    app.world_mut().write_message(PointerRelease {
        entity: old_slider,
        pointer: Pointer::new(PointerId::Mouse, release_loc),
        button: PointerButton::Primary,
        hit,
    });
    app.update();

    let callbacks: Vec<_> = app
        .world_mut()
        .resource_mut::<Messages<crate::scene::widgets::UiCallbackRequest>>()
        .drain()
        .collect();
    let change_callbacks: Vec<_> = callbacks
        .iter()
        .filter(|cb| cb.callback.callable == on_change_callable)
        .collect();
    let commit_callbacks: Vec<_> = callbacks
        .iter()
        .filter(|cb| cb.callback.callable == on_commit_callable)
        .collect();
    assert_eq!(
        change_callbacks.len(),
        1,
        "only the replacement slider may emit onChange during content fade"
    );
    assert_eq!(change_callbacks[0].entity, new_slider);
    assert_eq!(
        change_callbacks[0].arguments,
        vec![hiraku_script::Value::Number(0.75)]
    );
    assert_eq!(
        commit_callbacks.len(),
        1,
        "old and new sliders combined must emit onCommit at most once"
    );
    assert_eq!(commit_callbacks[0].entity, new_slider);
    assert_eq!(
        commit_callbacks[0].arguments,
        vec![hiraku_script::Value::Number(0.75)]
    );

    // Sub-case B: Replacing active dragged slider A ("bgm") with a logically distinct
    // slider B ("sfx") constructed by the SAME factory/site during a contentTransition(.fade)
    // must cancel/clear A's drag cleanly instead of transferring A's gesture onto B!
    replacing_dragged_slider_with_distinct_same_site_slider_during_fade_cancels_drag_impl();
}

#[test]
fn replacing_dragged_slider_with_distinct_same_site_slider_during_fade_cancels_drag() {
    replacing_dragged_slider_with_distinct_same_site_slider_during_fade_cancels_drag_impl();
}

fn replacing_dragged_slider_with_distinct_same_site_slider_during_fade_cancels_drag_impl() {
    use bevy::camera::NormalizedRenderTarget;
    use bevy::picking::backend::HitData;
    use bevy::picking::pointer::{Location, PointerAction, PointerId, PointerInput};

    let screen = evaluate_ui_component_named_with_args(
        "memory://fade_distinct_same_site_slider.hks",
        r#"
        global var activeChannel: String = "bgm"
        global var lastChanged: String = ""
        global var lastCommitted: String = ""
        fn channelSlider(channel: String, v: Float) -> UiNode {
            slider(v, 0.0, 1.0)
                .onChange { next: Float -> lastChanged = channel }
                .onCommit { next: Float -> lastCommitted = channel }
        }
        box {
            if activeChannel == "bgm" {
                channelSlider("bgm", 0.25)
            } else {
                channelSlider("sfx", 0.80)
            }
        }.contentTransition(.fade).time(200ms)
        "#,
        UiContext::default(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[StoredValue::Map(BTreeMap::new())],
    )
    .expect("valid distinct same-site faded slider screen");

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
        .init_asset::<Image>()
        .init_resource::<TextureCatalog>()
        .init_resource::<TermCatalog>()
        .init_resource::<UiStyle>()
        .init_resource::<UiModels>()
        .init_resource::<ScreenUiState>()
        .init_resource::<OverlayUiState>()
        .init_resource::<ScriptRuntimeState>()
        .init_resource::<crate::input::HirakuTextFocus>()
        .insert_resource(UiFonts {
            regular: Handle::default(),
            _fonts: vec![],
        })
        .add_message::<bevy::window::RequestRedraw>()
        .add_message::<PointerPress>()
        .add_message::<PointerClick>()
        .add_message::<PointerDrag>()
        .add_message::<PointerDragEnd>()
        .add_message::<PointerRelease>()
        .add_message::<PointerInput>()
        .add_message::<crate::input::HirakuTextInput>()
        .add_message::<crate::scene::widgets::UiCallbackRequest>()
        .add_systems(
            Update,
            (
                crate::scene::widgets::input_events,
                recompose_screen_ui,
                crate::scene::widgets::sync_inputs,
            )
                .chain(),
        );

    let server = app.world().resource::<AssetServer>().clone();
    let fonts = UiFonts {
        regular: Handle::default(),
        _fonts: vec![],
    };
    let style = UiStyle::default();
    let spawned = spawn_screen_ui(
        &mut app.world_mut().commands(),
        &server,
        &fonts,
        &style,
        &screen,
        true,
    );
    app.world_mut().flush();
    app.world_mut().resource_mut::<ScreenUiState>().active_root = Some(spawned.root);

    let slider_a = app
        .world_mut()
        .query_filtered::<Entity, With<crate::scene::widgets::InputControl>>()
        .single(app.world())
        .expect("initial bgm slider");
    app.world_mut().entity_mut(slider_a).insert((
        ComputedNode {
            size: Vec2::new(100.0, 20.0),
            inverse_scale_factor: 1.0,
            ..default()
        },
        UiGlobalTransform::from(bevy::math::Affine2::from_translation(Vec2::new(50.0, 10.0))),
    ));

    let target = NormalizedRenderTarget::None {
        width: 1280,
        height: 720,
    };
    let hit = HitData {
        camera: slider_a,
        depth: 0.0,
        position: None,
        normal: None,
        extra: None,
    };
    let press_loc = Location {
        target: target.clone(),
        position: Vec2::new(40.0, 10.0),
    };
    app.world_mut().write_message(PointerInput::new(
        PointerId::Mouse,
        press_loc.clone(),
        PointerAction::Press(PointerButton::Primary),
    ));
    app.world_mut().write_message(PointerPress {
        entity: slider_a,
        pointer: Pointer::new(PointerId::Mouse, press_loc),
        button: PointerButton::Primary,
        hit: hit.clone(),
        count: 1,
    });

    // Switch activeChannel from "bgm" to "sfx" while slider A is pressed:
    // slider B is constructed by the exact same `channelSlider` factory/site,
    // but has a distinct captured model identity ("sfx" != "bgm")!
    let channel_key = app
        .world()
        .get::<crate::scene::widgets::UiLocalState>(spawned.root)
        .unwrap()
        .0
        .keys()
        .find(|key| key.ends_with("activeChannel"))
        .expect("activeChannel global key")
        .clone();
    app.world_mut()
        .get_mut::<crate::scene::widgets::UiLocalState>(spawned.root)
        .unwrap()
        .0
        .insert(channel_key, hiraku_script::Value::String("sfx".into()));

    app.update();
    let _ = app
        .world_mut()
        .resource_mut::<Messages<crate::scene::widgets::UiCallbackRequest>>()
        .drain()
        .count();

    let all_sliders: Vec<Entity> = app
        .world_mut()
        .query_filtered::<Entity, With<crate::scene::widgets::InputControl>>()
        .iter(app.world())
        .collect();
    assert_eq!(all_sliders.len(), 2, "retired bgm slider and new sfx slider coexist during fade");
    let slider_b = all_sliders
        .into_iter()
        .find(|&e| e != slider_a)
        .expect("replacement sfx slider");

    assert_eq!(
        app.world()
            .get::<crate::scene::widgets::InputControl>(slider_a)
            .unwrap()
            .drag,
        None,
        "retired slider A must relinquish drag ownership"
    );
    assert_eq!(
        app.world()
            .get::<crate::scene::widgets::InputControl>(slider_b)
            .unwrap()
            .drag,
        None,
        "distinct same-site slider B must NOT inherit slider A's active drag"
    );

    app.world_mut().entity_mut(slider_b).insert((
        ComputedNode {
            size: Vec2::new(100.0, 20.0),
            inverse_scale_factor: 1.0,
            ..default()
        },
        UiGlobalTransform::from(bevy::math::Affine2::from_translation(Vec2::new(50.0, 10.0))),
    ));
    let release_loc = Location {
        target,
        position: Vec2::new(60.0, 10.0),
    };
    app.world_mut().write_message(PointerInput::new(
        PointerId::Mouse,
        release_loc.clone(),
        PointerAction::Move {
            delta: Vec2::new(20.0, 0.0),
        },
    ));
    app.world_mut().write_message(PointerInput::new(
        PointerId::Mouse,
        release_loc.clone(),
        PointerAction::Release(PointerButton::Primary),
    ));
    app.world_mut().write_message(PointerRelease {
        entity: slider_a,
        pointer: Pointer::new(PointerId::Mouse, release_loc),
        button: PointerButton::Primary,
        hit,
    });
    app.update();

    let callbacks: Vec<_> = app
        .world_mut()
        .resource_mut::<Messages<crate::scene::widgets::UiCallbackRequest>>()
        .drain()
        .collect();
    assert!(
        callbacks.is_empty(),
        "cancelled drag across distinct same-site slider replacement must fire zero onChange/onCommit callbacks (got {})",
        callbacks.len()
    );
}

#[test]
fn slider_drag_matching_follows_item_identity_on_reorder_and_clears_ambiguous_duplicates() {
    let evaluate = |source: &str| {
        evaluate_ui_component_named_with_args(
            "memory://slider_list.hks",
            source,
            UiContext::default(),
            &TextureCatalog::default(),
            &TermCatalog::default(),
            &[StoredValue::Map(BTreeMap::new())],
        )
        .expect("slider list evaluates")
    };
    let spawn = |app: &mut App, spec: &ScreenSpec| -> Entity {
        let server = app.world().resource::<AssetServer>().clone();
        let fonts = UiFonts {
            regular: Handle::default(),
            _fonts: vec![],
        };
        let style = UiStyle::default();
        let spawned = spawn_screen_ui(
            &mut app.world_mut().commands(),
            &server,
            &fonts,
            &style,
            spec,
            true,
        );
        app.world_mut().flush();
        spawned.root
    };
    let collect_sliders = |world: &World, roots: &[Entity]| -> Vec<Entity> {
        let mut out = Vec::new();
        let mut stack: Vec<Entity> = roots.iter().rev().copied().collect();
        while let Some(e) = stack.pop() {
            if world.get::<crate::scene::widgets::InputControl>(e).is_some() {
                out.push(e);
            }
            if let Some(children) = world.get::<Children>(e) {
                for child in children.iter().rev() {
                    stack.push(child);
                }
            }
        }
        out
    };

    // 1. Captured item identity ("bgm", "sfx", "voice"): reordering ["bgm", "sfx", "voice"]
    //    to ["voice", "sfx"] transfers drag onto "sfx" (index 1), never by stale index or wrong item.
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
        .init_asset::<Image>();
    let reordered_spec = evaluate(
        r#"
        global var reordered: Bool = false
        global var lastChannel: String = ""
        fn rowSlider(channel: String, v: Float) -> UiNode {
            slider(v, 0.0, 1.0)
                .onChange { next: Float -> lastChannel = channel }
                .onCommit { next: Float -> lastChannel = channel }
        }
        box {
            if !reordered {
                rowSlider("bgm", 0.2)
                rowSlider("sfx", 0.6)
                rowSlider("voice", 0.9)
            } else {
                rowSlider("voice", 0.9)
                rowSlider("bgm", 0.2)
                rowSlider("sfx", 0.6)
            }
        }
        "#,
    );
    let root = spawn(&mut app, &reordered_spec);
    let initial_sliders = collect_sliders(app.world(), &[root]);
    assert_eq!(initial_sliders.len(), 3);
    // Start dragging "sfx" (index 1 in initial order; moves to index 2 after reorder).
    app.world_mut()
        .get_mut::<crate::scene::widgets::InputControl>(initial_sliders[1])
        .unwrap()
        .drag = Some(bevy::picking::pointer::PointerId::Mouse);

    let mut local = app
        .world()
        .get::<crate::scene::widgets::UiLocalState>(root)
        .unwrap()
        .0
        .clone();
    let key = local
        .keys()
        .find(|k| k.ends_with("reordered"))
        .unwrap()
        .clone();
    local.insert(key, hiraku_script::Value::Bool(true));
    let next_spec = reordered_spec
        .composition
        .as_ref()
        .unwrap()
        .render(&local, &TextureCatalog::default(), &TermCatalog::default())
        .unwrap();
    let next_children = {
        let server = app.world().resource::<AssetServer>().clone();
        let fonts = UiFonts {
            regular: Handle::default(),
            _fonts: vec![],
        };
        let style = UiStyle::default();
        let mut handles = Vec::new();
        let next = build_screen_ui_children(
            &mut app.world_mut().commands(),
            root,
            &server,
            None,
            &fonts,
            &style,
            &next_spec,
            &mut handles,
        );
        app.world_mut().flush();
        next
    };
    crate::scene::widgets::preserve_slider_drags(app.world_mut(), root, &next_children);
    let next_sliders = collect_sliders(app.world(), &next_children);
    assert_eq!(next_sliders.len(), 3);
    assert_eq!(
        app.world()
            .get::<crate::scene::widgets::InputControl>(initial_sliders[1])
            .unwrap()
            .drag,
        None
    );
    assert_eq!(
        app.world()
            .get::<crate::scene::widgets::InputControl>(next_sliders[0])
            .unwrap()
            .drag,
        None
    );
    assert_eq!(
        app.world()
            .get::<crate::scene::widgets::InputControl>(next_sliders[1])
            .unwrap()
            .drag,
        None
    );
    assert_eq!(
        app.world()
            .get::<crate::scene::widgets::InputControl>(next_sliders[2])
            .unwrap()
            .drag,
        Some(bevy::picking::pointer::PointerId::Mouse),
        "drag must follow captured `sfx` identity to its new reordered slot"
    );

    // 2. Ambiguous duplicate sliders without distinct item captures clear safely rather
    //    than guessing by positional index across list insertion/reorder.
    let dup_spec = evaluate(
        r#"
        global var lastVal: Float = 0.0
        fn anonSlider(v: Float) -> UiNode {
            slider(v, 0.0, 1.0).onChange { next: Float -> lastVal = next }
        }
        box {
            anonSlider(0.2)
            anonSlider(0.8)
        }
        "#,
    );
    let dup_root = spawn(&mut app, &dup_spec);
    let dup_old = collect_sliders(app.world(), &[dup_root]);
    assert_eq!(dup_old.len(), 2);
    app.world_mut()
        .get_mut::<crate::scene::widgets::InputControl>(dup_old[0])
        .unwrap()
        .drag = Some(bevy::picking::pointer::PointerId::Mouse);
    let dup_next_children = {
        let server = app.world().resource::<AssetServer>().clone();
        let fonts = UiFonts {
            regular: Handle::default(),
            _fonts: vec![],
        };
        let style = UiStyle::default();
        let mut handles = Vec::new();
        let next = build_screen_ui_children(
            &mut app.world_mut().commands(),
            dup_root,
            &server,
            None,
            &fonts,
            &style,
            &dup_spec,
            &mut handles,
        );
        app.world_mut().flush();
        next
    };
    crate::scene::widgets::preserve_slider_drags(app.world_mut(), dup_root, &dup_next_children);
    let dup_next = collect_sliders(app.world(), &dup_next_children);
    assert!(
        dup_old
            .iter()
            .chain(dup_next.iter())
            .all(|&e| {
                app.world()
                    .get::<crate::scene::widgets::InputControl>(e)
                    .unwrap()
                    .drag
                    .is_none()
            }),
        "ambiguous duplicate sliders must clear drag cleanly instead of transferring by ordinal"
    );
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn consecutive_ui_opens_separated_by_async_native_io_retain_handoff_until_replacement_or_wait_boundary() {
    const CHILD_ENV: &str = "HIRAKU_SCREEN_HANDOFF_NATIVE_IO_CHILD";
    let exact_test = "scene::screen_ui::tests::consecutive_ui_opens_separated_by_async_native_io_retain_handoff_until_replacement_or_wait_boundary";
    if std::env::var(CHILD_ENV).ok().as_deref() != Some("1") {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", exact_test, "--nocapture", "--test-threads=1"])
            .env(CHILD_ENV, "1")
            .status()
            .expect("spawn isolated native IO handoff test");
        assert!(status.success(), "isolated native IO handoff child test failed");
        return;
    }

    use crate::{
        scene::{
            DialogueHistoryState, DialogueState, SceneChoiceState, SceneSharedState,
            drive_story_runtime, poll_story_completions, process_script_commands,
        },
        script::story::{StoryRuntime, compile_story_program},
        vfs::{HdpArchiveStore, HdpVfs, VfsResource},
    };
    use hiraku_hdp::{Archive, PackOptions, PackageBuilder};
    use std::{
        path::PathBuf,
        sync::{Arc, mpsc},
    };

    struct TempWorkspaceGuard {
        root: PathBuf,
        previous: PathBuf,
    }
    impl Drop for TempWorkspaceGuard {
        fn drop(&mut self) {
            let _ = futures_lite::future::block_on(hiraku_storage::wait_for_durability());
            hiraku_storage::set_runtime_waker(None);
            let _ = std::env::set_current_dir(&self.previous);
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    let storage_dir =
        std::env::temp_dir().join(format!("hiraku-handoff-io-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(storage_dir.join("saves")).unwrap();
    let previous_dir = std::env::current_dir().unwrap();
    std::env::set_current_dir(&storage_dir).unwrap();
    let _workspace_guard = TempWorkspaceGuard {
        root: storage_dir.clone(),
        previous: previous_dir,
    };
    let profile = hiraku_storage::BufferedStorage::new(
        storage_dir.join("saves"),
        "hiraku.profile.bhson",
        "bhson",
    );
    let slots =
        hiraku_storage::BufferedStorage::new(storage_dir.join("saves"), "hiraku.save", "sav");
    hiraku_storage::initialize_runtime("handoff-native-io-test", vec![profile, slots]);
    bevy::tasks::IoTaskPool::get_or_init(|| {
        bevy::tasks::TaskPoolBuilder::new()
            .num_threads(1)
            .thread_name("handoff-native-io-pool".into())
            .build()
    });

    let build_vfs = |startup_source: &[u8]| -> HdpVfs {
        let mut pkg = PackageBuilder::new();
        pkg.add_file("settings.hson", br#".{ startup: "startup.hks" }"#)
            .unwrap();
        pkg.add_file("startup.hks", startup_source).unwrap();
        pkg.add_file(
            "ui/first.hks",
            br#"@:context(modal: Modal<Unit, Unit>) global fn main() -> UiNode { box { button { text("FIRST") }.onClick { modal.closer.close(()) } } }"#,
        )
        .unwrap();
        pkg.add_file(
            "ui/second.hks",
            br#"@:context(modal: Modal<Unit, Unit>) global fn main() -> UiNode { box { button { text("SECOND") }.onClick { modal.closer.close(()) } } }"#,
        )
        .unwrap();
        pkg.add_file(
            "ui/dialogue.hks",
            br#"global fn main() -> UiNode { box { text(dialogue.text) } }"#,
        )
        .unwrap();
        let built = pkg.build(PackOptions::default()).unwrap();
        let archive = Archive::from_bytes(Arc::<[u8]>::from(built.volumes[0].clone())).unwrap();
        let store = HdpArchiveStore::default();
        store
            .publish(Arc::new(archive), PathBuf::from("handoff_test.hdp"))
            .unwrap();
        HdpVfs::new_with_config_and_store(
            "unused",
            "hdp://handoff_test.hdp/settings.hson",
            "startup.hks",
            store,
        )
    };

    let hold_io_pool = || {
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let task = bevy::tasks::IoTaskPool::get().spawn(async move {
            started_tx.send(()).unwrap();
            let _ = release_rx.recv();
        });
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("single-thread IoTaskPool blocker started");
        (release_tx, task)
    };

    // Case A: Consecutive `ui.open` calls separated by async `profile.write(...)`.
    let vfs = build_vfs(
        br#"
        ui.set(roles.dialogue, @ui.dialogue.main)
        ui.open(@ui.first.main, ())
        profile.write("lang_chosen", true)
        ui.open(@ui.second.main, ())
        "#,
    );
    let program = compile_story_program(&vfs, "hdp://handoff_test.hdp/startup.hks").unwrap();
    let story = StoryRuntime::new(program).unwrap();

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
        .init_asset::<Image>()
        .init_asset::<Shader>()
        .init_asset::<Mesh>()
        .init_asset::<crate::render::character_part::AlphaMaskMaterial>()
        .init_asset::<crate::render::character_part::MultiplyMaterial>()
        .init_asset::<crate::render::world_sprite::WorldSpriteMaterial>()
        .insert_resource(VfsResource(Arc::new(vfs)))
        .insert_resource(crate::HirakuCanvas {
            image: Handle::default(),
            size: UVec2::new(1280, 720),
        })
        .insert_resource(UiFonts {
            regular: Handle::default(),
            _fonts: vec![],
        })
        .init_resource::<UiStyle>()
        .init_resource::<TextureCatalog>()
        .init_resource::<TermCatalog>()
        .init_resource::<AudioCatalog>()
        .init_resource::<crate::character::CharacterCatalog>()
        .init_resource::<crate::movie::MovieCatalog>()
        .init_resource::<crate::dependencies::ScriptDependencies>()
        .init_resource::<UserSettings>()
        .init_resource::<UiModels>()
        .init_resource::<ScreenUiState>()
        .init_resource::<OverlayUiState>()
        .init_resource::<SceneSharedState>()
        .init_resource::<DialogueState>()
        .init_resource::<DialogueHistoryState>()
        .init_resource::<SceneChoiceState>()
        .init_resource::<crate::scene::FrontendState>()
        .init_resource::<crate::scene::StageState>()
        .init_resource::<crate::scene::VoiceState>()
        .init_resource::<crate::scene::PendingCharacterShows>()
        .init_resource::<crate::scene::PendingWaits>()
        .init_resource::<crate::scene::AnimationState>()
        .init_resource::<crate::scene::PendingAnimationCancels>()
        .init_resource::<crate::scene::PendingMovieWaits>()
        .init_resource::<crate::scene::PendingScriptCommands>()
        .init_resource::<crate::scene::save_preview::SavePreview>()
        .init_resource::<crate::render::camera::CameraState>()
        .init_resource::<crate::render::camera::CameraTweenState>()
        .init_resource::<crate::render::camera::CameraShakeState>()
        .init_resource::<crate::runtime_control::RuntimeControlStatus>()
        .init_resource::<crate::runtime_control::RuntimeExitPolicy>()
        .init_resource::<hiraku_video::VideoPlayer>()
        .init_resource::<ScriptRuntimeState>()
        .add_message::<bevy::app::AppExit>()
        .add_message::<crate::runtime_control::RuntimeExitRequested>()
        .add_message::<ScriptResponseMessage>()
        .add_message::<bevy::window::RequestRedraw>()
        .add_systems(
            Update,
            (
                cleanup_stale_screen_ui,
                poll_story_completions,
                drive_story_runtime,
                process_script_commands,
                retire_unclaimed_handoff_screen_ui,
            )
                .chain(),
        );
    app.world_mut()
        .resource_mut::<ScriptRuntimeState>()
        .start_story(story);

    // Wait until the first `ui.open(@ui.first.main)` mounts and becomes active.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while app.world().resource::<ScreenUiState>().active_root.is_none() {
        assert!(std::time::Instant::now() < deadline, "first ui.open did not mount");
        std::thread::sleep(Duration::from_millis(5));
        app.update();
    }
    // Clear headless initial save_preview capture & RuntimeActivity so we can verify handoff doesn't re-capture.
    *app.world_mut()
        .resource_mut::<crate::scene::save_preview::SavePreview>() = Default::default();
    let first_root = app.world().resource::<ScreenUiState>().active_root.unwrap();

    // Hold the single IoTaskPool worker so `profile.write("lang_chosen", true)` stays suspended in NativeIo!
    let (release_io, blocker_task) = hold_io_pool();

    // Close the first modal with `retain_for_handoff = true`.
    {
        let mut system_state: bevy::ecs::system::SystemState<(
            Commands,
            ResMut<ScreenUiState>,
            MessageWriter<ScriptResponseMessage>,
        )> = bevy::ecs::system::SystemState::new(app.world_mut());
        {
            let (mut commands, mut screen, mut responses) =
                system_state.get_mut(app.world_mut()).unwrap();
            crate::scene::ui_visuals::finish(
                &mut commands,
                &mut screen,
                &mut responses,
                crate::script::ui::UiPayload::unit(),
                false,
                None,
                true,
            );
        }
        system_state.apply(app.world_mut());
    }

    // Step multiple ECS frames while `profile.write` is genuinely in-flight:
    // `response_inbox` is empty AND `has_pending_screen_ui()` is false, yet `handoff_root`
    // MUST stay alive without any blank frame!
    for _ in 0..3 {
        app.update();
        let runtime = app.world().resource::<ScriptRuntimeState>();
        assert!(runtime.response_inbox.is_empty());
        assert!(runtime.story().unwrap().has_pending_native_io());
        assert!(
            !app.world()
                .resource::<crate::scene::PendingScriptCommands>()
                .has_pending_screen_ui()
        );
        assert_eq!(
            app.world().resource::<ScreenUiState>().handoff_root,
            Some(first_root),
            "handoff_root must survive across async NativeIo between consecutive ui.open calls"
        );
        assert!(app.world().get_entity(first_root).is_ok());
    }

    // Release the IO worker: `profile.write` completes, `@ui.second.main` prepares and mounts,
    // claiming `first_root` seamlessly with zero save-preview recapture.
    let _ = release_io.send(());
    futures_lite::future::block_on(blocker_task);

    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while app.world().resource::<ScreenUiState>().active_root.is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "second ui.open did not mount after NativeIo completed"
        );
        // At every intermediate frame until active_root promotes, at least one modal root is alive!
        let state = app.world().resource::<ScreenUiState>();
        assert!(
            state.has_modal(),
            "screen transition across NativeIo must never expose a frame without a modal root"
        );
        std::thread::sleep(Duration::from_millis(5));
        app.update();
    }
    let second_root = app.world().resource::<ScreenUiState>().active_root.unwrap();
    assert_ne!(second_root, first_root);
    assert_eq!(app.world().resource::<ScreenUiState>().handoff_root, None);
    assert!(
        app.world()
            .resource::<crate::scene::save_preview::SavePreview>()
            .capture
            .is_none(),
        "handoff across NativeIo must not trigger a spurious black-frame save preview capture"
    );

    // Case B: `ui.open` -> async `profile.write` -> real non-screen dialogue wait boundary ("Hello"):
    // `handoff_root` stays alive during `profile.write`, then retires as soon as dialogue wait is reached!
    let vfs_b = build_vfs(
        br#"
        ui.set(roles.dialogue, @ui.dialogue.main)
        ui.open(@ui.first.main, ())
        profile.write("after_modal", true)
        "Reached real dialogue wait"
        "#,
    );
    let program_b = compile_story_program(&vfs_b, "hdp://handoff_test.hdp/startup.hks").unwrap();
    app.world_mut().insert_resource(VfsResource(Arc::new(vfs_b)));
    {
        let mut system_state: bevy::ecs::system::SystemState<(Commands, ResMut<ScreenUiState>)> =
            bevy::ecs::system::SystemState::new(app.world_mut());
        {
            let (mut commands, mut state) = system_state.get_mut(app.world_mut()).unwrap();
            clear_screen_ui(&mut commands, &mut state);
        }
        system_state.apply(app.world_mut());
    }
    app.world_mut()
        .resource_mut::<ScriptRuntimeState>()
        .start_story(StoryRuntime::new(program_b).unwrap());

    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while app.world().resource::<ScreenUiState>().active_root.is_none() {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
        app.update();
    }
    let modal_b = app.world().resource::<ScreenUiState>().active_root.unwrap();
    *app.world_mut()
        .resource_mut::<crate::scene::save_preview::SavePreview>() = Default::default();

    let (release_io_b, blocker_task_b) = hold_io_pool();
    {
        let mut system_state: bevy::ecs::system::SystemState<(
            Commands,
            ResMut<ScreenUiState>,
            MessageWriter<ScriptResponseMessage>,
        )> = bevy::ecs::system::SystemState::new(app.world_mut());
        {
            let (mut commands, mut screen, mut responses) =
                system_state.get_mut(app.world_mut()).unwrap();
            crate::scene::ui_visuals::finish(
                &mut commands,
                &mut screen,
                &mut responses,
                crate::script::ui::UiPayload::unit(),
                false,
                None,
                true,
            );
        }
        system_state.apply(app.world_mut());
    }
    app.update();
    assert_eq!(
        app.world().resource::<ScreenUiState>().handoff_root,
        Some(modal_b),
        "handoff_root stays alive while NativeIo before dialogue is still pending"
    );

    let _ = release_io_b.send(());
    futures_lite::future::block_on(blocker_task_b);

    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while app.world().resource::<ScreenUiState>().handoff_root.is_some() {
        assert!(
            std::time::Instant::now() < deadline,
            "handoff_root must retire once story reaches dialogue wait boundary"
        );
        std::thread::sleep(Duration::from_millis(5));
        app.update();
    }
    assert!(app.world().get_entity(modal_b).is_err());
}

#[test]
fn recomposition_preserves_unrelated_sibling_keyframe_clocks_and_finished_entrances() {
    use crate::scene::ui_keyframes::{Opacity, UiKeyframes, UiKeyframesFinished};
    let model = |hover| {
        StoredValue::Map(BTreeMap::from([("visible".into(), StoredValue::Bool(hover))]))
    };
    let screen = evaluate_ui_component_named_with_args(
        "memory://title.hks",
        r#"box {
            text("Logo").keyframes([.rect(0s, 0.0, 0.0, 100.0, 100.0, 0.0), .rect(1s, 100.0, 0.0, 100.0, 100.0, 1.0)])
            text("Loop").keyframes([.rect(0s, 0.0, 0.0, 10.0, 10.0, 0.0), .rect(2s, 20.0, 0.0, 10.0, 10.0, 1.0)]).repeatKeyframes()
            if dialogue.visible { text("Hover").keyframes([.rect(0s, 0.0, 0.0, 10.0, 10.0, 0.0), .rect(1s, 0.0, 50.0, 10.0, 10.0, 1.0)]) }
        }"#,
        UiContext::new(BTreeMap::from([("dialogue".into(), model(false))])),
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[StoredValue::Map(BTreeMap::new())],
    )
    .expect("keyframed title UI is valid");
    let renderer = screen.composition.expect("composition");
    let mut app = App::new();
    app.add_plugins((bevy::app::TaskPoolPlugin::default(), bevy::asset::AssetPlugin::default()))
        .init_resource::<Time>()
        .init_resource::<TextureCatalog>()
        .init_resource::<TermCatalog>()
        .init_resource::<UiStyle>()
        .init_resource::<UiModels>()
        .init_resource::<crate::input::HirakuTextFocus>()
        .insert_resource(UiFonts { regular: Handle::default(), _fonts: vec![] })
        .add_systems(
            Update,
            (recompose_screen_ui, crate::scene::ui_keyframes::tick, animate_screen_ui).chain(),
        );
    app.world_mut().spawn((
        Node::default(),
        crate::scene::widgets::UiLocalState(renderer.globals.clone()),
        ScreenComposition { rendered: renderer.globals.clone(), renderer },
    ));
    let find = |app: &mut App, label: &str| {
        let mut query = app.world_mut().query::<(Entity, &Text)>();
        query
            .iter(app.world())
            .find(|(_, text)| text.0 == label)
            .map(|(entity, _)| entity)
            .unwrap_or_else(|| panic!("`{label}` is mounted"))
    };
    // The animated node may wrap the text itself.
    let find = |app: &mut App, label: &str| {
        let mut entity = find(app, label);
        while app.world().get::<Opacity>(entity).is_none() {
            entity = app.world().get::<ChildOf>(entity)
                .unwrap_or_else(|| panic!("`{label}` has an animated ancestor"))
                .parent();
        }
        entity
    };
    let pose = |app: &App, entity: Entity| {
        (
            app.world().get::<Node>(entity).unwrap().left,
            app.world().get::<Opacity>(entity).unwrap().0,
            app.world().get::<UiKeyframes>(entity).map(UiKeyframes::elapsed),
        )
    };
    let advance = |app: &mut App, millis| {
        app.world_mut().resource_mut::<Time>().advance_by(Duration::from_millis(millis));
        app.update();
    };
    let hover = |app: &mut App, value| {
        // `Time` keeps its last delta until advanced again; rebuild at a still clock.
        app.world_mut().resource_mut::<Time>().advance_by(Duration::ZERO);
        app.world_mut().resource_mut::<UiModels>().set("dialogue", model(value));
        app.update();
    };

    hover(&mut app, true);
    advance(&mut app, 600);
    let (logo, looping) = (find(&mut app, "Logo"), find(&mut app, "Loop"));
    assert_eq!(pose(&app, logo), (px(60.0), 0.6, Some(0.6)));

    // An unrelated structural change rebuilds the tree mid-animation.
    hover(&mut app, false);
    let (rebuilt_logo, rebuilt_loop) = (find(&mut app, "Logo"), find(&mut app, "Loop"));
    assert_ne!(rebuilt_logo, logo, "recomposition spawned a new node");
    assert_ne!(rebuilt_loop, looping);
    assert_eq!(pose(&app, rebuilt_logo), (px(60.0), 0.6, Some(0.6)), "logo kept its clock");
    assert_eq!(
        app.world().get::<UiKeyframes>(rebuilt_loop).map(UiKeyframes::elapsed),
        Some(0.6),
        "repeating siblings keep their phase"
    );

    advance(&mut app, 600);
    let logo = find(&mut app, "Logo");
    assert_eq!(pose(&app, logo), (px(100.0), 1.0, None));
    assert!(app.world().get::<UiKeyframesFinished>(logo).is_some());

    // A finished one-shot entrance never replays after another rebuild,
    // while a genuinely new node still starts from the beginning.
    hover(&mut app, true);
    let settled = find(&mut app, "Logo");
    assert_ne!(settled, logo);
    assert_eq!(pose(&app, settled).0, px(100.0));
    assert_eq!(pose(&app, settled).1, 1.0);
    let entering = find(&mut app, "Hover");
    assert_eq!(pose(&app, entering).2, Some(0.0), "new branch content plays its entrance");
    advance(&mut app, 100);
    assert_eq!(pose(&app, settled), (px(100.0), 1.0, None), "no replay from t = 0");
    assert!(app.world().get::<UiKeyframesFinished>(settled).is_some());
    let elapsed = app.world().get::<UiKeyframes>(entering).map(UiKeyframes::elapsed).unwrap();
    assert!((elapsed - 0.1).abs() < 1e-6);
}

#[test]
fn image_button_and_slider_preserve_reactive_visibility_and_ignore_clicks_when_hidden() {
    use bevy::{
        camera::NormalizedRenderTarget,
        picking::{
            backend::HitData,
            pointer::{Location, PointerId},
        },
    };
    let catalog = test_panel_texture_catalog();
    let screen = evaluate_ui_component_named_with_args(
        "memory://visibility.hks",
        r#"global var shown: Bool = false
           global var clicked: Int = 0
           box {
               button { image("panel") }.visible(shown).onClick { clicked = clicked + 1 }
               slider(0.5, 0.0, 1.0).visible(shown).onChange { v: Float -> () }
           }"#,
        UiContext::default(),
        &catalog,
        &TermCatalog::default(),
        &[StoredValue::Map(BTreeMap::new())],
    )
    .expect("reactive visibility on image button and slider compiles");

    assert_eq!(screen.root_children().len(), 2);
    let crate::ui::ScreenNode::ImageButton(img_btn) = &screen.root_children()[0] else {
        panic!("expected collapsed ScreenNode::ImageButton");
    };
    assert!(img_btn.layout.hidden, "initial `shown == false` hides ImageButton");
    assert!(
        img_btn.layout.reactive_visibility.is_some(),
        "collapsing `button {{ image(...) }}` must preserve `reactive_visibility`"
    );
    let crate::ui::ScreenNode::Input(slider_spec) = &screen.root_children()[1] else {
        panic!("expected ScreenNode::Input for slider");
    };
    assert!(slider_spec.layout.hidden, "initial `shown == false` hides slider");
    assert!(
        slider_spec.layout.reactive_visibility.is_some(),
        "materializing `slider` must preserve `reactive_visibility`"
    );

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
        .init_asset::<Image>()
        .init_asset::<hiraku_video::VideoAsset>()
        .init_resource::<hiraku_video::VideoPlayer>()
        .init_resource::<crate::scene::PendingMovieWaits>()
        .insert_resource(catalog)
        .init_resource::<TermCatalog>()
        .init_resource::<crate::scene::save_preview::SavePreview>()
        .insert_resource(crate::vfs::VfsResource(
            crate::vfs::HdpVfs::new_with_config_and_store(
                std::path::PathBuf::new(),
                "settings.hson",
                "startup.hks",
                crate::vfs::HdpArchiveStore::default(),
            )
            .into(),
        ))
        .init_resource::<crate::scene::SceneSharedState>()
        .init_resource::<ScriptRuntimeState>()
        .init_resource::<crate::scene::FrontendState>()
        .init_resource::<UserSettings>()
        .init_resource::<UiModels>()
        .init_resource::<UiStyle>()
        .init_resource::<crate::scene::DialogueHistoryState>()
        .init_resource::<crate::scene::StageState>()
        .init_resource::<crate::scene::PendingWaits>()
        .init_resource::<crate::scene::PendingScriptCommands>()
        .init_resource::<crate::scene::DialogueState>()
        .init_resource::<crate::scene::SceneChoiceState>()
        .init_resource::<ScreenUiState>()
        .init_resource::<OverlayUiState>()
        .init_resource::<crate::scene::AnimationState>()
        .init_resource::<crate::scene::VoiceState>()
        .init_resource::<crate::scene::PendingCharacterShows>()
        .insert_resource(UiFonts {
            regular: Handle::default(),
            _fonts: vec![],
        })
        .add_message::<bevy::window::RequestRedraw>()
        .add_message::<UiEffectMessage>()
        .add_message::<ScriptResponseMessage>()
        .add_message::<PointerClick>()
        .add_message::<crate::scene::widgets::UiCallbackRequest>()
        .add_systems(
            Update,
            (
                update_ui_reactive_bindings,
                crate::scene::runtime_menu::handle_runtime_menu_buttons,
            )
                .chain(),
        );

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
    app.world_mut().resource_mut::<ScreenUiState>().active_root = Some(spawned.root);

    let btn_entity = {
        let mut q = app.world_mut().query_filtered::<Entity, With<ScreenUiImageButton>>();
        q.single(app.world()).expect("spawned ScreenUiImageButton")
    };
    let slider_entity = {
        let mut q = app.world_mut().query_filtered::<Entity, With<crate::scene::widgets::InputControl>>();
        q.single(app.world()).expect("spawned slider InputControl")
    };
    assert_eq!(*app.world().get::<Visibility>(btn_entity).unwrap(), Visibility::Hidden);
    assert!(app.world().get::<crate::ui::UiReactiveVisibilityBinding>(btn_entity).is_some());
    assert_eq!(*app.world().get::<Visibility>(slider_entity).unwrap(), Visibility::Hidden);
    assert!(app.world().get::<crate::ui::UiReactiveVisibilityBinding>(slider_entity).is_some());

    let click_button = |app: &mut App| {
        let pointer = Pointer::new(
            PointerId::Custom(uuid::Uuid::from_u128(11)),
            Location {
                target: NormalizedRenderTarget::None { width: 100, height: 100 },
                position: Vec2::new(10.0, 10.0),
            },
        );
        app.world_mut().write_message(PointerClick {
            entity: btn_entity,
            pointer,
            button: PointerButton::Primary,
            hit: HitData {
                camera: btn_entity,
                depth: 0.0,
                position: None,
                normal: None,
                extra: None,
            },
            duration: Duration::from_millis(16),
            count: 1,
        });
        app.update();
    };
    let clicked_count = |app: &App| {
        let local = app
            .world()
            .get::<crate::scene::widgets::UiLocalState>(spawned.root)
            .expect("local state");
        local
            .0
            .iter()
            .find(|(k, _)| k.ends_with("clicked"))
            .map(|(_, v)| v.clone())
            .expect("clicked global")
    };

    // Clicking while hidden must NOT invoke `.onClick`.
    click_button(&mut app);
    assert_eq!(clicked_count(&app), hiraku_script::Value::Int(0));

    // Flip `shown` to true via local state -> reactive visibility reveals both controls -> click fires.
    {
        let mut local = app
            .world_mut()
            .get_mut::<crate::scene::widgets::UiLocalState>(spawned.root)
            .expect("local state");
        let shown_key = local
            .0
            .keys()
            .find(|k| k.ends_with("shown"))
            .cloned()
            .expect("shown global");
        local.0.insert(shown_key, hiraku_script::Value::Bool(true));
    }
    app.update();
    assert_eq!(*app.world().get::<Visibility>(btn_entity).unwrap(), Visibility::Inherited);
    assert_eq!(*app.world().get::<Visibility>(slider_entity).unwrap(), Visibility::Inherited);

    click_button(&mut app);
    assert_eq!(clicked_count(&app), hiraku_script::Value::Int(1));
}

#[test]
fn clicking_button_with_custom_children_does_not_panic_on_despawned_text_entity() {
    use bevy::{
        camera::NormalizedRenderTarget,
        picking::{
            backend::HitData,
            pointer::{Location, PointerId},
        },
    };
    let screen = evaluate_ui_component_named_with_args(
        "memory://custom_child_button_click.hks",
        r#"global var clicked: Int = 0
           box {
               button { row { text("Start") } }.onClick { clicked = clicked + 1 }
           }"#,
        UiContext::default(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[StoredValue::Map(BTreeMap::new())],
    )
    .expect("custom-child button screen compiles");

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
        .init_asset::<Image>()
        .init_asset::<hiraku_video::VideoAsset>()
        .init_resource::<hiraku_video::VideoPlayer>()
        .init_resource::<crate::scene::PendingMovieWaits>()
        .init_resource::<TextureCatalog>()
        .init_resource::<TermCatalog>()
        .init_resource::<crate::scene::save_preview::SavePreview>()
        .insert_resource(crate::vfs::VfsResource(
            crate::vfs::HdpVfs::new_with_config_and_store(
                std::path::PathBuf::new(),
                "settings.hson",
                "startup.hks",
                crate::vfs::HdpArchiveStore::default(),
            )
            .into(),
        ))
        .init_resource::<crate::scene::SceneSharedState>()
        .init_resource::<ScriptRuntimeState>()
        .init_resource::<crate::scene::FrontendState>()
        .init_resource::<UserSettings>()
        .init_resource::<UiModels>()
        .init_resource::<UiStyle>()
        .init_resource::<crate::scene::DialogueHistoryState>()
        .init_resource::<crate::scene::StageState>()
        .init_resource::<crate::scene::PendingWaits>()
        .init_resource::<crate::scene::PendingScriptCommands>()
        .init_resource::<crate::scene::DialogueState>()
        .init_resource::<crate::scene::SceneChoiceState>()
        .init_resource::<ScreenUiState>()
        .init_resource::<OverlayUiState>()
        .init_resource::<crate::scene::AnimationState>()
        .init_resource::<crate::scene::VoiceState>()
        .init_resource::<crate::scene::PendingCharacterShows>()
        .insert_resource(UiFonts {
            regular: Handle::default(),
            _fonts: vec![],
        })
        .add_message::<bevy::window::RequestRedraw>()
        .add_message::<UiEffectMessage>()
        .add_message::<ScriptResponseMessage>()
        .add_message::<PointerClick>()
        .add_message::<crate::scene::widgets::UiCallbackRequest>()
        .add_systems(
            Update,
            (
                handle_screen_buttons,
                crate::scene::runtime_menu::handle_runtime_menu_buttons,
                update_ui_reactive_bindings,
            )
                .chain(),
        );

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
    app.world_mut().resource_mut::<ScreenUiState>().active_root = Some(spawned.root);

    let (btn_entity, text_entity) = {
        let mut q = app.world_mut().query::<(Entity, &ScreenUiButton)>();
        let (entity, button) = q.single(app.world()).expect("spawned ScreenUiButton");
        (entity, button.text_entity)
    };
    assert!(
        text_entity.is_none(),
        "button with custom children must not retain a despawned synthetic text_entity"
    );

    let pointer = Pointer::new(
        PointerId::Custom(uuid::Uuid::from_u128(42)),
        Location {
            target: NormalizedRenderTarget::None {
                width: 100,
                height: 100,
            },
            position: Vec2::new(10.0, 10.0),
        },
    );
    app.world_mut().write_message(PointerClick {
        entity: btn_entity,
        pointer,
        button: PointerButton::Primary,
        hit: HitData {
            camera: btn_entity,
            depth: 0.0,
            position: None,
            normal: None,
            extra: None,
        },
        duration: Duration::from_millis(16),
        count: 1,
    });
    app.update();

    let clicked = app
        .world()
        .get::<crate::scene::widgets::UiLocalState>(spawned.root)
        .expect("local state")
        .0
        .iter()
        .find(|(k, _)| k.ends_with("clicked"))
        .map(|(_, v)| v.clone())
        .expect("clicked global");
    assert_eq!(clicked, hiraku_script::Value::Int(1));
}

#[test]
fn same_frame_despawn_and_ui_commands_do_not_panic() {
    let mut app = App::new();
    app.init_resource::<Time>()
        .add_plugins((
            TaskPoolPlugin::default(),
            bevy::asset::AssetPlugin::default(),
        ))
        .init_asset::<Image>()
        .init_resource::<ScreenUiState>()
        .init_resource::<OverlayUiState>()
        .init_resource::<ScriptRuntimeState>()
        .init_resource::<crate::scene::PendingScriptCommands>()
        .init_resource::<crate::scene::focus::Selection>()
        .add_message::<ScriptResponseMessage>()
        .add_message::<bevy::window::RequestRedraw>()
        .add_systems(
            Update,
            (
                // Despawn tracked entities in the same schedule before/concurrently with
                // UI maintenance systems that queue commands against them.
                cleanup_stale_screen_ui,
                crate::scene::focus::invalidate_visuals,
                expire_overlays,
                crate::scene::ui_visuals::tick,
            ),
        );

    // 1) Overlay root expiring on the exact same tick its ContentTransition finishes.
    let old_child = app.world_mut().spawn_empty().id();
    let next_child = app.world_mut().spawn_empty().id();
    let transition_wrapper = app
        .world_mut()
        .spawn((
            crate::scene::ui_visuals::ScreenFade::new(Duration::from_millis(10)),
            crate::scene::ui_visuals::ContentTransition {
                previous: vec![old_child],
                images: Vec::new(),
            },
        ))
        .add_child(next_child)
        .id();
    let overlay_root = app
        .world_mut()
        .spawn((
            ScreenUiRoot,
            OverlayLifetime(Timer::new(Duration::from_millis(10), TimerMode::Once)),
        ))
        .add_children(&[old_child, transition_wrapper])
        .id();
    app.world_mut()
        .resource_mut::<OverlayUiState>()
        .roots
        .insert("toast".to_owned(), overlay_root);

    // 2) Pending + previous + focus targets already despawned before command flush.
    let dead_pending = app.world_mut().spawn(ScreenUiRoot).id();
    let dead_previous = app.world_mut().spawn(ScreenUiRoot).id();
    let dead_focus = app
        .world_mut()
        .spawn((Button, Outline::new(px(2), px(0), Color::WHITE), crate::scene::focus::KeyboardOutline))
        .id();
    app.world_mut().entity_mut(dead_pending).despawn();
    app.world_mut().entity_mut(dead_previous).despawn();
    app.world_mut().entity_mut(dead_focus).despawn();
    app.world_mut().resource_mut::<ScreenUiState>().pending_root = Some(crate::ui::PendingScreenRoot {
        entity: dead_pending,
        previous: Some(dead_previous),
        wait_images: Vec::new(),
        ready_frames_remaining: 0,
        done: None,
    });
    app.world_mut().resource_mut::<crate::scene::focus::Selection>().target = Some(dead_focus);

    // Advance time so both OverlayLifetime and ContentTransition finish on this tick.
    app.world_mut()
        .resource_mut::<Time>()
        .advance_by(Duration::from_millis(20));
    app.update();
    assert!(app.world().get_entity(overlay_root).is_err());
    assert!(app.world().get_entity(transition_wrapper).is_err());
    // R2-P2-1: Dead pending root must NEVER be promoted to active_root / waiting,
    // and dead previous root must not remain in stale_roots.
    let screen_state = app.world().resource::<ScreenUiState>();
    assert_eq!(screen_state.active_root, None);
    assert!(screen_state.pending_root.is_none());
    assert_eq!(screen_state.waiting, None);
    assert!(screen_state.stale_roots.is_empty());
}

#[test]
fn r2_p2_1_dead_pending_root_is_never_promoted_and_restores_live_stacked_modal() {
    let mut app = App::new();
    app.init_resource::<Time>()
        .add_plugins((
            TaskPoolPlugin::default(),
            bevy::asset::AssetPlugin::default(),
        ))
        .init_asset::<Image>()
        .init_resource::<ScreenUiState>()
        .init_resource::<OverlayUiState>()
        .init_resource::<ScriptRuntimeState>()
        .init_resource::<crate::scene::PendingScriptCommands>()
        .add_message::<bevy::window::RequestRedraw>()
        .add_systems(Update, cleanup_stale_screen_ui);

    let stacked_live = app
        .world_mut()
        .spawn((ScreenUiRoot, Visibility::Hidden, GlobalZIndex(0)))
        .id();
    let dead_pending = app.world_mut().spawn(ScreenUiRoot).id();
    let live_previous = app.world_mut().spawn(ScreenUiRoot).id();
    app.world_mut().entity_mut(dead_pending).despawn();

    let stacked_req = ScriptRequestId(10);
    let pending_req = ScriptRequestId(11);
    {
        let mut state = app.world_mut().resource_mut::<ScreenUiState>();
        state.stack.push((stacked_live, Some(stacked_req)));
        state.pending_root = Some(crate::ui::PendingScreenRoot {
            entity: dead_pending,
            previous: Some(live_previous),
            wait_images: Vec::new(),
            ready_frames_remaining: 0,
            done: Some(pending_req),
        });
    }

    app.update();

    let state = app.world().resource::<ScreenUiState>();
    assert_eq!(
        state.active_root,
        Some(stacked_live),
        "live stacked modal should be restored instead of promoting dead pending root"
    );
    assert_eq!(state.waiting, Some(stacked_req));
    assert!(state.pending_root.is_none());
    assert!(state.stale_roots.is_empty());
    assert!(
        app.world().get_entity(live_previous).is_err(),
        "live previous root replaced by dead pending should be despawned cleanly"
    );
    assert_eq!(
        *app.world().get::<Visibility>(stacked_live).unwrap(),
        Visibility::Inherited
    );
}

#[test]
fn same_frame_despawn_of_keyframe_and_widget_targets_does_not_panic() {
    let mut app = App::new();
    app.init_resource::<Time>()
        .add_plugins((
            TaskPoolPlugin::default(),
            bevy::asset::AssetPlugin::default(),
        ))
        .init_asset::<Image>()
        .init_asset::<crate::render::ui_quad::UiQuadMaterial>()
        .init_resource::<UiModels>()
        .init_resource::<ScriptRuntimeState>()
        .add_message::<bevy::window::RequestRedraw>();

    let keyframe_entity = app
        .world_mut()
        .spawn((
            Node::default(),
            crate::scene::ui_keyframes::Opacity(1.0),
            ImageNode::default(),
            crate::scene::ui_keyframes::UiKeyframes::test_projected(vec![
                crate::ui::UiKeyframe::Quad(0.0, 0.0, 0.0, 100.0, 0.0, 0.0, 50.0, 1.0),
            ]),
        ))
        .id();
    let despawn_target = keyframe_entity;
    app.add_systems(
        Update,
        (
            crate::scene::ui_keyframes::tick,
            move |mut commands: Commands| {
                commands.entity(despawn_target).try_despawn();
            },
        )
            .chain(),
    );
    // Despawn BEFORE flush while `ui_keyframes::tick` queued remove::<ImageNode> + insert(MaterialNode).
    app.world_mut().entity_mut(keyframe_entity).despawn();
    app.update();
    assert!(app.world().get_entity(keyframe_entity).is_err());
}
