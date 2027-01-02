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
            texture_type: PreviewTextureType::Color,
            color_space: PreviewColorSpace::Srgb,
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
            virtual_path: format!("{id}.png"),
            descriptor_path: None,
            image_path: PathBuf::from(format!("{id}.png")),
            rect,
            offset,
            layer,
            blend,
            mask,
            color,
            texture_type: PreviewTextureType::Color,
            color_space: PreviewColorSpace::Srgb,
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
bg("bg/room")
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
            r#"bg("bg/courtyard")"#
        );
        assert_eq!(
            format_texture_hks_snippet("cg/ending_01"),
            r#"cg("cg/ending_01")"#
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

bg("bg/room")
"#;
        let active_alias = r#"
let cast = @scripts.cast
"#;
        let active_local_override = r#"
let .{ protagonist } = @cast
let custom_ref = char("actor_a")
"#;
        let active_no_binding = r#"
bg("bg/room")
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

    fn unique_preview_temp_dir(prefix: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "hiraku_editor_char_preview_{prefix}_{}_{}",
            std::process::id(),
            n
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn save_solid_png(path: &Path, w: u32, h: u32, rgba: [u8; 4]) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create png parent dir");
        }
        image::RgbaImage::from_pixel(w, h, image::Rgba(rgba))
            .save(path)
            .expect("save png");
    }

    #[test]
    fn character_preview_renders_composite_texture_hson_with_replace_offset() {
        let dir = unique_preview_temp_dir("composite_char");
        std::fs::write(dir.join("settings.hson"), ".{}\n").unwrap();

        let stand_dir = dir.join("textures/stand");
        save_solid_png(&stand_dir.join("bases/hero_base.png"), 8, 8, [220, 40, 40, 255]);
        save_solid_png(&stand_dir.join("diffs/hero_smile.png"), 4, 4, [40, 220, 60, 255]);
        std::fs::write(
            stand_dir.join("hero_smile.texture.hson"),
            r#".{
                name: "stand/hero_smile",
                layers: [
                    .{ image: "bases/hero_base.png" },
                    .{ image: "diffs/hero_smile.png", offset: (2, 2), blend: "replace" },
                ],
            }"#,
        )
        .unwrap();

        let char_dir = dir.join("characters");
        std::fs::create_dir_all(&char_dir).unwrap();
        std::fs::write(
            char_dir.join("hero.char.hson"),
            r#".{
                name: "hero",
                slots: ["pose"],
                defaultExpression: "smile",
                parts: .{
                    "smile": .{ texture: "stand/hero_smile", slot: "pose", offset: (0.0, 0.0), layer: 0 },
                },
                expressions: .{
                    "smile": ["smile"],
                },
            }"#,
        )
        .unwrap();

        let catalog = AuthoringPreviewCatalog::load(&dir).expect("load preview catalog");
        let spec = catalog
            .compose_character("hero", &["smile".to_string()])
            .expect("compose character");
        assert_eq!(spec.layers.len(), 1);
        assert!(
            spec.layers[0]
                .image_path
                .to_string_lossy()
                .ends_with(".texture.hson"),
            "composite character part should reference .texture.hson: {:?}",
            spec.layers[0].image_path
        );

        let mut cache = DecodedImageCache::default();
        let (img, src_size) = render_character_preview_image(
            &spec,
            PreviewBackdrop::Dark,
            &mut cache,
            Some(&dir),
            None,
            1,
            BlendSpace::Linear,
        )
        .expect("composite .texture.hson character preview should render without extension error");
        assert_eq!(src_size, UVec2::new(8, 8));
        assert_eq!(img.size(), UVec2::new(8, 8));

        let data = img.data.as_ref().expect("rendered RGBA data");
        let px = |x: u32, y: u32| -> [u8; 4] {
            let i = ((y * 8 + x) * 4) as usize;
            [data[i], data[i + 1], data[i + 2], data[i + 3]]
        };
        // Corner (0, 0) stays red base; replaced center (3, 3) is green diff.
        assert_eq!(px(0, 0), [220, 40, 40, 255]);
        assert_eq!(px(3, 3), [40, 220, 60, 255]);

        // Texture Preview Lightbox path resolves composite descriptor authoritatively without filename guessing.
        let tex_spec = catalog
            .resolve_texture("stand/hero_smile")
            .expect("resolve composite texture");
        assert!(tex_spec.virtual_path.ends_with(".texture.hson"));
        let (lb_img, lb_src) = render_texture_preview_image(
            &tex_spec,
            PreviewBackdrop::Dark,
            &mut cache,
            Some(&dir),
            None,
            1,
            BlendSpace::Linear,
        )
        .expect("lightbox composite texture preview");
        assert_eq!(lb_src, UVec2::new(8, 8));
        let lb_data = lb_img.data.as_ref().expect("lightbox RGBA data");
        let center_i = ((3 * 8 + 3) * 4) as usize;
        assert_eq!(&lb_data[center_i..center_i + 4], &[40, 220, 60, 255]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn character_and_texture_preview_render_atlas_region_texture_hson() {
        let dir = unique_preview_temp_dir("atlas_region");
        std::fs::write(dir.join("settings.hson"), ".{}\n").unwrap();

        let tex_dir = dir.join("textures");
        std::fs::create_dir_all(&tex_dir).unwrap();
        let mut atlas = image::RgbaImage::new(16, 8);
        for y in 0..8 {
            for x in 0..16 {
                let color = if x < 8 {
                    [230, 30, 30, 255]
                } else {
                    [30, 60, 235, 255]
                };
                atlas.put_pixel(x, y, image::Rgba(color));
            }
        }
        atlas.save(tex_dir.join("sheet.png")).unwrap();
        std::fs::write(
            tex_dir.join("sheet.texture.hson"),
            r#".{
                image: "sheet.png",
                regions: .{
                    "atlas/left": [0, 0, 8, 8],
                    "atlas/right": .{ rect: [8, 0, 8, 8] },
                },
            }"#,
        )
        .unwrap();

        let char_dir = dir.join("characters");
        std::fs::create_dir_all(&char_dir).unwrap();
        std::fs::write(
            char_dir.join("atlas_hero.char.hson"),
            r#".{
                name: "atlas_hero",
                slots: ["pose"],
                defaultExpression: "right",
                parts: .{
                    "right": .{ texture: "atlas/right", slot: "pose", offset: (0.0, 0.0), layer: 0 },
                },
                expressions: .{
                    "right": ["right"],
                },
            }"#,
        )
        .unwrap();

        let catalog = AuthoringPreviewCatalog::load(&dir).expect("load atlas catalog");
        let char_spec = catalog
            .compose_character("atlas_hero", &["right".to_string()])
            .expect("compose atlas character");
        let mut cache = DecodedImageCache::default();
        let (char_img, char_src) = render_character_preview_image(
            &char_spec,
            PreviewBackdrop::Dark,
            &mut cache,
            Some(&dir),
            None,
            1,
            BlendSpace::Linear,
        )
        .expect("atlas character preview renders");
        assert_eq!(char_src, UVec2::new(8, 8));
        let char_data = char_img.data.as_ref().expect("atlas char RGBA");
        let sample_i = ((4 * 8 + 4) * 4) as usize;
        assert_eq!(&char_data[sample_i..sample_i + 4], &[30, 60, 235, 255]);

        let tex_spec = catalog
            .resolve_texture("atlas/left")
            .expect("resolve atlas region texture");
        let (tex_img, tex_src) = render_texture_preview_image(
            &tex_spec,
            PreviewBackdrop::Dark,
            &mut cache,
            Some(&dir),
            None,
            1,
            BlendSpace::Linear,
        )
        .expect("atlas texture preview renders");
        assert_eq!(tex_src, UVec2::new(8, 8));
        let tex_data = tex_img.data.as_ref().expect("atlas tex RGBA");
        assert_eq!(&tex_data[sample_i..sample_i + 4], &[230, 30, 30, 255]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn t2_rejects_huge_or_invalid_atlas_rects_and_hard_caps_output_axes() {
        let src = solid_rgba(16, 16, [100, 150, 200, 255]);
        // Fractional SpriteAtlas rect is accepted and safely aligned to pixel bounds.
        let frac_layer = make_layer(
            "frac",
            [0.0, 0.0],
            Some([0.5, 0.25, 8.0, 7.75]),
            0.0,
            PreviewBlendMode::Normal,
            None,
            [255, 255, 255, 255],
        );
        assert!(
            composite_layers_rgba(&[(&frac_layer, &src)], 1024, PreviewBackdrop::Dark).is_ok(),
            "fractional atlas rect within bounds must be accepted"
        );

        for bad_rect in [
            [0.0, 0.0, 1e12, 1e12],
            [0.0, 0.0, f32::INFINITY, 16.0],
            [0.0, 0.0, f32::NAN, 16.0],
            [-1.0, 0.0, 8.0, 8.0],
            [0.0, 0.0, 0.0, 8.0],
            [8.0, 0.0, 12.0, 8.0], // exceeds width 16
            [8.5, 0.0, 8.0, 8.0],  // fractional sum 16.5 exceeds width 16
        ] {
            let layer = make_layer(
                "bad",
                [0.0, 0.0],
                Some(bad_rect),
                0.0,
                PreviewBlendMode::Normal,
                None,
                [255, 255, 255, 255],
            );
            assert!(
                composite_layers_rgba(&[(&layer, &src)], 1024, PreviewBackdrop::Dark).is_err(),
                "invalid atlas rect {bad_rect:?} must be rejected"
            );
        }

        // Non-finite offset must be rejected.
        let bad_off = make_layer(
            "bad_off",
            [f32::INFINITY, 0.0],
            None,
            0.0,
            PreviewBlendMode::Normal,
            None,
            [255, 255, 255, 255],
        );
        assert!(composite_layers_rgba(&[(&bad_off, &src)], 64, PreviewBackdrop::Dark).is_err());

        // Huge finite offsets still hard-cap both output dimensions to <= max_dim.
        let left = make_layer(
            "left",
            [-5000.0, 0.0],
            None,
            0.0,
            PreviewBlendMode::Normal,
            None,
            [255, 255, 255, 255],
        );
        let right = make_layer(
            "right",
            [5000.0, 0.0],
            None,
            1.0,
            PreviewBlendMode::Normal,
            None,
            [255, 255, 255, 255],
        );
        let (_, out_size, _) =
            composite_layers_rgba(&[(&left, &src), (&right, &src)], 64, PreviewBackdrop::Dark)
                .expect("valid separated layers render within cap");
        assert!(out_size.x <= 64 && out_size.y <= 64, "out_size={out_size:?}");
    }

    #[test]
    fn t7_arc_pinned_lru_never_evicts_active_character_layers() {
        let dir = unique_preview_temp_dir("t7_arc_pin");
        std::fs::write(dir.join("settings.hson"), ".{}\n").unwrap();
        let tex_dir = dir.join("textures");
        for (name, rgba) in [
            ("p1", [255, 0, 0, 255]),
            ("p2", [0, 255, 0, 255]),
            ("p3", [0, 0, 255, 255]),
            ("p4", [255, 255, 0, 255]),
        ] {
            save_solid_png(&tex_dir.join(format!("{name}.png")), 8, 8, rgba);
            std::fs::write(
                tex_dir.join(format!("{name}.texture.hson")),
                format!(".{{ name: \"{name}\", image: \"{name}.png\" }}\n"),
            )
            .unwrap();
        }
        let char_dir = dir.join("characters");
        std::fs::create_dir_all(&char_dir).unwrap();
        std::fs::write(
            char_dir.join("pinned.char.hson"),
            r#".{
                name: "pinned",
                slots: ["s1", "s2", "s3", "s4"],
                defaultExpression: "all",
                parts: .{
                    "p1": .{ texture: "p1", slot: "s1", offset: (0.0, 0.0), layer: 0 },
                    "p2": .{ texture: "p2", slot: "s2", offset: (0.0, 0.0), layer: 1 },
                    "p3": .{ texture: "p3", slot: "s3", offset: (0.0, 0.0), layer: 2 },
                    "p4": .{ texture: "p4", slot: "s4", offset: (0.0, 0.0), layer: 3 },
                },
                expressions: .{ "all": ["p1", "p2", "p3", "p4"] },
            }"#,
        )
        .unwrap();

        let catalog = AuthoringPreviewCatalog::load(&dir).unwrap();
        let spec = catalog
            .compose_character("pinned", &["all".to_string()])
            .unwrap();
        assert_eq!(spec.layers.len(), 4);

        // Tiny 1-entry cache forces eviction on every single layer load!
        let mut tiny_cache = DecodedImageCache::with_limits(1, 512);
        let (img, src_size) = render_character_preview_image(
            &spec,
            PreviewBackdrop::Dark,
            &mut tiny_cache,
            Some(&dir),
            None,
            1,
            BlendSpace::Linear,
        )
        .expect("Arc-pinned layers must never fail with LRU eviction error");
        assert_eq!(src_size, UVec2::new(8, 8));
        assert_eq!(tiny_cache.entry_count(), 1);
        let data = img.data.as_ref().unwrap();
        // Top layer p4 is yellow [255, 255, 0, 255].
        assert_eq!(&data[0..4], &[255, 255, 0, 255]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn t10_preserves_linear_vs_srgb_color_metadata_and_project_blend_space() {
        // Linear texture with byte 128 (~0.502 linear) must render around ~188 sRGB on display,
        // NOT ~128 sRGB (~0.216 linear)!
        let mut linear_img = solid_rgba(4, 4, [128, 128, 128, 255]);
        linear_img.color_space = PreviewColorSpace::Linear;
        let mut linear_layer = make_layer(
            "linear_mid",
            [0.0, 0.0],
            None,
            0.0,
            PreviewBlendMode::Normal,
            None,
            [255, 255, 255, 255],
        );
        linear_layer.color_space = PreviewColorSpace::Linear;

        let (lin_out, _, _) = composite_layers_rgba_with_blend_space(
            &[(&linear_layer, &linear_img)],
            16,
            PreviewBackdrop::Dark,
            BlendSpace::Linear,
        )
        .unwrap();
        assert!(
            (lin_out[0] as i32 - 188).abs() <= 2,
            "linear 128 (~0.502) should encode to ~188 sRGB display, got {:?}",
            &lin_out[0..4]
        );

        // sRGB texture with byte 128 (~0.216 linear) stays at 128 sRGB on display.
        let srgb_img = solid_rgba(4, 4, [128, 128, 128, 255]);
        let srgb_layer = make_layer(
            "srgb_mid",
            [0.0, 0.0],
            None,
            0.0,
            PreviewBlendMode::Normal,
            None,
            [255, 255, 255, 255],
        );
        let (srgb_out, _, _) = composite_layers_rgba_with_blend_space(
            &[(&srgb_layer, &srgb_img)],
            16,
            PreviewBackdrop::Dark,
            BlendSpace::Linear,
        )
        .unwrap();
        assert!(
            (srgb_out[0] as i32 - 128).abs() <= 1,
            "sRGB 128 should stay ~128 sRGB display, got {:?}",
            &srgb_out[0..4]
        );

        // Project BlendSpace::Linear vs BlendSpace::Srgb produces distinct semi-transparent blends
        // (50% white over black: ~188 in Linear vs ~128 in Srgb).
        let black = solid_rgba(4, 4, [0, 0, 0, 255]);
        let half_white = solid_rgba(4, 4, [255, 255, 255, 128]);
        let base_l = make_layer(
            "bg",
            [0.0, 0.0],
            None,
            0.0,
            PreviewBlendMode::Normal,
            None,
            [255, 255, 255, 255],
        );
        let fg_l = make_layer(
            "fg",
            [0.0, 0.0],
            None,
            1.0,
            PreviewBlendMode::Normal,
            None,
            [255, 255, 255, 255],
        );
        let (blend_lin, _, _) = composite_layers_rgba_with_blend_space(
            &[(&base_l, &black), (&fg_l, &half_white)],
            16,
            PreviewBackdrop::Dark,
            BlendSpace::Linear,
        )
        .unwrap();
        let (blend_srgb, _, _) = composite_layers_rgba_with_blend_space(
            &[(&base_l, &black), (&fg_l, &half_white)],
            16,
            PreviewBackdrop::Dark,
            BlendSpace::Srgb,
        )
        .unwrap();
        assert!((blend_lin[0] as i32 - 188).abs() <= 2, "linear blend={:?}", &blend_lin[0..4]);
        assert!((blend_srgb[0] as i32 - 128).abs() <= 2, "srgb blend={:?}", &blend_srgb[0..4]);
    }

    #[test]
    fn koikake_st01_composite_expressions_smoke_test() {
        let project_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../editor_test/project_koikake/project");
        if !project_root.join("characters/st01.char.hson").is_file() {
            return;
        }

        let catalog =
            AuthoringPreviewCatalog::load(&project_root).expect("load project_koikake catalog");
        let mut cache = DecodedImageCache::default();

        let base_spec = catalog
            .compose_character("st01", &["st01a_a010".to_string()])
            .expect("compose st01a_a010");
        let (base_img, base_src) = render_character_preview_image(
            &base_spec,
            PreviewBackdrop::Checker,
            &mut cache,
            Some(&project_root),
            None,
            1,
            BlendSpace::Linear,
        )
        .expect("render st01a_a010 base expression");
        assert!(base_src.x > 0 && base_src.y > 0);

        let diff_spec = catalog
            .compose_character("st01", &["st01a_a020".to_string()])
            .expect("compose st01a_a020");
        assert!(
            diff_spec.layers[0]
                .image_path
                .to_string_lossy()
                .ends_with(".texture.hson"),
            "st01a_a020 must resolve to composite .texture.hson"
        );
        let (diff_img, diff_src) = render_character_preview_image(
            &diff_spec,
            PreviewBackdrop::Checker,
            &mut cache,
            Some(&project_root),
            None,
            1,
            BlendSpace::Linear,
        )
        .expect("render st01a_a020 composite expression");
        assert_eq!(diff_src, base_src);
        assert_eq!(diff_img.size(), base_img.size());
        assert_ne!(
            diff_img.data, base_img.data,
            "composite expression st01a_a020 should visibly differ from base st01a_a010"
        );
    }

    #[test]
    fn t1a_character_preview_deduplicates_uncached_layers_and_enforces_live_memory_budget() {
        let dir = unique_preview_temp_dir("t1a_dedup_live_budget");
        std::fs::write(dir.join("settings.hson"), ".{}\n").unwrap();
        let tex_dir = dir.join("textures");
        // 32x32 image = 4096 bytes RGBA. Cache max_bytes is 2048 so it is NEVER stored in LRU
        // (analogous to an 8192^2 = 256 MiB image exceeding the 128 MiB cache limit).
        save_solid_png(&tex_dir.join("big.png"), 32, 32, [60, 140, 220, 255]);
        save_solid_png(&tex_dir.join("big2.png"), 32, 32, [220, 80, 40, 255]);

        let make_spec_layer = |id: &str, file: &str, layer_z: f32| CharacterPreviewLayer {
            part_id: id.into(),
            slot_name: None,
            texture_id: id.into(),
            virtual_path: format!("textures/{file}"),
            descriptor_path: None,
            image_path: tex_dir.join(file),
            rect: None,
            offset: [0.0, 0.0],
            layer: layer_z,
            blend: PreviewBlendMode::Normal,
            mask: None,
            color: [255, 255, 255, 255],
            texture_type: PreviewTextureType::Color,
            color_space: PreviewColorSpace::Srgb,
        };

        // 8 layers all referencing the SAME uncached 4096-byte image.
        let spec_repeated = CharacterPreviewSpec {
            character_id: "hero".into(),
            display_name: "Hero".into(),
            applied_poses: vec![],
            basis: vec![],
            slots: vec![],
            layers: (0..8)
                .map(|i| make_spec_layer(&format!("p{i}"), "big.png", i as f32))
                .collect(),
            pose_groups: vec![],
        };

        let mut tiny_cache = DecodedImageCache::with_limits(64, 2048);
        let (_, _, stats) = render_character_preview_image_with_budget(
            &spec_repeated,
            PreviewBackdrop::Dark,
            &mut tiny_cache,
            Some(&dir),
            None,
            1,
            BlendSpace::Linear,
            4096, // exact size of 1 copy — would fail if 2+ copies were retained!
        )
        .expect("8 refs to one uncached image must decode ONCE and share 1 live buffer");
        assert_eq!(stats.unique_decodes, 1, "must decode duplicate layer only once");
        assert_eq!(stats.peak_live_layer_bytes, 4096, "peak live bytes must stay 1x");
        assert_eq!(tiny_cache.entry_count(), 0, "oversized image stayed uncached in LRU");

        // Streaming 2 distinct 4096-byte single-use layers under a 4096-byte live cap succeeds
        // because layer 0 is released before layer 1 is decoded!
        let spec_stream = CharacterPreviewSpec {
            character_id: "hero".into(),
            display_name: "Hero".into(),
            applied_poses: vec![],
            basis: vec![],
            slots: vec![],
            layers: vec![
                make_spec_layer("a", "big.png", 0.0),
                make_spec_layer("b", "big2.png", 1.0),
            ],
            pose_groups: vec![],
        };
        let (img, _, stream_stats) = render_character_preview_image_with_budget(
            &spec_stream,
            PreviewBackdrop::Dark,
            &mut tiny_cache,
            Some(&dir),
            None,
            1,
            BlendSpace::Linear,
            4096,
        )
        .expect("streaming single-use layers stays within 1-layer live budget");
        assert_eq!(stream_stats.peak_live_layer_bytes, 4096);
        assert_eq!(&img.data.as_ref().unwrap()[0..4], &[220, 80, 40, 255]);

        // A layer that alone exceeds the aggregate live budget is rejected before decoding!
        let err = render_character_preview_image_with_budget(
            &spec_stream,
            PreviewBackdrop::Dark,
            &mut tiny_cache,
            Some(&dir),
            None,
            1,
            BlendSpace::Linear,
            2048,
        )
        .expect_err("layer exceeding aggregate live budget must be rejected");
        assert!(err.contains("exceeds live preview memory budget"), "{err}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn t10_character_preview_catalog_metadata_precedence_overrides_decoded_linear_assumption() {
        // Authoritative catalog metadata `colorSpace: "srgb"` must win even when the decoded
        // buffer reports `Linear` (matching ui_editor & runtime artwork.rs precedence).
        let mut linear_decoded = solid_rgba(4, 4, [128, 128, 128, 255]);
        linear_decoded.color_space = PreviewColorSpace::Linear;

        let mut srgb_layer = make_layer(
            "explicit_srgb",
            [0.0, 0.0],
            None,
            0.0,
            PreviewBlendMode::Normal,
            None,
            [255, 255, 255, 255],
        );
        srgb_layer.color_space = PreviewColorSpace::Srgb;

        let (out, _, _) = composite_layers_rgba_with_blend_space(
            &[(&srgb_layer, &linear_decoded)],
            16,
            PreviewBackdrop::Dark,
            BlendSpace::Linear,
        )
        .expect("composite with authoritative sRGB metadata");
        assert!(
            (out[0] as i32 - 128).abs() <= 1,
            "authoritative sRGB metadata must render ~128, not forced linear ~188; got {:?}",
            &out[0..4]
        );
    }

    #[test]
    fn t6_character_and_lightbox_freshness_detects_same_path_edit_and_redirect_edit() {
        let dir = unique_preview_temp_dir("t6_char_fresh");
        let outside = unique_preview_temp_dir("t6_char_redir");
        std::fs::write(dir.join("settings.hson"), ".{}\n").unwrap();
        let tex_dir = dir.join("textures");
        save_solid_png(&tex_dir.join("body.png"), 4, 4, [20, 40, 200, 255]);
        std::fs::write(
            tex_dir.join("body.texture.hson"),
            ".{ name: \"body\", image: \"body.png\" }\n",
        )
        .unwrap();

        let mut project = EditorProject::load_embedded_demo();
        project.root = dir.clone();
        project.assets_revision = 1;

        let spec = CharacterPreviewSpec {
            character_id: "hero".into(),
            display_name: "Hero".into(),
            applied_poses: vec![],
            basis: vec![],
            slots: vec![],
            layers: vec![CharacterPreviewLayer {
                part_id: "body".into(),
                slot_name: None,
                texture_id: "body".into(),
                virtual_path: "textures/body.png".into(),
                descriptor_path: Some("textures/body.texture.hson".into()),
                image_path: tex_dir.join("body.png"),
                rect: None,
                offset: [0.0, 0.0],
                layer: 0.0,
                blend: PreviewBlendMode::Normal,
                mask: None,
                color: [255, 255, 255, 255],
                texture_type: PreviewTextureType::Color,
                color_space: PreviewColorSpace::Srgb,
            }],
            pose_groups: vec![],
        };

        let mut state = CharacterPreviewState::default();
        state.last_overlay_sig = overlay_fingerprint(Some(&project.psd_overlay));
        state.ui_dirty = false;
        state.render_dirty = false;
        state.record_character_dependency_stamps(&spec, &project.root, Some(&project.psd_overlay));
        assert!(!state.check_character_freshness(&project));

        // Same-path disk edit without bumping assets_revision triggers render_dirty!
        let mut edited = image::RgbaImage::new(4, 4);
        for y in 0..4 {
            for x in 0..4 {
                edited.put_pixel(x, y, image::Rgba([220, (x * 50) as u8, (y * 60) as u8, 255]));
            }
        }
        edited.save(tex_dir.join("body.png")).unwrap();
        assert!(
            state.check_character_freshness(&project),
            "same-path disk edit must trigger character preview freshness invalidation"
        );
        assert!(state.render_dirty);

        // Redirect-target edit triggers lightbox freshness invalidation without revision bump!
        let redir = outside.join("redirected.png");
        save_solid_png(&redir, 4, 4, [10, 200, 10, 255]);
        project
            .psd_overlay
            .redirect_file("textures/body.png", redir.clone());
        state.last_overlay_sig = overlay_fingerprint(Some(&project.psd_overlay));
        state.lightbox_dirty = false;
        state.lightbox_dependency_stamps =
            state::collect_virtual_texture_dependency_stamps(
                "textures/body.png",
                &project.root,
                Some(&project.psd_overlay),
            );
        assert!(!state.check_lightbox_freshness(&project));

        edited.save(&redir).unwrap();
        assert!(
            state.check_lightbox_freshness(&project),
            "redirect-target disk edit must trigger lightbox freshness invalidation"
        );
        assert!(state.lightbox_dirty);

        // T6: Editing an alias descriptor `.texture.hson` in place invalidates character preview!
        state.ui_dirty = false;
        state.render_dirty = false;
        state.record_character_dependency_stamps(&spec, &project.root, Some(&project.psd_overlay));
        assert!(!state.check_character_freshness(&project));
        std::fs::write(
            tex_dir.join("body.texture.hson"),
            ".{ name: \"body\", image: \"body.png\", regions: .{ \"body/head\": (0, 0, 2, 2) } }\n",
        )
        .unwrap();
        assert!(
            state.check_character_freshness(&project),
            "in-place edit of single-image alias descriptor must trigger character freshness invalidation"
        );

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn reg1_descriptor_failure_records_failed_stamps_and_does_not_loop_until_changed() {
        let dir = unique_preview_temp_dir("reg1_no_redraw_loop");
        std::fs::write(dir.join("settings.hson"), ".{}\n").unwrap();
        let tex_dir = dir.join("textures");
        save_solid_png(&tex_dir.join("hero.png"), 4, 4, [20, 120, 220, 255]);
        std::fs::write(
            tex_dir.join("hero.texture.hson"),
            ".{ name: \"hero/body\", image: \"hero.png\" }\n",
        )
        .unwrap();

        let mut project = EditorProject::load_embedded_demo();
        project.root = dir.clone();
        project.assets_revision = 1;

        let spec = CharacterPreviewSpec {
            character_id: "hero".into(),
            display_name: "Hero".into(),
            applied_poses: vec![],
            basis: vec![],
            slots: vec![],
            layers: vec![CharacterPreviewLayer {
                part_id: "body".into(),
                slot_name: None,
                texture_id: "hero/body".into(),
                virtual_path: "textures/hero.png".into(),
                descriptor_path: Some("textures/hero.texture.hson".into()),
                image_path: tex_dir.join("hero.png"),
                rect: None,
                offset: [0.0, 0.0],
                layer: 0.0,
                blend: PreviewBlendMode::Normal,
                mask: None,
                color: [255, 255, 255, 255],
                texture_type: PreviewTextureType::Color,
                color_space: PreviewColorSpace::Srgb,
            }],
            pose_groups: vec![],
        };

        let mut state = CharacterPreviewState::default();
        state.last_overlay_sig = overlay_fingerprint(Some(&project.psd_overlay));
        state.record_character_dependency_stamps(&spec, &project.root, Some(&project.psd_overlay));
        state.ui_dirty = false;
        state.render_dirty = false;
        assert!(!state.check_character_freshness(&project));

        // Break the active descriptor with invalid HSON syntax.
        std::fs::write(tex_dir.join("hero.texture.hson"), ".{ broken_syntax\n").unwrap();

        // Frame 1 after edit: freshness triggers once, catalog load fails, failure stamps recorded.
        assert!(state.check_character_freshness(&project));
        assert!(state.ensure_catalog(&project.root, &project.psd_overlay).is_err());
        state.record_character_failure_stamps(&project.root, Some(&project.psd_overlay));
        state.ui_dirty = false;
        state.render_dirty = false;

        // Frame 2..N with no further edits: MUST NOT re-trigger reload/redraw loop!
        for frame in 0..5 {
            assert!(
                !state.check_character_freshness(&project),
                "frame {frame}: unchanged failed descriptor must not trigger persistent redraw loop"
            );
            assert!(!state.ui_dirty && !state.render_dirty);
        }

        // Repair the descriptor: freshness MUST trigger recovery and catalog succeeds!
        std::fs::write(
            tex_dir.join("hero.texture.hson"),
            ".{ name: \"hero/body\", image: \"hero.png\" }\n",
        )
        .unwrap();
        assert!(
            state.check_character_freshness(&project),
            "repairing broken descriptor must trigger retry"
        );
        assert!(state.ensure_catalog(&project.root, &project.psd_overlay).is_ok());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reg2_nested_composite_respects_character_live_memory_budget() {
        let dir = unique_preview_temp_dir("reg2_nested_budget");
        std::fs::write(dir.join("settings.hson"), ".{}\n").unwrap();
        let tex_dir = dir.join("textures");

        // Scale down the exact 192 MiB / 256 MiB ratio by 1/16384:
        // - Live budget = 16_384 bytes (analogue of 256 MiB)
        // - Layer 0 (repeated at Layer 2) = 64x48 = 12_288 bytes (analogue of 192 MiB)
        // - Layer 1 = 4x4 composite (64 bytes output) backed by a 64x48 = 12_288 byte raster!
        // Total if Layer 0 stays retained during Layer 1's nested decode = 24_640 > 16_384!
        save_solid_png(&tex_dir.join("layer0.png"), 64, 48, [40, 80, 160, 255]);
        save_solid_png(&tex_dir.join("backing.png"), 64, 48, [220, 60, 30, 255]);
        std::fs::write(
            tex_dir.join("small_comp.texture.hson"),
            r#".{
                name: "small_comp",
                size: (4, 4),
                layers: [
                    .{ image: "backing.png", rect: [0, 0, 4, 4] },
                ],
            }"#,
        )
        .unwrap();

        let make_layer_spec = |id: &str, vpath: &str, z: f32| CharacterPreviewLayer {
            part_id: id.into(),
            slot_name: None,
            texture_id: id.into(),
            virtual_path: vpath.into(),
            descriptor_path: None,
            image_path: dir.join(vpath),
            rect: None,
            offset: [0.0, 0.0],
            layer: z,
            blend: PreviewBlendMode::Normal,
            mask: None,
            color: [255, 255, 255, 255],
            texture_type: PreviewTextureType::Color,
            color_space: PreviewColorSpace::Srgb,
        };

        let spec = CharacterPreviewSpec {
            character_id: "hero".into(),
            display_name: "Hero".into(),
            applied_poses: vec![],
            basis: vec![],
            slots: vec![],
            layers: vec![
                make_layer_spec("base_a", "textures/layer0.png", 0.0),
                make_layer_spec("nested", "textures/small_comp.texture.hson", 1.0),
                make_layer_spec("base_b", "textures/layer0.png", 2.0),
            ],
            pose_groups: vec![],
        };

        // Cache max_bytes = 8192 so 12_288-byte rasters stay uncached (just like 192 MiB > 128 MiB).
        let mut cache = DecodedImageCache::with_limits(8, 8192);
        let (_, _, stats) = render_character_preview_image_with_budget(
            &spec,
            PreviewBackdrop::Dark,
            &mut cache,
            Some(&dir),
            None,
            1,
            BlendSpace::Linear,
            16_384,
        )
        .expect("evicting retained layer0 before nested composite keeps peak within 16_384 budget");
        assert!(
            stats.peak_live_layer_bytes <= 16_384,
            "peak live bytes {} exceeded 16_384 budget",
            stats.peak_live_layer_bytes
        );
        // Layer 0 was evicted before nested decode and re-decoded at Layer 2 -> 3 decodes total.
        assert_eq!(
            stats.unique_decodes, 3,
            "retained layer0 must be evicted before decoding nested composite backed by 12_288 B raster"
        );

        // If the nested composite's backing raster alone exceeds the live budget (e.g. budget = 8192),
        // it must fail cleanly before decoding even though the composite's output size is only 4x4 (64 B)!
        let err = render_character_preview_image_with_budget(
            &spec,
            PreviewBackdrop::Dark,
            &mut cache,
            Some(&dir),
            None,
            1,
            BlendSpace::Linear,
            8_192,
        )
        .expect_err("nested composite whose backing raster exceeds live budget must fail cleanly");
        assert!(err.contains("exceeds live preview memory budget"), "{err}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn build_solid_uastc_ktx2_bytes(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
        assert_eq!(width % 4, 0);
        assert_eq!(height % 4, 0);
        let blocks = (width as usize / 4) * (height as usize / 4);
        let payload_len = blocks * 16;
        let header_len = 160usize;
        let mut ktx2 = vec![0u8; header_len + payload_len];
        ktx2[..12].copy_from_slice(b"\xabKTX 20\xbb\r\n\x1a\n");
        for (offset, value) in [
            (16, 1u32),
            (20, width),
            (24, height),
            (36, 1),
            (40, 1),
            (48, 104),
            (52, 44),
            (104, 44),
            (112, 2 | (40 << 16)),
            (116, 166 | (1 << 8) | (2 << 16)),
            (120, 3 | (3 << 8)),
            (124, 16),
            (132, (127 << 16) | (3 << 24)),
            (144, u32::MAX),
        ] {
            ktx2[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        for (offset, value) in [
            (80, header_len as u64),
            (88, payload_len as u64),
            (96, payload_len as u64),
        ] {
            ktx2[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
        }
        let solid = 0x17u64
            | (u64::from(rgba[0]) << 5)
            | (u64::from(rgba[1]) << 13)
            | (u64::from(rgba[2]) << 21)
            | (u64::from(rgba[3]) << 29);
        let mut block = [0u8; 16];
        block[..8].copy_from_slice(&solid.to_le_bytes());
        for chunk in ktx2[header_len..].chunks_exact_mut(16) {
            chunk.copy_from_slice(&block);
        }
        ktx2
    }

    #[test]
    fn p1_5_reg2_lru_admitted_layer_evicted_before_large_composite_respects_256mib_budget() {
        use crate::model::texture_decode::DEFAULT_CACHE_MAX_BYTES;
        use crate::ui::character_preview::composite::MAX_CHARACTER_PREVIEW_LIVE_BYTES;

        let dir = unique_preview_temp_dir("p1_5_lru_admitted_budget");
        std::fs::write(dir.join("settings.hson"), ".{}\n").unwrap();
        let tex_dir = dir.join("textures");

        // Part 1: Fast Weak<DecodedRgbaImage> deallocation proof at 1/16384 scale
        // (6_144 B Layer A admitted into 8_192 B LRU cache, followed by 4x4 Composite B backed
        // by 12_288 B raster, followed by 6_144 B Layer A, under 16_384 B aggregate live budget).
        save_solid_png(&tex_dir.join("layer_a.png"), 64, 24, [40, 120, 200, 255]); // 6_144 B
        save_solid_png(&tex_dir.join("backing_b.png"), 64, 48, [220, 60, 30, 255]); // 12_288 B
        std::fs::write(
            tex_dir.join("comp_b.texture.hson"),
            r#".{
                name: "comp_b",
                size: (4, 4),
                layers: [
                    .{ image: "backing_b.png", rect: [0, 0, 4, 4] },
                ],
            }"#,
        )
        .unwrap();

        let make_layer = |id: &str, vpath: &str, z: f32| CharacterPreviewLayer {
            part_id: id.into(),
            slot_name: None,
            texture_id: id.into(),
            virtual_path: vpath.into(),
            descriptor_path: None,
            image_path: dir.join(vpath),
            rect: None,
            offset: [0.0, 0.0],
            layer: z,
            blend: PreviewBlendMode::Normal,
            mask: None,
            color: [255, 255, 255, 255],
            texture_type: PreviewTextureType::Color,
            color_space: PreviewColorSpace::Srgb,
        };

        // Prove pre-warmed cache-owned `Arc` for Layer A drops to 0 strong references BEFORE B finishes!
        {
            let mut warm_cache = DecodedImageCache::with_limits(64, 8_192);
            let prewarmed = warm_cache
                .get_or_load_virtual("textures/layer_a.png", &dir, None, 1)
                .unwrap();
            assert_eq!(prewarmed.rgba.len(), 6_144);
            assert_eq!(warm_cache.total_bytes(), 6_144);
            let weak_a = std::sync::Arc::downgrade(&prewarmed);
            drop(prewarmed);
            assert!(
                weak_a.upgrade().is_some(),
                "Layer A must be owned by LRU cache"
            );

            let two_layer_spec = CharacterPreviewSpec {
                character_id: "hero".into(),
                display_name: "Hero".into(),
                applied_poses: vec![],
                basis: vec![],
                slots: vec![],
                layers: vec![
                    make_layer("a0", "textures/layer_a.png", 0.0),
                    make_layer("b1", "textures/comp_b.texture.hson", 1.0),
                ],
                pose_groups: vec![],
            };
            let (_, _, stats) = render_character_preview_image_with_budget(
                &two_layer_spec,
                PreviewBackdrop::Dark,
                &mut warm_cache,
                Some(&dir),
                None,
                1,
                BlendSpace::Linear,
                16_384,
            )
            .unwrap();
            assert!(
                weak_a.upgrade().is_none(),
                "cache-owned Layer A Arc must be deallocated before Composite B allocates"
            );
            assert!(
                stats.peak_live_layer_bytes <= 16_384,
                "peak unique live bytes {} exceeded 16_384 budget",
                stats.peak_live_layer_bytes
            );
        }

        // Part 2: Exact 1:1 production byte-scale regression test:
        // - Layer A: `6144x4096` = 96 MiB (100_663_296 B), ADMITTED into `DecodedImageCache::default()` (128 MiB cap)!
        // - Composite B: `4x4` (64 B) backed by `8192x6144` = 192 MiB (201_326_592 B) raster!
        // - Layer A again: `6144x4096` = 96 MiB!
        // Without cache pre-eviction, cache-owned A (96 MiB) + decoding B (192 MiB) = 288 MiB > 256 MiB!
        let mut overlay = hiraku_engine::VfsOverlay::default();
        overlay.insert_bytes(
            "textures/layer_a_96m.uastc.ktx2",
            build_solid_uastc_ktx2_bytes(6144, 4096, [40, 120, 200, 255]),
        );
        overlay.insert_bytes(
            "textures/backing_192m.uastc.ktx2",
            build_solid_uastc_ktx2_bytes(8192, 6144, [220, 60, 30, 255]),
        );
        overlay.insert_text(
            "textures/comp_b_192m.texture.hson",
            r#".{
                name: "comp_b_192m",
                size: (4, 4),
                layers: [
                    .{ image: "backing_192m.uastc.ktx2", rect: [0, 0, 4, 4] },
                ],
            }"#,
        );

        let full_scale_spec = CharacterPreviewSpec {
            character_id: "hero".into(),
            display_name: "Hero".into(),
            applied_poses: vec![],
            basis: vec![],
            slots: vec![],
            layers: vec![
                make_layer("a_first", "textures/layer_a_96m.uastc.ktx2", 0.0),
                make_layer("b_nested", "textures/comp_b_192m.texture.hson", 1.0),
                make_layer("a_repeat", "textures/layer_a_96m.uastc.ktx2", 2.0),
            ],
            pose_groups: vec![],
        };

        let mut default_cache = DecodedImageCache::default();
        assert_eq!(DEFAULT_CACHE_MAX_BYTES, 128 * 1024 * 1024);
        assert_eq!(MAX_CHARACTER_PREVIEW_LIVE_BYTES, 256 * 1024 * 1024);

        // Verify Layer A (96 MiB) IS admitted into the 128 MiB default LRU cache!
        let pre = default_cache
            .get_or_load_virtual("textures/layer_a_96m.uastc.ktx2", &dir, Some(&overlay), 1)
            .expect("96 MiB layer decodes");
        assert_eq!(pre.rgba.len(), 96 * 1024 * 1024);
        assert_eq!(
            default_cache.total_bytes(),
            96 * 1024 * 1024,
            "96 MiB Layer A must be admitted into 128 MiB DecodedImageCache"
        );
        let weak_96m = std::sync::Arc::downgrade(&pre);
        drop(pre);
        default_cache.clear();
        assert!(weak_96m.upgrade().is_none());

        // Now run the exact [A (96 MiB), B (backed by 192 MiB), A (96 MiB)] character preview!
        let (_, _, full_stats) = render_character_preview_image_with_budget(
            &full_scale_spec,
            PreviewBackdrop::Dark,
            &mut default_cache,
            Some(&dir),
            Some(&overlay),
            1,
            BlendSpace::Linear,
            MAX_CHARACTER_PREVIEW_LIVE_BYTES,
        )
        .expect("96 MiB + nested 192 MiB + 96 MiB succeeds within 256 MiB aggregate budget");

        assert!(
            full_stats.peak_live_layer_bytes <= MAX_CHARACTER_PREVIEW_LIVE_BYTES,
            "peak unique live decoded memory {} exceeded 256 MiB ({})",
            full_stats.peak_live_layer_bytes,
            MAX_CHARACTER_PREVIEW_LIVE_BYTES
        );
        assert_eq!(
            full_stats.unique_decodes, 3,
            "cache-owned 96 MiB Layer A must be evicted before 192 MiB Composite B allocates, requiring re-decode at Layer 2"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn t6_editing_settings_textures_dir_invalidates_succeeded_character_and_lightbox_previews() {
        let dir = unique_preview_temp_dir("t6_settings_hson_freshness");
        std::fs::write(
            dir.join("settings.hson"),
            ".{ texturesDir: \"textures\" }\n",
        )
        .unwrap();
        save_solid_png(&dir.join("textures/hero.png"), 4, 4, [20, 120, 220, 255]);
        std::fs::write(
            dir.join("textures/hero.texture.hson"),
            ".{ name: \"hero/body\", image: \"hero.png\" }\n",
        )
        .unwrap();

        let mut project = EditorProject::load_embedded_demo();
        project.root = dir.clone();
        project.assets_revision = 1;
        // The embedded demo stages its own `settings.hson` into `psd_overlay`, which would
        // (correctly) shadow the on-disk edit below. This fixture exercises disk freshness.
        project.psd_overlay = hiraku_engine::VfsOverlay::default();

        let catalog = AuthoringPreviewCatalog::load(&dir).unwrap();
        let tex_spec = catalog.resolve_texture("hero/body").unwrap();
        let char_spec = CharacterPreviewSpec {
            character_id: "hero".into(),
            display_name: "Hero".into(),
            applied_poses: vec![],
            basis: vec![],
            slots: vec![],
            layers: vec![CharacterPreviewLayer {
                part_id: "body".into(),
                slot_name: None,
                texture_id: "hero/body".into(),
                virtual_path: tex_spec.virtual_path.clone(),
                descriptor_path: tex_spec.descriptor_path.clone(),
                image_path: tex_spec.image_path.clone(),
                rect: None,
                offset: [0.0, 0.0],
                layer: 0.0,
                blend: PreviewBlendMode::Normal,
                mask: None,
                color: [255, 255, 255, 255],
                texture_type: PreviewTextureType::Color,
                color_space: PreviewColorSpace::Srgb,
            }],
            pose_groups: vec![],
        };

        let mut state = CharacterPreviewState::default();
        state.last_overlay_sig = overlay_fingerprint(Some(&project.psd_overlay));
        // Simulate succeeded character preview (`active_catalog_stamp == None`) and succeeded
        // lightbox preview (`lightbox_catalog_stamp == None`).
        state.record_character_dependency_stamps(
            &char_spec,
            &project.root,
            Some(&project.psd_overlay),
        );
        state.active_catalog_stamp = None;
        state.lightbox_dependency_stamps = collect_texture_preview_dependency_stamps(
            &tex_spec,
            &project.root,
            Some(&project.psd_overlay),
        );
        state.lightbox_catalog_stamp = None;

        assert!(!state.check_character_freshness(&project));
        assert!(!state.check_lightbox_freshness(&project));

        // Change `texturesDir` in `settings.hson` on disk without touching `textures/hero.*`.
        std::fs::create_dir_all(dir.join("alt_textures")).unwrap();
        std::fs::write(
            dir.join("settings.hson"),
            ".{ texturesDir: \"alt_textures\" }\n",
        )
        .unwrap();

        assert!(
            state.check_character_freshness(&project),
            "changing texturesDir in settings.hson must invalidate previously-succeeded character preview"
        );
        assert!(
            state.check_lightbox_freshness(&project),
            "changing texturesDir in settings.hson must invalidate previously-succeeded lightbox preview"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn r4b_p1_rgba16_layer_admission_counts_source_plus_rgba8_and_evicts_before_decode() {
        let dir = unique_preview_temp_dir("r4b_rgba16_layer");
        std::fs::write(dir.join("settings.hson"), ".{}\n").unwrap();
        let tex_dir = dir.join("textures");
        std::fs::create_dir_all(&tex_dir).unwrap();
        // 32x32 RGBA16: 4096 B RGBA8 output + 8192 B native source = 12288 B true decode peak.
        image::ImageBuffer::<image::Rgba<u16>, Vec<u16>>::from_pixel(
            32,
            32,
            image::Rgba([40_000, 20_000, 10_000, 65_535]),
        )
        .save(tex_dir.join("deep.png"))
        .expect("save rgba16 png");
        save_solid_png(&tex_dir.join("other.png"), 32, 32, [1, 2, 3, 255]);
        // Header-only 6144x4096 RGBA16 PNG: 96 MiB RGBA8 but 288 MiB true decode peak.
        std::fs::write(
            tex_dir.join("huge16.png"),
            crate::model::texture_decode::png_header_only_test_bytes(6144, 4096, 16, 6),
        )
        .unwrap();

        let spec_for = |file: &str| CharacterPreviewSpec {
            character_id: "hero".into(),
            display_name: "Hero".into(),
            applied_poses: vec![],
            basis: vec![],
            slots: vec![],
            layers: vec![CharacterPreviewLayer {
                part_id: "deep".into(),
                slot_name: None,
                texture_id: "deep".into(),
                virtual_path: format!("textures/{file}"),
                descriptor_path: None,
                image_path: tex_dir.join(file),
                rect: None,
                offset: [0.0, 0.0],
                layer: 0.0,
                blend: PreviewBlendMode::Normal,
                mask: None,
                color: [255, 255, 255, 255],
                texture_type: PreviewTextureType::Color,
                color_space: PreviewColorSpace::Srgb,
            }],
            pose_groups: vec![],
        };
        let spec = spec_for("deep.png");

        // (1) Budget >= RGBA8 output (4096) but < true peak (12288) rejects BEFORE decoding.
        let mut cache = DecodedImageCache::with_limits(64, 1024 * 1024);
        let err = render_character_preview_image_with_budget(
            &spec,
            PreviewBackdrop::Dark,
            &mut cache,
            Some(&dir),
            None,
            1,
            BlendSpace::Linear,
            8192,
        )
        .expect_err("RGBA16 layer whose true decode peak exceeds the budget must be rejected");
        assert!(err.contains("exceeds live preview memory budget"), "{err}");
        assert!(err.contains("12288"), "{err}");
        assert_eq!(cache.entry_count(), 0, "nothing decoded");

        // (2) An unrelated warm cache entry (4096 B) must be evicted BEFORE decoding so live
        // cache + source + RGBA8 destination never exceeds the 12288 B aggregate budget.
        cache
            .get_or_load_virtual("textures/other.png", &dir, None, 1)
            .expect("pre-warm unrelated entry");
        assert!(cache.get("textures/other.png").is_some());
        let (img, _, stats) = render_character_preview_image_with_budget(
            &spec,
            PreviewBackdrop::Dark,
            &mut cache,
            Some(&dir),
            None,
            1,
            BlendSpace::Linear,
            12_288,
        )
        .expect("RGBA16 layer fits exactly within true-peak budget");
        assert!(
            cache.get("textures/other.png").is_none(),
            "unrelated cache entry must be evicted before decoding the RGBA16 layer"
        );
        assert_eq!(stats.unique_decodes, 1);
        assert_eq!(
            stats.peak_live_layer_bytes, 12_288,
            "peak must reflect RGBA16 source + RGBA8 destination"
        );
        assert_eq!(img.size(), UVec2::new(32, 32));

        // (3) Realistic scale: 6144x4096 RGBA16 is rejected against the 256 MiB character budget.
        let err = render_character_preview_image(
            &spec_for("huge16.png"),
            PreviewBackdrop::Dark,
            &mut DecodedImageCache::default(),
            Some(&dir),
            None,
            1,
            BlendSpace::Linear,
        )
        .expect_err("288 MiB true decode peak must exceed the 256 MiB aggregate budget");
        assert!(err.contains("exceeds live preview memory budget"), "{err}");
        assert!(err.contains(&(288usize * 1024 * 1024).to_string()), "{err}");

        let _ = std::fs::remove_dir_all(&dir);
    }
