use super::canvas::resolve_stage_viewport_dimensions;
use super::composite::make_bevy_ui_image;
// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

    use super::*;
    use crate::model::parse_command_list;

    fn solid_rgba(w: u32, h: u32, rgba: [u8; 4]) -> DecodedRgbaImage {
        let mut buf = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..(w * h) {
            buf.extend_from_slice(&rgba);
        }
        DecodedRgbaImage {
            width: w,
            height: h,
            rgba: buf,
        }
    }

    fn make_layer(
        id: &str,
        offset: [f32; 2],
        rect: Option<[f32; 4]>,
        layer: f32,
        blend: PreviewBlendMode,
        mask: Option<CharacterPreviewMask>,
        color: [u8; 4],
    ) -> CharacterPreviewLayer {
        CharacterPreviewLayer {
            part_id: id.into(),
            slot_name: None,
            texture_id: id.into(),
            image_path: PathBuf::from(format!("{id}.png")),
            rect,
            offset,
            layer,
            blend,
            mask,
            color,
        }
    }

    #[test]
    fn compute_composite_bounds_maps_y_up_offsets_to_top_left_canvas() {
        let bounds = compute_composite_bounds(&[
            ([0.0, 0.0], [100.0, 200.0]),
            ([10.0, 100.0], [40.0, 40.0]),
        ])
        .expect("valid bounds");
        assert_eq!(bounds.min_x, -50.0);
        assert_eq!(bounds.max_x, 50.0);
        assert_eq!(bounds.min_y, -100.0);
        assert_eq!(bounds.max_y, 120.0);
        assert_eq!(bounds.width(), 100.0);
        assert_eq!(bounds.height(), 220.0);

        let head_rect = bounds.layer_canvas_rect([10.0, 100.0], [40.0, 40.0]);
        assert_eq!(head_rect, [40.0, 0.0, 40.0, 40.0]);

        let body_rect = bounds.layer_canvas_rect([0.0, 0.0], [100.0, 200.0]);
        assert_eq!(body_rect, [0.0, 20.0, 100.0, 200.0]);
    }

    #[test]
    fn composite_layers_applies_atlas_rect_stencil_mask_and_multiply_blend() {
        let base_img = solid_rgba(8, 8, [255, 255, 255, 255]);
        let base_layer = make_layer(
            "base",
            [0.0, 0.0],
            None,
            1.0,
            PreviewBlendMode::Normal,
            None,
            [255, 255, 255, 255],
        );

        let mut mask_writer_img = solid_rgba(8, 8, [0, 0, 0, 0]);
        for y in 0..8 {
            for x in 0..4 {
                let i = ((y * 8 + x) * 4) as usize;
                mask_writer_img.rgba[i..i + 4].copy_from_slice(&[200, 0, 0, 255]);
            }
        }
        let writer_layer = make_layer(
            "eyes",
            [0.0, 0.0],
            None,
            2.0,
            PreviewBlendMode::Normal,
            Some(CharacterPreviewMask {
                kind: PreviewMaskKind::Write,
                reference: 1,
                visible: true,
                coverage: PreviewMaskCoverage::Stencil,
            }),
            [255, 255, 255, 255],
        );

        let reader_img = solid_rgba(8, 8, [0, 0, 255, 255]);
        let reader_layer = make_layer(
            "hair_clip",
            [0.0, 0.0],
            None,
            3.0,
            PreviewBlendMode::Normal,
            Some(CharacterPreviewMask {
                kind: PreviewMaskKind::Read,
                reference: 1,
                visible: true,
                coverage: PreviewMaskCoverage::Stencil,
            }),
            [255, 255, 255, 255],
        );

        let (rgba, out_size, src_size) = composite_layers_rgba(
            &[
                (&base_layer, &base_img),
                (&writer_layer, &mask_writer_img),
                (&reader_layer, &reader_img),
            ],
            64,
            PreviewBackdrop::Dark,
        )
        .expect("composite succeeds");
        assert_eq!(out_size, UVec2::new(8, 8));
        assert_eq!(src_size, UVec2::new(8, 8));

        let left_px = ((4 * 8 + 1) * 4) as usize;
        assert_eq!(&rgba[left_px..left_px + 4], &[0, 0, 255, 255]);

        let right_px = ((4 * 8 + 6) * 4) as usize;
        assert_eq!(&rgba[right_px..right_px + 4], &[255, 255, 255, 255]);
    }

    #[test]
    fn hks_snippet_generation_and_actor_var_detection() {
        let script = r#"
let speaker = char("actor_a")
bg("bg/room").show()
"#;
        assert_eq!(
            find_bound_actor_var(script, "actor_a").as_deref(),
            Some("speaker")
        );
        assert_eq!(find_bound_actor_var(script, "actor_b"), None);

        assert_eq!(
            format_character_hks_chain("actor_a", Some("speaker"), &[], HksChainOptions::default()),
            "speaker.show()"
        );
        assert_eq!(
            format_character_hks_chain(
                "actor_a",
                Some("speaker"),
                &["Smile".into(), "ArmR2".into()],
                HksChainOptions::default(),
            ),
            r#"speaker.pose("Smile").pose("ArmR2").show()"#
        );
        assert_eq!(
            format_character_hks_chain(
                "actor_a",
                Some("speaker"),
                &["Smile".into()],
                HksChainOptions {
                    include_show: false,
                    placement: HksPlacementPreset::Left,
                    scale: HksScalePreset::S075,
                }
            ),
            r#"speaker.pose("Smile").at(.left).scale(0.75)"#
        );
        assert_eq!(
            format_character_hks_chain(
                "actor_b",
                None,
                &["Default".into()],
                HksChainOptions::default(),
            ),
            r#"char("actor_b").pose("Default").show()"#
        );
        assert_eq!(
            format_texture_hks_snippet("bg/courtyard"),
            r#"bg("bg/courtyard").show()"#
        );
        assert_eq!(
            format_texture_hks_snippet("cg/ending_01"),
            r#"cg("cg/ending_01").show()"#
        );
    }

    #[test]
    fn cross_module_actor_var_discovery_supports_first_class_modules_and_globals() {
        let cast_module = r#"
global let protagonist = char("actor_a")
global let sidekick = char("actor_b")
let private_helper = char("actor_d")
"#;
        let unrelated_script = r#"
let private_npc = char("actor_c")
"#;
        let active_destructure = r#"
let .{ protagonist, sidekick } = @cast

bg("bg/room").show()
"#;
        let active_alias = r#"
let cast = @scripts.cast
"#;
        let active_local_override = r#"
let .{ protagonist } = @cast
let custom_ref = char("actor_a")
"#;
        let active_no_binding = r#"
bg("bg/room").show()
"#;

        let project_docs = [
            ("scripts/cast.hks", cast_module),
            ("scripts/other.hks", unrelated_script),
        ];

        assert_eq!(
            find_bound_actor_var_in_sources(Some(active_destructure), project_docs, "actor_a")
                .as_deref(),
            Some("protagonist")
        );
        assert_eq!(
            find_bound_actor_var_in_sources(Some(active_destructure), project_docs, "actor_b")
                .as_deref(),
            Some("sidekick")
        );
        assert_eq!(
            find_bound_actor_var_in_sources(Some(active_alias), project_docs, "actor_b")
                .as_deref(),
            Some("cast.sidekick")
        );
        assert_eq!(
            find_bound_actor_var_in_sources(Some(active_local_override), project_docs, "actor_a")
                .as_deref(),
            Some("custom_ref")
        );
        assert_eq!(
            find_bound_actor_var_in_sources(Some(active_no_binding), project_docs, "actor_a")
                .as_deref(),
            Some("protagonist")
        );
        assert_eq!(
            find_bound_actor_var_in_sources(Some(active_no_binding), project_docs, "actor_c"),
            None
        );
        assert_eq!(
            find_bound_actor_var_in_sources(Some(active_destructure), project_docs, "actor_d"),
            None
        );
    }

    #[test]
    fn insert_raw_snippet_preserves_indentation_after_selected_command() {
        let src = "choice {\n    option(\"Go\") {\n        \"Narrator\": \"Line 1\"\n    }\n}\n";
        let (items, _) = parse_command_list(src);
        let dialogue = items
            .iter()
            .find(|c| {
                c.kind == crate::model::CommandKind::Dialogue && c.raw_source.contains("Line 1")
            })
            .expect("dialogue command");
        let next = insert_raw_snippet_after(
            src,
            Some(dialogue),
            r#"char("actor_a").pose("Smile").show()"#,
        );
        assert!(
            next.contains(
                "        \"Narrator\": \"Line 1\"\n        char(\"actor_a\").pose(\"Smile\").show()\n"
            ),
            "unexpected inserted source:\n{next}"
        );
    }

    #[test]
    fn cursor_anchored_zoom_has_zero_drift_during_coupled_animation() {
        let mut zoom = 1.0_f32;
        let mut pan = Vec2::new(20.0, -15.0);
        let anchor = Vec2::new(140.0, -95.0);
        let image_pt_before = (anchor - pan) / zoom;

        let (target_zoom, target_pan) = apply_cursor_anchored_zoom(zoom, pan, anchor, 2.4);
        let image_pt_target = (anchor - target_pan) / target_zoom;
        assert!((image_pt_before - image_pt_target).length() < 1e-4);

        for _ in 0..40 {
            let (nz, np, anim) = step_coupled_preview_zoom(zoom, target_zoom, pan, target_pan, 1.0 / 60.0);
            zoom = nz;
            pan = np;
            let image_pt_now = (anchor - pan) / zoom;
            assert!(
                (image_pt_before - image_pt_now).length() < 1e-3,
                "anchor drifted during frame: before={image_pt_before:?} now={image_pt_now:?}"
            );
            if !anim {
                break;
            }
        }
        assert!((zoom - target_zoom).abs() < 1e-3);
        assert!((pan - target_pan).length() < 0.25);
    }

    #[test]
    fn frame_zero_relative_layout_and_window_fallback_when_stage_is_unmeasured() {
        use bevy::{
            app::{HierarchyPropagatePlugin, PropagateSet},
            camera::{ComputedCameraValues, RenderTargetInfo},
            text::{FontCx, RemSize},
            ui::{
                ComputedUiRenderTargetInfo, ComputedUiTargetCamera, UiScale, ui_layout_system,
                ui_surface::UiSurface, update::propagate_ui_target_cameras,
            },
            window::PrimaryWindow,
        };

        // 1. Verify window-derived fallback stage geometry when `CharStageViewport`
        // `ComputedNode` is `(0, 0)` on Frame 0 of switching into the Characters workspace tab.
        let (docked_outer, docked_inner) = resolve_stage_viewport_dimensions(
            Some(Vec2::ZERO),
            Some(Vec2::new(1760.0, 980.0)),
            false,
        );
        assert_eq!(docked_outer, Vec2::new(1064.0, 868.0));
        assert_eq!(docked_inner, Vec2::new(1036.0, 840.0));

        let (detached_outer, detached_inner) = resolve_stage_viewport_dimensions(
            None,
            Some(Vec2::new(1360.0, 840.0)),
            true,
        );
        assert_eq!(detached_outer, Vec2::new(664.0, 754.0));
        assert_eq!(detached_inner, Vec2::new(636.0, 726.0));

        let (clamped_outer, clamped_inner) = resolve_stage_viewport_dimensions(
            Some(Vec2::ZERO),
            Some(Vec2::new(800.0, 240.0)),
            false,
        );
        assert_eq!(clamped_outer, Vec2::new(298.0, 188.0));
        assert_eq!(clamped_inner, Vec2::new(270.0, 160.0));

        let (measured_outer, measured_inner) = resolve_stage_viewport_dimensions(
            Some(Vec2::new(920.0, 700.0)),
            Some(Vec2::new(1760.0, 980.0)),
            false,
        );
        assert_eq!(measured_outer, Vec2::new(920.0, 700.0));
        assert_eq!(measured_inner, Vec2::new(892.0, 672.0));

        // 2. Build a real Bevy UI + Taffy layout app starting on `WorkbenchWorkspaceTab::Story`
        // (where `WorkbenchCharactersBody` is `Display::None` so `CharStageViewport`
        // `ComputedNode::size()` is `(0, 0)`), then switch to `Characters` and verify Frame 0
        // `PositionType::Relative` offsets (`left == pan.x`, `top == pan.y`), window-derived
        // `disp_w × disp_h`, mutual exclusion of `CharCanvasImage` and `CharEmptyLabel`, and
        // zoomed-in `disp_w > stage_outer.x` never expanding `CharStageViewport`.
        let mut demo_project = EditorProject::load_embedded_demo();
        let live_doc = CharacterDocument::new_with_kind("hero_live", ActorKind::Video);
        demo_project
            .psd_overlay
            .insert_text("characters/hero_live.char.hson", &live_doc.to_hson());
        let mut composer_state = CharacterComposerState::default();
        composer_state.loaded_char_id = Some("hero_live".to_string());
        composer_state.doc = Some(live_doc);

        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            bevy::asset::AssetPlugin::default(),
            HierarchyPropagatePlugin::<ComputedUiTargetCamera>::new(PostUpdate),
            HierarchyPropagatePlugin::<ComputedUiRenderTargetInfo>::new(PostUpdate),
        ))
        .init_asset::<Image>()
        .init_resource::<Time>()
        .init_resource::<UiSurface>()
        .init_resource::<UiScale>()
        .init_resource::<FontCx>()
        .init_resource::<RemSize>()
        .insert_resource(AppViewMode::Workbench)
        .insert_resource(WorkbenchWorkspaceTab::Story)
        .init_resource::<MultiWindowManager>()
        .insert_resource(demo_project)
        .insert_resource(composer_state)
        .init_resource::<CharacterPreviewState>()
        .init_resource::<CharacterPreviewTarget>()
        .init_resource::<VideoCharacterPreviewOutput>()
        .init_resource::<GltfCharacterPreviewOutput>()
        .add_message::<RequestRedraw>()
        .add_systems(
            Update,
            (
                sync_characters_workspace_ui,
                sync_character_preview_target,
                sync_live_character_preview_canvas,
                animate_character_canvas_transform,
            )
                .chain(),
        )
        .add_systems(
            PostUpdate,
            (
                propagate_ui_target_cameras
                    .before(PropagateSet::<ComputedUiTargetCamera>::default())
                    .before(PropagateSet::<ComputedUiRenderTargetInfo>::default()),
                ui_layout_system
                    .after(PropagateSet::<ComputedUiTargetCamera>::default())
                    .after(PropagateSet::<ComputedUiRenderTargetInfo>::default()),
            ),
        );

        let mut primary_win = Window::default();
        primary_win.resolution.set_physical_resolution(1760, 980);
        primary_win.resolution.set_scale_factor(1.0);
        app.world_mut().spawn((primary_win, PrimaryWindow));

        let cam_ent = app
            .world_mut()
            .spawn((
                Camera2d,
                Camera {
                    computed: ComputedCameraValues {
                        target_info: Some(RenderTargetInfo {
                            physical_size: UVec2::new(1760, 980),
                            scale_factor: 1.0,
                        }),
                        ..default()
                    },
                    ..default()
                },
            ))
            .id();

        let dummy_img = make_bevy_ui_image(vec![255; 16], UVec2::new(2, 2));
        let dummy_handle = app.world_mut().resource_mut::<Assets<Image>>().add(dummy_img);

        // Mirror the exact Workbench -> Characters tab chrome hierarchy:
        // top toolbar (40px) + Characters body (padding 6px -> 330px left, center w/ 1px border
        // & 34px header + CharStageViewport w/ 14px padding, 340px right) + status bar (24px).
        let workbench_root = app
            .world_mut()
            .spawn((
                Node {
                    width: px(1760),
                    height: px(980),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    align_items: AlignItems::Stretch,
                    ..default()
                },
                UiTargetCamera(cam_ent),
            ))
            .id();
        let top_bar = app
            .world_mut()
            .spawn(Node {
                width: percent(100),
                height: px(40),
                flex_shrink: 0.0,
                ..default()
            })
            .id();
        let chars_body = app
            .world_mut()
            .spawn(Node {
                width: percent(100),
                flex_grow: 1.0,
                flex_basis: px(0),
                min_height: px(0),
                display: Display::None,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Stretch,
                padding: UiRect::all(px(6)),
                overflow: Overflow::clip(),
                ..default()
            })
            .id();
        let status_bar = app
            .world_mut()
            .spawn(Node {
                width: percent(100),
                height: px(24),
                flex_shrink: 0.0,
                ..default()
            })
            .id();
        app.world_mut()
            .entity_mut(workbench_root)
            .add_children(&[top_bar, chars_body, status_bar]);

        let ws_root = app
            .world_mut()
            .spawn((
                Node {
                    width: percent(100),
                    height: percent(100),
                    min_height: px(0),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Stretch,
                    column_gap: px(6),
                    overflow: Overflow::clip(),
                    ..default()
                },
                CharactersWorkspaceRoot,
            ))
            .id();
        app.world_mut().entity_mut(chars_body).add_child(ws_root);

        let left_pane = app
            .world_mut()
            .spawn(Node {
                width: px(330),
                flex_shrink: 0.0,
                height: percent(100),
                ..default()
            })
            .id();
        let center_pane = app
            .world_mut()
            .spawn(Node {
                flex_grow: 1.0,
                flex_basis: px(0),
                min_width: px(300),
                height: percent(100),
                min_height: px(0),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Stretch,
                border: UiRect::all(px(1)),
                overflow: Overflow::clip(),
                ..default()
            })
            .id();
        let right_pane = app
            .world_mut()
            .spawn(Node {
                width: px(340),
                flex_shrink: 0.0,
                height: percent(100),
                ..default()
            })
            .id();
        app.world_mut()
            .entity_mut(ws_root)
            .add_children(&[left_pane, center_pane, right_pane]);

        let canvas_hdr = app
            .world_mut()
            .spawn(Node {
                width: percent(100),
                height: px(34),
                flex_shrink: 0.0,
                ..default()
            })
            .id();
        let stage_ent = app
            .world_mut()
            .spawn((
                Node {
                    width: percent(100),
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_width: px(0),
                    min_height: px(0),
                    display: Display::Flex,
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    overflow: Overflow::clip(),
                    padding: UiRect::all(px(14)),
                    ..default()
                },
                CharStageViewport,
            ))
            .id();
        app.world_mut()
            .entity_mut(center_pane)
            .add_children(&[canvas_hdr, stage_ent]);

        let img_ent = app
            .world_mut()
            .spawn((
                Node {
                    position_type: PositionType::Relative,
                    left: px(0),
                    top: px(0),
                    width: px(0),
                    height: px(0),
                    flex_shrink: 0.0,
                    display: Display::None,
                    ..default()
                },
                ImageNode::default(),
                CharCanvasImage,
            ))
            .id();
        let empty_ent = app
            .world_mut()
            .spawn((Node::default(), Text::new("Empty"), CharEmptyLabel))
            .id();
        app.world_mut()
            .entity_mut(stage_ent)
            .add_children(&[img_ent, empty_ent]);

        // Run one frame on the Story tab: `chars_body` is `Display::None`, so `CharStageViewport`
        // `ComputedNode::size()` is `(0, 0)`.
        app.update();
        assert_eq!(
            app.world().get::<ComputedNode>(stage_ent).unwrap().size(),
            Vec2::ZERO
        );

        // Configure a live 700×1400 character preview with pan = (24, -16) and switch to the
        // Characters tab on Frame 0 (while `CharStageViewport` `ComputedNode` is still `(0, 0)`
        // during `Update`, before `PostUpdate` runs Taffy layout).
        let pan = Vec2::new(24.0, -16.0);
        {
            let proj_root = app.world().resource::<EditorProject>().root.clone();
            let proj_rev = app.world().resource::<EditorProject>().revision;
            let mut st = app.world_mut().resource_mut::<CharacterPreviewState>();
            st.last_target_root = Some(proj_root.clone());
            st.last_project_revision = proj_rev;
            st.selected_character = Some("hero_live".into());
            st.active_actor_kind = ActorKind::Video;
            st.fit_to_stage = true;
            st.zoom = 1.0;
            st.target_zoom = 1.0;
            st.pan = pan;
            st.target_pan = pan;
            st.ui_dirty = false;
            st.render_dirty = false;

            *app.world_mut().resource_mut::<CharacterPreviewTarget>() = CharacterPreviewTarget {
                active: true,
                project_root: proj_root,
                character_id: Some("hero_live".into()),
                kind: ActorKind::Video,
                ..default()
            };
            *app.world_mut().resource_mut::<VideoCharacterPreviewOutput>() =
                VideoCharacterPreviewOutput {
                    handle: Some(dummy_handle.clone()),
                    size: UVec2::new(700, 1400),
                    source_size: UVec2::new(700, 1400),
                    status: None,
                    active_clip: None,
                    playing: true,
                };
            app.world_mut()
                .entity_mut(chars_body)
                .get_mut::<Node>()
                .unwrap()
                .display = Display::Flex;
            *app.world_mut().resource_mut::<WorkbenchWorkspaceTab>() =
                WorkbenchWorkspaceTab::Characters;
        }

        // Frame 0: `Update` runs BEFORE Taffy measures `CharStageViewport`, then `PostUpdate`
        // runs Taffy on the newly visible Characters tab.
        app.update();

        let img_node = app.world().get::<Node>(img_ent).unwrap();
        let empty_node = app.world().get::<Node>(empty_ent).unwrap();
        assert_eq!(img_node.display, Display::Flex);
        assert_eq!(empty_node.display, Display::None);
        assert_eq!(img_node.position_type, PositionType::Relative);
        assert_eq!(img_node.flex_shrink, 0.0);
        assert_eq!(img_node.left, px(pan.x));
        assert_eq!(img_node.top, px(pan.y));
        // Window-derived fallback stage inner size is 1036×840, fitting 700×1400 at 0.6x -> 420×840
        // on Frame 0 (zero 1-frame scale pop vs Frame 1!).
        match img_node.width {
            Val::Px(w) => assert!((w - 420.0).abs() < 1e-3, "expected ~420px width, got {w}"),
            other => panic!("expected Val::Px width, got {other:?}"),
        }
        match img_node.height {
            Val::Px(h) => assert!((h - 840.0).abs() < 1e-3, "expected ~840px height, got {h}"),
            other => panic!("expected Val::Px height, got {other:?}"),
        }

        let stage_computed = app.world().get::<ComputedNode>(stage_ent).unwrap();
        assert_eq!(stage_computed.size(), Vec2::new(1064.0, 868.0));

        let stage_center = app
            .world()
            .get::<UiGlobalTransform>(stage_ent)
            .unwrap()
            .to_scale_angle_translation()
            .2;
        let img_center_frame0 = app
            .world()
            .get::<UiGlobalTransform>(img_ent)
            .unwrap()
            .to_scale_angle_translation()
            .2;
        assert!(
            (img_center_frame0 - (stage_center + pan)).length() < 0.5,
            "Frame 0 image center {img_center_frame0:?} must equal stage center + pan {:?}",
            stage_center + pan
        );

        // Frame 1: verify zero position jump and zero scale change from Frame 0 -> Frame 1.
        app.update();
        let img_center_frame1 = app
            .world()
            .get::<UiGlobalTransform>(img_ent)
            .unwrap()
            .to_scale_angle_translation()
            .2;
        assert!(
            (img_center_frame1 - img_center_frame0).length() < 1e-3,
            "image jumped between Frame 0 ({img_center_frame0:?}) and Frame 1 ({img_center_frame1:?})"
        );

        // 3. Zoom way in (`disp_w = 2520 > stage_outer.x = 1064`) and verify `CharStageViewport`
        // NEVER expands beyond `1064 × 868` while `CharCanvasImage` keeps its full zoomed size.
        {
            let mut st = app.world_mut().resource_mut::<CharacterPreviewState>();
            st.fit_to_stage = false;
            st.zoom = 6.0;
            st.target_zoom = 6.0;
            st.canvas_transform_dirty = true;
        }
        app.update();

        let stage_zoomed = app.world().get::<ComputedNode>(stage_ent).unwrap().size();
        let img_zoomed = app.world().get::<ComputedNode>(img_ent).unwrap().size();
        assert_eq!(
            stage_zoomed,
            Vec2::new(1064.0, 868.0),
            "zoomed-in Relative CharCanvasImage must never expand CharStageViewport"
        );
        assert!(
            (img_zoomed - Vec2::new(2520.0, 5040.0)).length() < 0.5,
            "expected zoomed image size ~2520×5040, got {img_zoomed:?}"
        );
    }

    #[test]
    fn nested_roster_scroll_chains_at_edge_persists_offset_and_snippet_drawer_uses_collapsible_section() {
        use crate::ui::widgets::EditorWidgetsPlugin;
        use bevy::camera::NormalizedRenderTarget;
        use bevy::input::touch::TouchPhase;
        use bevy::picking::backend::HitData;
        use bevy::picking::events::{Pointer, PointerScroll};
        use bevy::picking::pointer::{Location, PointerId};

        let mut app = App::new();
        app.add_plugins(EditorWidgetsPlugin)
            .init_resource::<CharacterPreviewState>()
            .add_systems(Update, super::canvas::persist_roster_scroll);
        app.world_mut().register_component::<Window>();

        let left = app
            .world_mut()
            .spawn((
                CharLeftScrollArea,
                ScrollContainer {
                    axis: ScrollAxis::Vertical,
                    boundary: BoundaryPolicy::Contain,
                    extent: ScrollExtent::Explicit(Vec2::new(0.0, 120.0)),
                },
            ))
            .id();
        let roster = app
            .world_mut()
            .spawn((
                ChildOf(left),
                CharRosterScrollArea,
                ScrollContainer {
                    axis: ScrollAxis::Vertical,
                    boundary: BoundaryPolicy::BubbleAtEdge,
                    extent: ScrollExtent::Explicit(Vec2::new(0.0, 40.0)),
                },
            ))
            .id();
        let drawer = app.world_mut().spawn(CharSnippetDrawer).id();
        let body = app
            .world_mut()
            .spawn((ChildOf(drawer), CharSnippetCollapsibleBox))
            .id();
        assert!(
            !app.world()
                .get::<CollapsibleSection>(drawer)
                .unwrap()
                .expanded
        );
        assert!(app.world().get::<CollapsibleSectionBody>(body).is_some());

        let mk_scroll = |y: f32| PointerScroll {
            entity: roster,
            pointer: Pointer::new(
                PointerId::Mouse,
                Location {
                    target: NormalizedRenderTarget::None {
                        width: 400,
                        height: 400,
                    },
                    position: Vec2::ZERO,
                },
            ),
            unit: MouseScrollUnit::Pixel,
            x: 0.0,
            y,
            hit: HitData::new(roster, 0.0, None, None),
            phase: TouchPhase::Moved,
        };

        // First wheel gesture scrolls the nested roster box without scrolling the outer left pane.
        app.world_mut().trigger(mk_scroll(-40.0));
        app.update();
        assert_eq!(app.world().get::<ScrollPosition>(roster).unwrap().y, 40.0);
        assert_eq!(app.world().get::<ScrollPosition>(left).unwrap().y, 0.0);
        assert_eq!(
            app.world()
                .resource::<CharacterPreviewState>()
                .roster_scroll_y,
            40.0
        );

        // Once the nested roster hits its bottom edge, BubbleAtEdge chains cleanly into CharLeftScrollArea.
        app.world_mut().trigger(mk_scroll(-25.0));
        app.update();
        assert_eq!(app.world().get::<ScrollPosition>(roster).unwrap().y, 40.0);
        assert_eq!(app.world().get::<ScrollPosition>(left).unwrap().y, 25.0);
    }
