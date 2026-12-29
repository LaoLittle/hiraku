//! Release-gate regression tests for the Hiraku 0.5.0 Clean-Slate UI Layout RFC
//! covering P0-1..P0-8 and P1-1..P1-4 contracts.

use super::*;
use crate::{
    glossary::TermCatalog,
    scene::save_preview::SavePreviewCache,
    script::ui::{UiContext, evaluate_ui_component_named_with_args},
    state::StoredValue,
    texture::TextureCatalog,
    ui::{
        ContentFit, Length, ScreenNode, ScreenSpec, UiImageContentFit, UiSafeAreaInsets,
        UiTransformState, UiViewport,
    },
};
use bevy::ecs::world::CommandQueue;

fn eval(source: &str) -> ScreenSpec {
    eval_with_ctx(source, UiContext::default(), &TextureCatalog::default())
}

fn eval_result(
    source: &str,
    ctx: UiContext,
    textures: &TextureCatalog,
) -> Result<ScreenSpec, crate::script::ui::UiVmError> {
    evaluate_ui_component_named_with_args(
        "memory://layout_v05.hks",
        source,
        ctx,
        textures,
        &TermCatalog::default(),
        &[StoredValue::Map(BTreeMap::new())],
    )
}

fn eval_with_ctx(source: &str, ctx: UiContext, textures: &TextureCatalog) -> ScreenSpec {
    eval_result(source, ctx, textures).unwrap_or_else(|e| panic!("UI evaluation failed: {e}"))
}

fn make_app() -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
        .init_asset::<Image>()
        .init_resource::<UiStyle>()
        .init_resource::<UiModels>()
        .init_resource::<UiSafeAreaInsets>()
        .init_resource::<ScreenUiState>()
        .init_resource::<OverlayUiState>()
        .init_resource::<ScriptRuntimeState>()
        .init_resource::<crate::input::HirakuTextFocus>()
        .insert_resource(UiFonts {
            regular: Handle::default(),
            _fonts: vec![],
        })
        .add_message::<ScriptResponseMessage>()
        .add_message::<PointerClick>()
        .add_message::<PointerScroll>()
        .add_message::<bevy::window::RequestRedraw>()
        .add_message::<crate::scene::widgets::UiCallbackRequest>();
    app
}

fn mount_spec(app: &mut App, screen: &ScreenSpec, modal: bool) -> (Entity, Entity, Entity) {
    let assets = app.world().resource::<AssetServer>().clone();
    let fonts = UiFonts {
        regular: Handle::default(),
        _fonts: vec![],
    };
    let mut queue = CommandQueue::default();
    let spawned = {
        let mut commands = Commands::new(&mut queue, app.world());
        spawn_screen_ui_with_cache(
            &mut commands,
            &assets,
            Option::<&mut SavePreviewCache>::None,
            &fonts,
            &UiStyle::default(),
            screen,
            modal,
        )
    };
    queue.apply(app.world_mut());
    let root = spawned.root;
    let viewport = *app
        .world()
        .get::<Children>(root)
        .unwrap()
        .last()
        .expect("viewport region");
    let authored = app.world().get::<Children>(viewport).unwrap()[0];
    (root, viewport, authored)
}

#[test]
fn p0_1_fill_fit_weight_normalization_and_validation() {
    // 1. `.fill()` = Val::Percent(100.0) (never flex_grow), `.fit()` = Val::Auto (never forces flex_shrink=0).
    let screen = eval(
        r#"
        row {
            box {}.fill()
            box {}.fit()
            box {}.weight(0.2)
            box {}.weight(0.3)
            text("Long wrapping text inside a weighted row cell").weight(0.5)
        }.size(1000, 100)
        "#,
    );
    let mut app = make_app();
    let (_, _, row_entity) = mount_spec(&mut app, &screen, false);
    let children = app.world().get::<Children>(row_entity).unwrap();
    assert_eq!(children.len(), 5);

    let fill_node = app.world().get::<Node>(children[0]).unwrap();
    assert_eq!(fill_node.width, Val::Percent(100.0));
    assert_eq!(fill_node.height, Val::Percent(100.0));
    assert_eq!(fill_node.flex_grow, 0.0);

    let fit_node = app.world().get::<Node>(children[1]).unwrap();
    assert_eq!(fit_node.width, Val::Auto);
    assert_eq!(fit_node.height, Val::Auto);
    assert_eq!(fit_node.flex_shrink, 1.0);

    // Minimum positive sibling weight is 0.2 -> scale = 5.0 -> 0.2 => 1.0, 0.3 => 1.5, 0.5 => 2.5.
    let w1 = app.world().get::<Node>(children[2]).unwrap();
    let w2 = app.world().get::<Node>(children[3]).unwrap();
    let text_wrapper = app.world().get::<Node>(children[4]).unwrap();
    assert!((w1.flex_grow - 1.0).abs() < 1e-4, "got {}", w1.flex_grow);
    assert!((w2.flex_grow - 1.5).abs() < 1e-4, "got {}", w2.flex_grow);
    assert!((text_wrapper.flex_grow - 2.5).abs() < 1e-4);
    assert_eq!(w1.flex_basis, Val::Px(0.0));
    assert_eq!(w1.flex_shrink, 1.0);
    assert_eq!(w1.min_width, Val::Px(0.0));
    // Text inside weighted row cell wraps: both wrapper and inner leaf get flex_shrink=1 & min_width=0.
    assert_eq!(text_wrapper.flex_shrink, 1.0);
    assert_eq!(text_wrapper.min_width, Val::Px(0.0));
    let text_leaf = app.world().get::<Children>(children[4]).unwrap()[0];
    let leaf_node = app.world().get::<Node>(text_leaf).unwrap();
    assert_eq!(leaf_node.flex_shrink, 1.0);
    assert_eq!(leaf_node.min_width, Val::Px(0.0));

    // 2. Reject `.weight` on invalid targets / values.
    for bad in [
        "row { box {}.weight(0) }",
        "row { box {}.weight(-1) }",
        "row { box {}.weight(1).position(10, 10) }",
        "row { box {}.weight(1).width(100) }",
        "column { box {}.weight(1).height(100) }",
        "box { box {}.weight(1) }",
        "grid(2) { box {}.weight(1) }",
        "scroll { box {}.weight(1) }",
        "scroll(.horizontal) { box {}.weight(1) }",
    ] {
        assert!(
            eval_result(bad, UiContext::default(), &TextureCatalog::default()).is_err(),
            "expected weight rejection for `{bad}`"
        );
    }
}

#[test]
fn p0_2_box_lowers_as_1x1_overlapping_grid_with_content_align_and_place() {
    let screen = eval(
        r#"
        box {
            text("Background").place(.topLeft)
            text("Badge").place(.bottomRight)
        }.contentAlign(.center)
        "#,
    );
    let mut app = make_app();
    let (_, _, box_entity) = mount_spec(&mut app, &screen, false);
    let box_node = app.world().get::<Node>(box_entity).unwrap();
    assert_eq!(box_node.display, Display::Grid);
    assert_eq!(box_node.grid_template_columns, vec![GridTrack::auto()]);
    assert_eq!(box_node.grid_template_rows, vec![GridTrack::auto()]);
    assert_eq!(box_node.justify_items, JustifyItems::Center);
    assert_eq!(box_node.align_items, AlignItems::Center);

    let children = app.world().get::<Children>(box_entity).unwrap();
    let c0 = app.world().get::<Node>(children[0]).unwrap();
    let c1 = app.world().get::<Node>(children[1]).unwrap();
    assert_eq!(c0.grid_column, GridPlacement::start(1));
    assert_eq!(c0.grid_row, GridPlacement::start(1));
    assert_eq!(c0.justify_self, JustifySelf::Start);
    assert_eq!(c0.align_self, AlignSelf::Start);
    assert_eq!(c1.grid_column, GridPlacement::start(1));
    assert_eq!(c1.grid_row, GridPlacement::start(1));
    assert_eq!(c1.justify_self, JustifySelf::End);
    assert_eq!(c1.align_self, AlignSelf::End);
}

#[test]
fn p0_3_transform_composition_and_placement_visual_split() {
    let screen = eval(
        r#"
        box {
            button { text("Centered") }
                .size(200, 60)
                .position(.pct(50), .pct(50), anchor: .center)
                .offset(12, -8)
                .rotation(15)
                .hoverScale(1.1)
                .zIndex(7)
        }
        "#,
    );
    let mut app = make_app();
    app.add_systems(Update, (handle_screen_buttons, compose_ui_transforms).chain());
    let (root, _, authored) = mount_spec(&mut app, &screen, true);
    app.world_mut().resource_mut::<ScreenUiState>().active_root = Some(root);

    let placement_entity = app.world().get::<Children>(authored).unwrap()[0];
    let placement_node = app.world().get::<Node>(placement_entity).unwrap();
    assert_eq!(placement_node.position_type, PositionType::Absolute);
    assert_eq!(placement_node.left, Val::Percent(50.0));
    assert_eq!(placement_node.top, Val::Percent(50.0));
    assert_eq!(placement_node.width, Val::Px(200.0));
    assert_eq!(placement_node.height, Val::Px(60.0));
    assert_eq!(app.world().get::<ZIndex>(placement_entity).unwrap().0, 7);
    let placement_xform = app.world().get::<UiTransform>(placement_entity).unwrap();
    assert_eq!(placement_xform.translation, Val2::percent(-50.0, -50.0));
    assert!(app.world().get::<UiTransformState>(placement_entity).is_none());

    let visual_entity = app.world().get::<Children>(placement_entity).unwrap()[0];
    let visual_node = app.world().get::<Node>(visual_entity).unwrap();
    assert_eq!(visual_node.position_type, PositionType::Relative);
    assert_eq!(visual_node.width, Val::Percent(100.0));
    assert_eq!(visual_node.height, Val::Percent(100.0));

    // Trigger Hovered on button: hoverScale composes WITH authored_offset & authored_rotation!
    app.world_mut()
        .entity_mut(visual_entity)
        .insert(PickingInteraction::Hovered);
    app.update();

    let composed = app.world().get::<UiTransform>(visual_entity).unwrap();
    assert_eq!(composed.translation, Val2::px(12.0, -8.0));
    assert!((composed.scale.x - 1.1).abs() < 1e-4);
    assert!((composed.rotation.as_degrees() - 15.0).abs() < 1e-3);
}

#[test]
fn p0_4_and_p0_5_root_decoupling_design_viewport_and_exhaustive_traversal() {
    // 1. Omitted root size fills 100%x100%; explicit `.fit()` stays Val::Auto; `.viewport(.design)` attaches DesignViewportRegion.
    let design_fit = eval("box { text(\"hi\") }.fit().viewport(.design)");
    assert_eq!(design_fit.viewport, UiViewport::Design);
    let mut app = make_app();
    let (root, viewport, authored) = mount_spec(&mut app, &design_fit, true);
    assert!(app.world().get::<crate::display::DesignViewportRegion>(viewport).is_some());
    let authored_node = app.world().get::<Node>(authored).unwrap();
    assert_eq!(authored_node.display, Display::Grid);
    assert_eq!(authored_node.width, Val::Auto);
    assert_eq!(authored_node.height, Val::Auto);
    // Modal Mount Root captures background empty-area clicks.
    assert_eq!(*app.world().get::<Pickable>(root).unwrap(), Pickable::default());

    // 2. sync_allowed_overlays toggling Display::None <-> Display::Flex on Mount Root never corrupts authored Display::Grid.
    app.world_mut()
        .resource_mut::<OverlayUiState>()
        .roots
        .insert("hud".into(), root);
    app.add_systems(Update, sync_allowed_overlays);
    app.world_mut().resource_mut::<ScreenUiState>().interface_hidden = true;
    app.update();
    assert_eq!(app.world().get::<Node>(root).unwrap().display, Display::None);
    assert_eq!(app.world().get::<Node>(authored).unwrap().display, Display::Grid);
    app.world_mut().resource_mut::<ScreenUiState>().interface_hidden = false;
    app.update();
    assert_eq!(app.world().get::<Node>(root).unwrap().display, Display::Flex);
    assert_eq!(app.world().get::<Node>(authored).unwrap().display, Display::Grid);

    // 3. Root-only modifiers rejected on non-root children.
    for bad in [
        "box { column {}.viewport(.design) }",
        "box { column {}.overlayOrder(5) }",
        "box { column {}.onBack { () } }",
        "box { column {}.dismissible() }",
    ] {
        assert!(
            eval_result(bad, UiContext::default(), &TextureCatalog::default()).is_err(),
            "root-only modifier on child should fail: `{bad}`"
        );
    }

    // 4. Exhaustive disable_choice_buttons reaches buttons nested inside `box` AND `grid`.
    let mut choice = BTreeMap::new();
    choice.insert(
        "options".into(),
        StoredValue::Array(vec![
            StoredValue::String("A".into()),
            StoredValue::String("B".into()),
        ]),
    );
    choice.insert(
        "enabled".into(),
        StoredValue::Array(vec![StoredValue::Bool(false), StoredValue::Bool(true)]),
    );
    let ctx = UiContext::new(BTreeMap::from([("choice".into(), StoredValue::Map(choice))]));
    let choices_screen = eval_with_ctx(
        r#"
        box {
            choiceOptions { idx: Int, label: String ->
                box {
                    grid(1) {
                        button(idx) { text(label) }
                    }
                }
            }
        }
        "#,
        ctx,
        &TextureCatalog::default(),
    );
    let mut enabled_flags = Vec::new();
    fn collect_buttons(node: &ScreenNode, out: &mut Vec<bool>) {
        if let ScreenNode::Button(b) = node {
            out.push(b.enabled);
        }
        node.visit_children(|child| collect_buttons(child, out));
    }
    collect_buttons(&choices_screen.root, &mut enabled_flags);
    assert_eq!(enabled_flags, vec![false, true]);
}

#[test]
fn p0_6_p0_7_p0_8_per_property_reactive_dim_validation_and_padding_family() {
    // 1. Last-write-wins: `.size(dynW, 40).width(120)` clears reactive_width while keeping height=40.
    let override_screen = eval(
        r#"
        global var dynW: Dim = .pct(50)
        box {
            column {}.size(dynW, 40).width(120)
                .padding(10).paddingX(20).paddingTop(4)
        }
        "#,
    );
    let ScreenNode::Column(col) = &override_screen.root_children()[0] else {
        panic!("expected column");
    };
    assert!(col.layout.reactive_width.is_none());
    assert_eq!(col.layout.width, Some(Length::Px(120.0)));
    assert_eq!(col.layout.height, Some(Length::Px(40.0)));
    assert_eq!(col.layout.padding, [4.0, 20.0, 10.0, 20.0]);

    // 2. Reactive `.pct(50)` <-> `.fit` full recomputation leaves zero stale units.
    let reactive_screen = eval(
        r#"
        global var wide: Bool = true
        fn pickWidth(w: Bool) -> Dim { if w { .pct(50) } else { .fit } }
        box {
            column {}.width(pickWidth(wide)).height(60)
        }
        "#,
    );
    let mut app = make_app();
    app.add_systems(Update, update_ui_geometry);
    let (root, _, authored) = mount_spec(&mut app, &reactive_screen, false);
    app.world_mut()
        .entity_mut(root)
        .insert(crate::scene::widgets::UiLocalState(
            reactive_screen.composition.as_ref().unwrap().globals.clone(),
        ));
    let child = app.world().get::<Children>(authored).unwrap()[0];
    assert_eq!(app.world().get::<Node>(child).unwrap().width, Val::Percent(50.0));
    assert_eq!(app.world().get::<Node>(child).unwrap().height, Val::Px(60.0));

    app.world_mut()
        .get_mut::<crate::scene::widgets::UiLocalState>(root)
        .unwrap()
        .0
        .insert("layout_v05.wide".into(), hiraku_script::Value::Bool(false));
    app.update();
    assert_eq!(app.world().get::<Node>(child).unwrap().width, Val::Auto);
    assert_eq!(app.world().get::<Node>(child).unwrap().height, Val::Px(60.0));

    // 3. P0-7 validation: negative position & >100% size allowed; .fit/.fill in minSize/maxSize/position & negative size rejected.
    let allowed = eval("box { column {}.width(.pct(150)).position(-20, .pct(-10)) }");
    let ScreenNode::Column(c) = &allowed.root_children()[0] else {
        panic!("column");
    };
    assert_eq!(c.layout.width, Some(Length::Pct(150.0)));
    assert_eq!(c.layout.position_x, Some(Length::Px(-20.0)));
    assert_eq!(c.layout.position_y, Some(Length::Pct(-10.0)));

    for bad in [
        "box { column {}.minSize(width: .fit) }",
        "box { column {}.maxSize(height: .fill) }",
        "box { column {}.position(.fit, 0) }",
        "box { column {}.position(0, .fill) }",
        "box { column {}.width(-10) }",
        "box { column {}.padding(-1) }",
        "box { column {}.gap(-2) }",
        "grid(0) { text(\"bad\") }",
        "box { column {}.aspectRatio(0) }",
    ] {
        assert!(
            eval_result(bad, UiContext::default(), &TextureCatalog::default()).is_err(),
            "expected validation error for `{bad}`"
        );
    }
}

#[test]
fn p1_1_two_layer_scroll_clip_merge_and_border_aware_scroll_limit() {
    let screen = eval(
        r#"
        box {
            scroll(.horizontal) {
                text("A")
                text("B")
            }.clip().size(200, 100).border(4, 1, 1, 1, 1).padding(12).initialScroll(.end)
        }
        "#,
    );
    let mut app = make_app();
    let (_, _, authored) = mount_spec(&mut app, &screen, false);
    let viewport = app.world().get::<Children>(authored).unwrap()[0];
    let vp_node = app.world().get::<Node>(viewport).unwrap();
    // `.clip()` must NOT overwrite the scroll axis!
    assert_eq!(
        vp_node.overflow,
        Overflow {
            x: OverflowAxis::Scroll,
            y: OverflowAxis::Clip,
        }
    );
    assert_eq!(vp_node.border, UiRect::all(px(4.0)));
    // Inner content container gets padding & cross-axis 100% & scroll-axis Auto & flex_shrink=0.
    let content = app.world().get::<Children>(viewport).unwrap()[0];
    let content_node = app.world().get::<Node>(content).unwrap();
    assert_eq!(content_node.width, Val::Auto);
    assert_eq!(content_node.height, Val::Percent(100.0));
    assert_eq!(content_node.flex_shrink, 0.0);
    assert_eq!(content_node.padding, UiRect::all(px(12.0)));

    // Border-aware scroll_limit: 200px viewport with 4px left+right border = 192px scrollport;
    // 400px content -> max scroll = 208px (not 200px!).
    app.add_systems(Update, initialize_scroll_anchors);
    app.world_mut().entity_mut(viewport).insert(ComputedNode {
        size: Vec2::new(200.0, 100.0),
        content_size: Vec2::new(400.0, 100.0),
        border: BorderRect::all(4.0),
        inverse_scale_factor: 1.0,
        ..default()
    });
    app.update();
    let pos = app.world().get::<ScrollPosition>(viewport).unwrap();
    assert!((pos.x - 208.0).abs() < 1e-3, "got scroll.x = {}", pos.x);
    assert_eq!(pos.y, 0.0);
}

#[test]
fn p1_2_p1_3_p1_4_unified_button_grid_consumable_safe_area_and_content_fit_cover() {
    // 1. Unified button defaults (.fit x .fit, transparent, 0 padding, 0 border) + grid(3) + consumable .safeArea().
    let screen = eval(
        r#"
        box {
            column {
                grid(3) {
                    button { text("One") }
                    button { box { text("Two") } }.paddingXY(16, 8).surface(0.2, 0.3, 0.4, 1.0)
                }.gap(12)
            }.safeArea().padding(10)
        }.safeArea().padding(5)
        "#,
    );
    let mut app = make_app();
    app.world_mut().insert_resource(UiSafeAreaInsets {
        top: 20.0,
        right: 10.0,
        bottom: 30.0,
        left: 10.0,
    });
    app.add_systems(Update, sync_safe_area_insets);
    let (_, _, outer_box) = mount_spec(&mut app, &screen, false);
    app.update();

    // Outer box consumes safe area: base 5 + insets (20, 10, 30, 10) = (25, 15, 35, 15).
    let outer_node = app.world().get::<Node>(outer_box).unwrap();
    assert_eq!(
        outer_node.padding,
        UiRect {
            top: px(25.0),
            right: px(15.0),
            bottom: px(35.0),
            left: px(15.0),
        }
    );
    // Inner column's `.safeArea()` does NOT double-apply!
    let inner_col = app.world().get::<Children>(outer_box).unwrap()[0];
    assert!(app.world().get::<UiSafeAreaTarget>(inner_col).is_none());
    assert_eq!(app.world().get::<Node>(inner_col).unwrap().padding, UiRect::all(px(10.0)));

    // Grid(3) lowering
    let grid_entity = app.world().get::<Children>(inner_col).unwrap()[0];
    let grid_node = app.world().get::<Node>(grid_entity).unwrap();
    assert_eq!(grid_node.display, Display::Grid);
    assert_eq!(
        grid_node.grid_template_columns,
        vec![RepeatedGridTrack::flex(3, 1.0)]
    );
    assert_eq!(grid_node.row_gap, px(12.0));
    assert_eq!(grid_node.column_gap, px(12.0));

    // Unified button box
    let grid_children = app.world().get::<Children>(grid_entity).unwrap();
    let plain_btn = app.world().get::<Node>(grid_children[0]).unwrap();
    assert_eq!(plain_btn.width, Val::Auto);
    assert_eq!(plain_btn.height, Val::Auto);
    assert_eq!(plain_btn.padding, UiRect::all(px(0.0)));
    assert_eq!(plain_btn.border, UiRect::all(px(0.0)));
    assert_eq!(app.world().get::<BackgroundColor>(grid_children[0]).unwrap().0.alpha(), 0.0);

    let styled_btn = app.world().get::<Node>(grid_children[1]).unwrap();
    assert_eq!(styled_btn.padding, UiRect::axes(px(16.0), px(8.0)));

    // 2. P1-4 ContentFit::Cover on atlas sub-rect crops cleanly without atlas bleeding.
    let textures = {
        use hiraku_hdp::{Archive, PackOptions, PackageBuilder};
        use std::{path::PathBuf, sync::Arc};
        let mut package = PackageBuilder::new();
        package
            .add_file("settings.hson", br#".{ texturesDir: "textures" }"#)
            .unwrap();
        package
            .add_file(
                "textures/atlas.texture.hson",
                br#".{ name: "atlas", image: "atlas.png", regions: .{ tile: [10, 20, 100, 100] } }"#,
            )
            .unwrap();
        let bytes = package.build(PackOptions::default()).unwrap();
        let archive = Archive::from_bytes(Arc::<[u8]>::from(bytes.volumes[0].clone())).unwrap();
        let store = crate::vfs::HdpArchiveStore::default();
        store
            .publish(Arc::new(archive), PathBuf::from("layout_v05_atlas.hdp"))
            .unwrap();
        let vfs = crate::vfs::HdpVfs::new_with_config_and_store(
            "unused",
            "hdp://layout_v05_atlas.hdp/settings.hson",
            "startup.hks",
            store,
        );
        crate::texture::load_texture_catalog(&vfs).unwrap()
    };
    let img_screen = eval_with_ctx(
        r#"box { image("tile").size(200, 100).contentFit(.cover) }"#,
        UiContext::default(),
        &textures,
    );
    let mut img_app = make_app();
    img_app.add_systems(Update, sync_ui_image_content_fit);
    let handle = img_app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(Image::new_fill(
            bevy::render::render_resource::Extent3d {
                width: 256,
                height: 256,
                depth_or_array_layers: 1,
            },
            bevy::render::render_resource::TextureDimension::D2,
            &[255, 255, 255, 255],
            bevy::render::render_resource::TextureFormat::Rgba8UnormSrgb,
            bevy::asset::RenderAssetUsages::MAIN_WORLD,
        ));
    let (_, _, box_e) = mount_spec(&mut img_app, &img_screen, false);
    let img_e = img_app.world().get::<Children>(box_e).unwrap()[0];
    img_app.world_mut().get_mut::<ImageNode>(img_e).unwrap().image = handle;
    img_app.world_mut().entity_mut(img_e).insert(ComputedNode {
        size: Vec2::new(200.0, 100.0),
        inverse_scale_factor: 1.0,
        ..default()
    });
    assert_eq!(
        img_app.world().get::<UiImageContentFit>(img_e).unwrap().fit,
        ContentFit::Cover
    );
    img_app.update();
    let cropped = img_app
        .world()
        .get::<ImageNode>(img_e)
        .unwrap()
        .rect
        .expect("cover crop rect");
    // Source sub-rect [10..110, 20..120] (1:1) fitted to 200x100 (2:1) -> crops height to 50 centered at y=70 -> [10..110, 45..95].
    assert!((cropped.min.x - 10.0).abs() < 1e-3);
    assert!((cropped.min.y - 45.0).abs() < 1e-3);
    assert!((cropped.max.x - 110.0).abs() < 1e-3);
    assert!((cropped.max.y - 95.0).abs() < 1e-3);
}

#[test]
fn astra_p1_1_modal_closer_scoped_to_instance_never_closes_restored_parent() {
    use crate::script::ui::evaluate_ui_callback_with_args;
    // 1. Invoking both `modal.close(())` and `modal.closer.close(())` inside a single
    //    callback produces at most ONE scoped `CloseUi` effect carrying `modal_instance_id`.
    let child_src = r#"
        global fn child(modal: Modal<Unit, Unit>) -> UiNode {
            box {
                button { text("Close twice") }.onClick {
                    modal.close(())
                    modal.closer.close(())
                }
            }
        }
    "#;
    let child_spec = evaluate_ui_component_named_with_args(
        "memory://child_modal.hks",
        child_src,
        UiContext::default(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[],
    )
    .expect("child modal evaluates");
    let child_instance = child_spec
        .modal_instance_id
        .expect("child modal must carry a unique modal_instance_id");
    let ScreenNode::Button(btn) = &child_spec.root_children()[0] else {
        panic!("expected button");
    };
    let (effects, _) = evaluate_ui_callback_with_args(
        btn.on_click.as_ref().expect("onClick callback"),
        &BTreeMap::new(),
        &UiModels::default(),
        Vec::new(),
    )
    .expect("callback executes");
    assert_eq!(
        effects.len(),
        1,
        "single-shot closer must emit only one CloseUi effect, got {effects:?}"
    );
    assert!(
        matches!(
            &effects[0],
            UiEffect::CloseUi { instance, .. } if instance == &Some(child_instance)
        ),
        "CloseUi must be scoped to child modal instance {child_instance}, got {:?}",
        effects[0]
    );

    // 2. Even if two `CloseUi` effects for `child_instance` are dispatched back-to-back
    //    (e.g. from two queued clicks) while a parent modal sits below on the stack,
    //    the first pops the child and restores the parent, and the second is rejected
    //    before consulting the restored parent!
    let parent_spec = evaluate_ui_component_named_with_args(
        "memory://parent_modal.hks",
        r#"
        global fn parent(modal: Modal<Unit, Unit>) -> UiNode {
            box { text("Parent") }
        }
        "#,
        UiContext::default(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[],
    )
    .expect("parent modal evaluates");
    let parent_instance = parent_spec
        .modal_instance_id
        .expect("parent modal instance");
    assert_ne!(parent_instance, child_instance);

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
            crate::vfs::HdpVfs::new("unused-p1-1").into(),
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
        .add_message::<crate::scene::widgets::UiCallbackRequest>();

    let (parent_root, _, _) = mount_spec(&mut app, &parent_spec, true);
    let (child_root, _, _) = mount_spec(&mut app, &child_spec, true);
    let parent_wait = ScriptRequestId(42);
    {
        let mut screen = app.world_mut().resource_mut::<ScreenUiState>();
        screen.stack.push((parent_root, Some(parent_wait)));
        screen.active_root = Some(child_root);
        screen.waiting = None;
    }
    assert_eq!(
        app.world().get::<ModalInstanceId>(parent_root),
        Some(&ModalInstanceId(parent_instance))
    );
    assert_eq!(
        app.world().get::<ModalInstanceId>(child_root),
        Some(&ModalInstanceId(child_instance))
    );

    // Queue TWO clicks on child's close button in the same frame before `handle_runtime_menu_buttons`.
    let child_btn = app
        .world_mut()
        .query_filtered::<Entity, With<crate::scene::RuntimeMenuButton>>()
        .single(app.world())
        .expect("child close button");
    app.add_systems(Update, crate::scene::runtime_menu::handle_runtime_menu_buttons);
    for _ in 0..2 {
        app.world_mut().write_message(PointerClick {
            entity: child_btn,
            pointer: Pointer::new(
                bevy::picking::pointer::PointerId::Mouse,
                bevy::picking::pointer::Location {
                    target: bevy::camera::NormalizedRenderTarget::None {
                        width: 100,
                        height: 100,
                    },
                    position: Vec2::ZERO,
                },
            ),
            button: PointerButton::Primary,
            hit: bevy::picking::backend::HitData {
                camera: child_root,
                depth: 0.0,
                position: None,
                normal: None,
                extra: None,
            },
            duration: Duration::ZERO,
            count: 1,
        });
    }
    app.update();

    let screen = app.world().resource::<ScreenUiState>();
    assert_eq!(
        screen.active_root,
        Some(parent_root),
        "duplicate child closer invocation must NOT close the restored parent modal"
    );
    assert_eq!(
        screen.waiting,
        Some(parent_wait),
        "parent modal's waiting request must remain intact"
    );
    assert!(screen.stack.is_empty());
}

#[test]
fn astra_p1_2_overlay_order_cannot_defeat_modal_admission_or_steal_scroll() {
    let unadmitted_spec = eval(
        r#"
        scroll {
            box {}.size(100, 600)
        }.size(100, 100).overlayOrder(50)
        "#,
    );
    let admitted_spec = eval(
        r#"
        scroll {
            box {}.size(100, 600)
        }.size(100, 100).overlayOrder(-50)
        "#,
    );
    let modal_spec = eval(r#"box { text("Modal") }"#);

    let mut app = make_app();
    app.add_systems(Update, (sync_allowed_overlays, handle_screen_scroll).chain());

    let (modal_root, _, _) = mount_spec(&mut app, &modal_spec, true);
    let (unadmitted_root, _, unadmitted_scroll) = mount_spec(&mut app, &unadmitted_spec, false);
    let (admitted_root, _, admitted_scroll) = mount_spec(&mut app, &admitted_spec, false);

    app.world_mut()
        .entity_mut(modal_root)
        .insert((
            GlobalZIndex(SCREEN_MODAL_ACTIVE_Z),
            AllowedOverlays(vec!["admitted.hks".into()]),
        ));
    app.world_mut()
        .entity_mut(unadmitted_root)
        .insert(OverlayOrder(50));
    app.world_mut()
        .entity_mut(admitted_root)
        .insert(OverlayOrder(-50));
    // Give admitted_root a distinct path matching AllowedOverlays.
    app.world_mut()
        .get_mut::<ScreenComposition>(admitted_root)
        .unwrap()
        .renderer = {
        let mut r = (*app
            .world()
            .get::<ScreenComposition>(admitted_root)
            .unwrap()
            .renderer)
            .clone();
        r.path = "admitted.hks".into();
        std::sync::Arc::new(r)
    };

    app.world_mut().resource_mut::<ScreenUiState>().active_root = Some(modal_root);
    app.world_mut().resource_mut::<OverlayUiState>().roots = std::collections::HashMap::from([
        ("unadmitted".into(), unadmitted_root),
        ("admitted".into(), admitted_root),
    ]);

    for scroll_e in [unadmitted_scroll, admitted_scroll] {
        app.world_mut().entity_mut(scroll_e).insert(ComputedNode {
            size: Vec2::new(100.0, 100.0),
            content_size: Vec2::new(100.0, 600.0),
            inverse_scale_factor: 1.0,
            ..default()
        });
    }

    app.update();

    let unadmitted_z = app.world().get::<GlobalZIndex>(unadmitted_root).unwrap().0;
    let admitted_z = app.world().get::<GlobalZIndex>(admitted_root).unwrap().0;
    assert!(
        unadmitted_z < SCREEN_MODAL_STALE_Z,
        "unadmitted overlay with .overlayOrder(50) must stay below modal (got {unadmitted_z}, modal={SCREEN_MODAL_ACTIVE_Z})"
    );
    assert!(
        admitted_z > SCREEN_MODAL_ACTIVE_Z,
        "admitted overlay with .overlayOrder(-50) must stay above active modal (got {admitted_z}, modal={SCREEN_MODAL_ACTIVE_Z})"
    );

    // Send PointerScroll to both overlays: unadmitted must be blocked, admitted must scroll!
    for target in [unadmitted_scroll, admitted_scroll] {
        app.world_mut().write_message(PointerScroll {
            entity: target,
            pointer: Pointer::new(
                bevy::picking::pointer::PointerId::Mouse,
                bevy::picking::pointer::Location {
                    target: bevy::camera::NormalizedRenderTarget::None {
                        width: 100,
                        height: 100,
                    },
                    position: Vec2::ZERO,
                },
            ),
            unit: MouseScrollUnit::Pixel,
            x: 0.0,
            y: -40.0,
            hit: bevy::picking::backend::HitData {
                camera: modal_root,
                depth: 0.0,
                position: None,
                normal: None,
                extra: None,
            },
            phase: bevy::input::touch::TouchPhase::Moved,
        });
    }
    app.update();

    assert_eq!(
        app.world().get::<ScrollPosition>(unadmitted_scroll).unwrap().y,
        0.0,
        "unadmitted overlay must NOT receive scroll while a modal is active"
    );
    assert!(
        (app.world().get::<ScrollPosition>(admitted_scroll).unwrap().y - 40.0).abs() < 1e-3,
        "admitted overlay must continue to scroll normally"
    );
}

#[test]
fn astra_p1_3_inputs_respect_parent_layout_single_anchored_position_and_reactive_defaults() {
    let screen = eval(
        r#"
        global var sliderW: Dim = 200
        column {
            row {
                slider(0.5, 0.0, 1.0).weight(1)
            }.size(400, 60)
            box {
                slider(0.5, 0.0, 1.0).size(80, 40).position(100, 60, anchor: .center)
            }.size(400, 200)
            slider(0.5, 0.0, 1.0).width(sliderW)
        }
        "#,
    );
    let mut app = make_app();
    app.add_systems(Update, update_ui_geometry);
    let (root, _, col) = mount_spec(&mut app, &screen, false);
    app.world_mut()
        .entity_mut(root)
        .insert(crate::scene::widgets::UiLocalState(
            screen.composition.as_ref().unwrap().globals.clone(),
        ));
    let col_children = app.world().get::<Children>(col).unwrap();

    // 1. Weighted slider inside a row gets flex_grow=1, flex_basis=0, min_width=0, width=Auto, height=48.
    let row_e = col_children[0];
    let weighted_slider = app.world().get::<Children>(row_e).unwrap()[0];
    let w_node = app.world().get::<Node>(weighted_slider).unwrap();
    assert!((w_node.flex_grow - 1.0).abs() < 1e-4);
    assert_eq!(w_node.flex_basis, Val::Px(0.0));
    assert_eq!(w_node.min_width, Val::Px(0.0));
    assert_eq!(w_node.width, Val::Auto);
    assert_eq!(w_node.height, Val::Px(48.0));

    // 2. Anchored slider: outer Placement has Absolute(100, 60) + (-50%, -50%); inner visual is Relative (NOT double-positioned!).
    let box_e = col_children[1];
    let placement = app.world().get::<Children>(box_e).unwrap()[0];
    let p_node = app.world().get::<Node>(placement).unwrap();
    assert_eq!(p_node.position_type, PositionType::Absolute);
    assert_eq!(p_node.left, Val::Px(100.0));
    assert_eq!(p_node.top, Val::Px(60.0));
    assert_eq!(p_node.width, Val::Px(80.0));
    assert_eq!(p_node.height, Val::Px(40.0));
    assert_eq!(
        app.world().get::<UiTransform>(placement).unwrap().translation,
        Val2::percent(-50.0, -50.0)
    );
    let inner_visual = app.world().get::<Children>(placement).unwrap()[0];
    let iv_node = app.world().get::<Node>(inner_visual).unwrap();
    assert_eq!(iv_node.position_type, PositionType::Relative);
    assert_eq!(iv_node.left, Val::Auto);
    assert_eq!(iv_node.top, Val::Auto);
    assert_eq!(iv_node.width, Val::Percent(100.0));
    assert_eq!(iv_node.height, Val::Percent(100.0));

    // 3. Reactive width rebuild on slider preserves widget height (48px), padding (12x6), and Overflow::clip().
    let reactive_slider = col_children[2];
    app.world_mut()
        .get_mut::<crate::scene::widgets::UiLocalState>(root)
        .unwrap()
        .0
        .insert("layout_v05.sliderW".into(), hiraku_script::Value::Int(180));
    app.update();
    let rs_node = app.world().get::<Node>(reactive_slider).unwrap();
    assert_eq!(rs_node.width, Val::Px(180.0));
    assert_eq!(rs_node.height, Val::Px(48.0));
    assert_eq!(rs_node.padding, UiRect::axes(px(12.0), px(6.0)));
    assert_eq!(rs_node.overflow, Overflow::clip());
    assert_eq!(rs_node.align_items, AlignItems::Center);
}

#[test]
fn astra_p1_4_reactive_text_width_syncs_inner_text_leaf_sizing() {
    let screen = eval(
        r#"
        global var constrained: Bool = false
        fn textW(c: Bool) -> Dim { if c { 120 } else { .fit } }
        column {
            text("Hello wrapping text").width(textW(constrained))
        }
        "#,
    );
    let mut app = make_app();
    app.add_systems(Update, update_ui_geometry);
    let (root, _, col) = mount_spec(&mut app, &screen, false);
    app.world_mut()
        .entity_mut(root)
        .insert(crate::scene::widgets::UiLocalState(
            screen.composition.as_ref().unwrap().globals.clone(),
        ));
    let wrapper = app.world().get::<Children>(col).unwrap()[0];
    let leaf = app.world().get::<Children>(wrapper).unwrap()[0];

    // Initially `.fit`: intrinsic leaf sizing.
    assert_eq!(app.world().get::<Node>(wrapper).unwrap().width, Val::Auto);
    let leaf_initial = app.world().get::<Node>(leaf).unwrap();
    assert_eq!(leaf_initial.width, Val::Auto);
    assert_eq!(leaf_initial.min_width, Val::Auto);
    assert_eq!(leaf_initial.flex_shrink, 0.0);

    // Switch to `.px(120)`: leaf must update to width=100%, min_width=0, flex_shrink=1.
    app.world_mut()
        .get_mut::<crate::scene::widgets::UiLocalState>(root)
        .unwrap()
        .0
        .insert("layout_v05.constrained".into(), hiraku_script::Value::Bool(true));
    app.update();
    assert_eq!(app.world().get::<Node>(wrapper).unwrap().width, Val::Px(120.0));
    let leaf_constrained = app.world().get::<Node>(leaf).unwrap();
    assert_eq!(leaf_constrained.width, Val::Percent(100.0));
    assert_eq!(leaf_constrained.min_width, Val::Px(0.0));
    assert_eq!(leaf_constrained.flex_shrink, 1.0);

    // Switch back to `.fit`: leaf restores intrinsic sizing.
    app.world_mut()
        .get_mut::<crate::scene::widgets::UiLocalState>(root)
        .unwrap()
        .0
        .insert("layout_v05.constrained".into(), hiraku_script::Value::Bool(false));
    app.update();
    assert_eq!(app.world().get::<Node>(wrapper).unwrap().width, Val::Auto);
    let leaf_restored = app.world().get::<Node>(leaf).unwrap();
    assert_eq!(leaf_restored.width, Val::Auto);
    assert_eq!(leaf_restored.min_width, Val::Auto);
    assert_eq!(leaf_restored.flex_shrink, 0.0);
}

#[test]
fn astra_p1_5_reactive_geometry_preserves_safe_area_padding() {
    let screen = eval(
        r#"
        global var boxW: Dim = 300
        box {}.safeArea().padding(5).width(boxW)
        "#,
    );
    let mut app = make_app();
    app.world_mut().insert_resource(UiSafeAreaInsets {
        top: 20.0,
        right: 10.0,
        bottom: 30.0,
        left: 10.0,
    });
    app.add_systems(Update, (update_ui_geometry, sync_safe_area_insets).chain());
    let (root, _, authored) = mount_spec(&mut app, &screen, false);
    app.world_mut()
        .entity_mut(root)
        .insert(crate::scene::widgets::UiLocalState(
            screen.composition.as_ref().unwrap().globals.clone(),
        ));
    app.update();

    let expected_padding = UiRect {
        top: px(25.0),
        right: px(15.0),
        bottom: px(35.0),
        left: px(15.0),
    };
    assert_eq!(app.world().get::<Node>(authored).unwrap().padding, expected_padding);

    // Mutate reactive width while UiSafeAreaInsets stays unchanged: padding MUST remain 25/15/35/15!
    app.world_mut()
        .get_mut::<crate::scene::widgets::UiLocalState>(root)
        .unwrap()
        .0
        .insert("layout_v05.boxW".into(), hiraku_script::Value::Int(450));
    app.update();
    let updated = app.world().get::<Node>(authored).unwrap();
    assert_eq!(updated.width, Val::Px(450.0));
    assert_eq!(
        updated.padding, expected_padding,
        "reactive geometry update must preserve active safe-area insets"
    );
}

#[test]
fn astra_p1_6_image_button_preserves_outer_weight_and_child_reactive_dims() {
    let textures = {
        use hiraku_hdp::{Archive, PackOptions, PackageBuilder};
        use std::{path::PathBuf, sync::Arc};
        let mut package = PackageBuilder::new();
        package
            .add_file("settings.hson", br#".{ texturesDir: "textures" }"#)
            .unwrap();
        package
            .add_file(
                "textures/icons.texture.hson",
                br#".{ name: "icons", image: "icons.png", regions: .{ icon: [0, 0, 32, 32] } }"#,
            )
            .unwrap();
        let bytes = package.build(PackOptions::default()).unwrap();
        let archive = Archive::from_bytes(Arc::<[u8]>::from(bytes.volumes[0].clone())).unwrap();
        let store = crate::vfs::HdpArchiveStore::default();
        store
            .publish(Arc::new(archive), PathBuf::from("p1_6_icons.hdp"))
            .unwrap();
        let vfs = crate::vfs::HdpVfs::new_with_config_and_store(
            "unused",
            "hdp://p1_6_icons.hdp/settings.hson",
            "startup.hks",
            store,
        );
        crate::texture::load_texture_catalog(&vfs).unwrap()
    };

    // 1. `button { image("icon").size(32, 32) }.weight(1)` inside a `row` MUST pass flex validation!
    let weighted = eval_with_ctx(
        r#"
        row {
            button { image("icon").size(32, 32) }.weight(1)
        }
        "#,
        UiContext::default(),
        &textures,
    );
    let ScreenNode::Button(btn) = &weighted.root_children()[0] else {
        panic!("expected distinct Button node wrapping sized Image child");
    };
    assert_eq!(btn.layout.weight, Some(1.0));
    assert_eq!(btn.layout.width, None);
    let ScreenNode::Image(img) = &btn.children[0] else {
        panic!("expected child Image node");
    };
    assert_eq!(img.layout.width, Some(Length::Px(32.0)));
    assert_eq!(img.layout.height, Some(Length::Px(32.0)));

    // 2. Child reactive width stays on child Image while outer button applies static override.
    let reactive = eval_with_ctx(
        r#"
        global var iconW: Dim = 24
        box {
            button { image("icon").width(iconW) }.width(100)
        }
        "#,
        UiContext::default(),
        &textures,
    );
    let ScreenNode::Button(btn2) = &reactive.root_children()[0] else {
        panic!("expected distinct Button node");
    };
    assert_eq!(btn2.layout.width, Some(Length::Px(100.0)));
    assert!(btn2.layout.reactive_width.is_none());
    let ScreenNode::Image(img2) = &btn2.children[0] else {
        panic!("expected child Image node");
    };
    assert!(img2.layout.reactive_width.is_some());
}

#[test]
fn astra_p1_7_hover_and_pressed_button_states_never_mutate_layout_nodes() {
    let screen = eval(
        r#"
        row {
            button { box {}.size(40, 20) }
                .hovered { box {}.size(80, 20) }
                .pressed { box {}.size(100, 20) }
            box {}.size(50, 20)
        }
        "#,
    );
    let mut app = make_app();
    app.add_systems(Update, handle_screen_buttons);
    let (root, _, row_e) = mount_spec(&mut app, &screen, true);
    app.world_mut().resource_mut::<ScreenUiState>().active_root = Some(root);

    let btn_e = app.world().get::<Children>(row_e).unwrap()[0];
    let content = app.world().get::<UiButtonContent>(btn_e).unwrap();
    let normal = content.normal;
    let hovered = content.hovered.unwrap();
    let pressed = content.pressed.unwrap();

    // Alternate state groups are layout-independent absolute overlays; normal stays in flow.
    assert_eq!(app.world().get::<Node>(normal).unwrap().position_type, PositionType::Relative);
    assert_eq!(app.world().get::<Node>(hovered).unwrap().position_type, PositionType::Absolute);
    assert_eq!(app.world().get::<Node>(pressed).unwrap().position_type, PositionType::Absolute);
    let initial_normal_node = app.world().get::<Node>(normal).unwrap().clone();
    let initial_hovered_node = app.world().get::<Node>(hovered).unwrap().clone();
    let initial_btn_node = app.world().get::<Node>(btn_e).unwrap().clone();

    app.world_mut().entity_mut(btn_e).insert(PickingInteraction::None);
    for interaction in [
        PickingInteraction::None,
        PickingInteraction::Hovered,
        PickingInteraction::Pressed,
        PickingInteraction::None,
    ] {
        *app.world_mut().get_mut::<PickingInteraction>(btn_e).unwrap() = interaction;
        app.update();
        assert_eq!(*app.world().get::<Node>(normal).unwrap(), initial_normal_node);
        assert_eq!(*app.world().get::<Node>(hovered).unwrap(), initial_hovered_node);
        assert_eq!(*app.world().get::<Node>(btn_e).unwrap(), initial_btn_node);
        let expected_vis = match interaction {
            PickingInteraction::None => (Visibility::Inherited, Visibility::Hidden, Visibility::Hidden),
            PickingInteraction::Hovered => (Visibility::Hidden, Visibility::Inherited, Visibility::Hidden),
            PickingInteraction::Pressed => (Visibility::Hidden, Visibility::Hidden, Visibility::Inherited),
        };
        assert_eq!(*app.world().get::<Visibility>(normal).unwrap(), expected_vis.0);
        assert_eq!(*app.world().get::<Visibility>(hovered).unwrap(), expected_vis.1);
        assert_eq!(*app.world().get::<Visibility>(pressed).unwrap(), expected_vis.2);
    }
}

#[test]
fn astra_p1_8_p2_6_p2_7_non_contain_measure_none_centering_and_material_crop() {
    use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
    let make_image = |w: u32, h: u32| {
        Image::new_fill(
            Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            &[255, 255, 255, 255],
            TextureFormat::Rgba8UnormSrgb,
            bevy::asset::RenderAssetUsages::MAIN_WORLD,
        )
    };

    // 1. P1-8: Unsized `.cover`, `.stretch`, `.none` images all receive independent ContentSize measurement.
    let screen = eval(
        r#"
        row {
            image("save-thumbnail://a").contentFit(.cover)
            image("save-thumbnail://b").contentFit(.stretch)
            image("save-thumbnail://c").contentFit(.none)
        }
        "#,
    );
    let mut app = make_app();
    app.init_asset::<crate::render::ui_quad::UiQuadMaterial>()
        .add_systems(
            Update,
            (sync_ui_image_intrinsic_measure, sync_ui_image_content_fit).chain(),
        );
    let tex_handle = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(make_image(128, 64));
    let (_, _, row_e) = mount_spec(&mut app, &screen, false);
    let imgs: Vec<Entity> = app.world().get::<Children>(row_e).unwrap().iter().collect();
    assert_eq!(imgs.len(), 3);
    for &img_e in &imgs {
        app.world_mut().get_mut::<ImageNode>(img_e).unwrap().image = tex_handle.clone();
        assert!(app.world().get::<UiImageContentFit>(img_e).is_some());
    }
    app.update();
    for &img_e in &imgs {
        assert_eq!(
            app.world().get::<UiImageContentFit>(img_e).unwrap().measured_size,
            Some(Vec2::new(128.0, 64.0)),
            "non-contain image must record intrinsic source dimensions"
        );
    }

    // 2. P2-6: 100x100 source in 200x50 target with `.contentFit(.none)` crops Y to 50 and centers X with 50px padding.
    let none_screen = eval(r#"box { image("save-thumbnail://d").size(200, 50).contentFit(.none) }"#);
    let sq_handle = app
        .world_mut()
        .resource_mut::<Assets<Image>>()
        .add(make_image(100, 100));
    let (_, _, box_e) = mount_spec(&mut app, &none_screen, false);
    let none_img = app.world().get::<Children>(box_e).unwrap()[0];
    app.world_mut().get_mut::<ImageNode>(none_img).unwrap().image = sq_handle.clone();
    app.world_mut().entity_mut(none_img).insert(ComputedNode {
        size: Vec2::new(200.0, 50.0),
        inverse_scale_factor: 1.0,
        ..default()
    });
    app.update();
    let img_node = app.world().get::<ImageNode>(none_img).unwrap();
    let crop = img_node.rect.expect("partial crop rect");
    assert!((crop.min.x - 0.0).abs() < 1e-3 && (crop.max.x - 100.0).abs() < 1e-3);
    assert!((crop.min.y - 25.0).abs() < 1e-3 && (crop.max.y - 75.0).abs() < 1e-3);
    assert_eq!(img_node.visual_box, VisualBox::ContentBox);
    assert_eq!(
        app.world().get::<Node>(none_img).unwrap().padding,
        UiRect {
            top: px(0.0),
            right: px(50.0),
            bottom: px(0.0),
            left: px(50.0),
        }
    );

    // 3. P2-7: MaterialNode<UiQuadMaterial> (projected keyframe / shader / deferred promotion) applies `.contentFit(.cover)` crop.
    let mat_handle = app
        .world_mut()
        .resource_mut::<Assets<crate::render::ui_quad::UiQuadMaterial>>()
        .add(crate::render::ui_quad::UiQuadMaterial {
            image_uv_rect: Vec4::new(0.0, 0.0, 1.0, 1.0),
            image_pixel_rect: None,
            sampling: UVec4::ZERO,
            color: LinearRgba::WHITE,
            uv_u: Vec4::X,
            uv_v: Vec4::Y,
            image: sq_handle.clone(),
            parameters: Vec4::ZERO,
            clock: Vec4::ZERO,
            texture1: sq_handle.clone(),
            texture2: sq_handle.clone(),
            texture3: sq_handle.clone(),
            custom_uniform: None,
            shader: None,
            blend: crate::ui::UiShaderBlend::Alpha,
            alpha_blend: crate::ui::UiShaderAlphaBlend::Inherit,
        });
    let mat_entity = app
        .world_mut()
        .spawn((
            Node::default(),
            ComputedNode {
                size: Vec2::new(200.0, 100.0),
                inverse_scale_factor: 1.0,
                ..default()
            },
            MaterialNode(mat_handle.clone()),
            UiImageContentFit {
                fit: ContentFit::Cover,
                source_rect: None,
                base_padding: [0.0; 4],
                measured_size: None,
            },
        ))
        .id();
    let _ = mat_entity;
    app.update();
    let mat = app
        .world()
        .resource::<Assets<crate::render::ui_quad::UiQuadMaterial>>()
        .get(&mat_handle)
        .unwrap();
    let mat_crop = mat.image_pixel_rect.expect("material cover crop");
    assert!((mat_crop.min.x - 0.0).abs() < 1e-3 && (mat_crop.max.x - 100.0).abs() < 1e-3);
    assert!((mat_crop.min.y - 25.0).abs() < 1e-3 && (mat_crop.max.y - 75.0).abs() < 1e-3);
    assert!((mat.image_uv_rect - Vec4::new(0.0, 0.25, 1.0, 0.75)).length() < 1e-4);
}

#[test]
fn astra_p2_4_p2_5_p2_11_p2_12_position_recompose_diagnostics_and_live_dim() {
    // 1. P2-4: Repeated `.position` preserves prior omitted axis and anchor.
    let pos_screen = eval(
        r#"
        box {
            column {}.position(.pct(50), 20, anchor: .center).position(y: 40)
        }
        "#,
    );
    let ScreenNode::Column(col) = &pos_screen.root_children()[0] else {
        panic!("expected column");
    };
    assert_eq!(col.layout.position_x, Some(Length::Pct(50.0)));
    assert_eq!(col.layout.position_y, Some(Length::Px(40.0)));
    assert_eq!(col.layout.position_anchor, crate::ui::Anchor::Center);

    // 2. P2-5: Completed non-repeating phase animation pose survives recomposition + compose_ui_transforms.
    let mut anim_app = make_app();
    anim_app.add_systems(Update, compose_ui_transforms);
    let spec = crate::script::animation::AnimationSpec::new(
        0.2,
        crate::script::animation::Easing::Linear,
        false,
    );
    let player = UiAnimationPlayer {
        spec,
        elapsed: 0.0,
        phases: Some(vec![
            crate::script::animation::AnimationPhase::Transform(0.0, 1.0, 0.0, 0.0),
            crate::script::animation::AnimationPhase::Transform(45.0, 1.5, 10.0, -5.0),
        ]),
        continuous_rotation: false,
    };
    let finished = crate::scene::ui_keyframes::UiAnimationFinished::of(&player);
    let root = anim_app.world_mut().spawn_empty().id();
    let old_state = UiTransformState {
        authored_offset: Vec2::new(2.0, 3.0),
        authored_rotation: 0.0,
        hover_offset: Vec2::ZERO,
        anim_offset: Vec2::new(10.0, -5.0),
        anim_rotation: 45.0,
        anim_scale: 1.5,
        interaction_scale: 1.0,
    };
    let old_child = anim_app
        .world_mut()
        .spawn((ChildOf(root), finished, old_state, old_state.compose()))
        .id();
    let fresh_state = UiTransformState {
        authored_offset: Vec2::new(2.0, 3.0),
        ..default()
    };
    let new_child = anim_app
        .world_mut()
        .spawn((player, fresh_state, fresh_state.compose()))
        .id();
    let _ = old_child;
    crate::scene::ui_keyframes::preserve_ui_animations(anim_app.world_mut(), root, &[new_child]);
    anim_app.update();
    let final_xform = anim_app.world().get::<UiTransform>(new_child).unwrap();
    assert!((final_xform.rotation.as_degrees() - 45.0).abs() < 1e-2);
    assert!((final_xform.scale.x - 1.5).abs() < 1e-3);
    assert_eq!(final_xform.translation, Val2::px(12.0, -2.0));

    // 3. P2-11: Empty `.size()` / `.minSize()` / `.maxSize()` and circular `.fill()` inside intrinsic `button` rejected.
    for bad in [
        "box { column {}.size() }",
        "box { column {}.minSize() }",
        "box { column {}.maxSize() }",
        "box { button { column {}.fill() } }",
        "box { button { column {}.width(.pct(50)) } }",
    ] {
        assert!(
            eval_result(bad, UiContext::default(), &TextureCatalog::default()).is_err(),
            "runtime must reject `{bad}`"
        );
        let diags = crate::authoring::lint::check_authoring_literals(
            hiraku_schema::ScriptDomain::Ui,
            &[hiraku_script::ScriptSource {
                path: "ui/bad_layout.hks".into(),
                namespace: None,
                source: format!("global fn view() -> UiNode {{ {bad} }}"),
            }],
        );
        assert!(
            diags.iter().any(|d| d.severity == hiraku_script::Severity::Error),
            "static lint must emit an error for `{bad}`, got {diags:?}"
        );
    }

    // 4. P2-12: Public `LiveDim` type alias works in HKS UI helper functions AND schema harvesting!
    let live_dim_eval_src = r#"
        global var panelW: Dim = .pct(50)
        fn sizedBox(w: LiveDim) -> UiNode {
            box {}.width(w).height(40)
        }
        sizedBox(panelW)
    "#;
    let live_screen = eval(live_dim_eval_src);
    let ScreenNode::Box(b) = &live_screen.root else {
        panic!("expected root box");
    };
    assert_eq!(b.layout.width, Some(Length::Pct(50.0)));

    let live_dim_schema_src = r#"
        global fn sizedBox(w: LiveDim) -> UiNode {
            box {}.width(w).height(40)
        }
    "#;
    let harvested = crate::authoring::harvest_script_module_schemas(
        hiraku_schema::ScriptDomain::Ui,
        &hiraku_script::ScriptSource {
            path: "ui/helpers.hks".into(),
            namespace: Some("ui.helpers".into()),
            source: live_dim_schema_src.into(),
        },
    );
    let inv = harvested
        .invocation(&hiraku_schema::CallableKey::namespaced(
            hiraku_schema::ScriptDomain::Ui,
            "ui.helpers",
            "sizedBox",
        ))
        .or_else(|| {
            harvested.invocation(&hiraku_schema::CallableKey::global(
                hiraku_schema::ScriptDomain::Ui,
                "sizedBox",
            ))
        })
        .expect("harvested sizedBox invocation");
    let param = &inv.overloads[0].params[0];
    assert_eq!(param.domain, hiraku_schema::ValueDomain::Dimension);
    assert!(
        param
            .expression_modes
            .contains(&hiraku_schema::ExpressionMode::ReactiveBinding),
        "LiveDim parameter must advertise ReactiveBinding mode, got {:?}",
        param.expression_modes
    );
}
