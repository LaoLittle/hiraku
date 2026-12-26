use super::state::{
    PreferencesSidebar, ProjectSettingsActionToolbar, ProjectSettingsBody, ProjectSettingsFooter,
    ProjectSettingsInspectorRoot, ProjectSettingsScrollArea, ProjectSettingsStatusText,
    ProjectSettingsTabsBar,
};
use super::tabs_general_dirs::{
    SETTINGS_DOC_PATH, build_project_settings_schema_bundle, settings_root_address,
    settings_root_schema_ref,
};
use super::*;

fn test_app() -> App {
    let mut app = App::new();
    app.insert_resource(AppViewMode::Workbench)
        .insert_resource(EditorProject::load_embedded_demo())
        .init_resource::<ProjectSettingsPanelState>()
        .add_message::<OpenProjectSettingsRequest>()
        .add_message::<OpenPreferencesRequest>()
        .add_message::<RequestRedraw>()
        .add_systems(Update, consume_open_project_settings_requests);
    app
}

fn collect_descendants(world: &World, root: Entity) -> Vec<Entity> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(e) = stack.pop() {
        out.push(e);
        if let Some(children) = world.get::<Children>(e) {
            stack.extend(children.iter().rev());
        }
    }
    out
}

#[test]
fn project_settings_schema_bundle_is_self_contained_and_matches_engine_root_schema() {
    use hiraku_schema::{ConditionExpr, PropertyLiteral, PropertySubType, StructSchemaRef};

    assert_eq!(
        settings_root_schema_ref(),
        StructSchemaRef::from("ProjectSettings")
    );
    let bundle = build_project_settings_schema_bundle();
    bundle
        .validate_self_contained()
        .expect("Project Settings schema bundle must pass self-contained validation");

    let root = bundle
        .struct_schema(&settings_root_schema_ref())
        .expect("ProjectSettings struct schema");
    let canvas_field = root.field("canvasSize").expect("canvasSize field");
    assert_eq!(canvas_field.property.subtype, PropertySubType::Vec2Size);
    assert!(
        !canvas_field.property.meta.quick_picks.is_empty(),
        "canvasSize must expose resolution quick-pick presets"
    );

    let blend_field = root.field("blendSpace").expect("blendSpace field");
    assert_eq!(
        blend_field.default_const,
        Some(PropertyLiteral::unit_enum("linear"))
    );

    let rendering = bundle
        .struct_schema(&StructSchemaRef::from("RenderingSettings"))
        .expect("RenderingSettings struct schema");
    let tone = rendering.field("tonemapping").expect("tonemapping field");
    assert_eq!(
        tone.property.meta.active_when,
        Some(ConditionExpr::Eq(
            "../hdr".into(),
            PropertyLiteral::bool(true)
        ))
    );
}

#[test]
fn open_project_settings_request_opens_idempotently() {
    let mut app = test_app();

    // Single request opens Preferences directly on the Project section.
    app.world_mut().write_message(OpenProjectSettingsRequest);
    app.update();
    assert!(app.world().resource::<EditorProject>().show_project_settings);
    assert!(app.world().resource::<ProjectSettingsPanelState>().open);
    assert_eq!(
        app.world().resource::<ProjectSettingsPanelState>().section,
        PreferencesSection::Project
    );

    // Opening Preferences on Editor switches section cleanly while staying open.
    app.world_mut().write_message(OpenPreferencesRequest {
        section: PreferencesSection::Editor,
    });
    app.update();
    assert!(app.world().resource::<ProjectSettingsPanelState>().open);
    assert_eq!(
        app.world().resource::<ProjectSettingsPanelState>().section,
        PreferencesSection::Editor
    );

    // Sending another project request keeps the window open and focuses Project.
    app.world_mut().write_message(OpenProjectSettingsRequest);
    app.update();
    assert!(app.world().resource::<EditorProject>().show_project_settings);
    assert!(app.world().resource::<ProjectSettingsPanelState>().open);
    assert_eq!(
        app.world().resource::<ProjectSettingsPanelState>().section,
        PreferencesSection::Project
    );

    // Multiple requests in the same frame also open cleanly when starting closed.
    app.world_mut()
        .resource_mut::<EditorProject>()
        .show_project_settings = false;
    app.update();
    assert!(!app.world().resource::<ProjectSettingsPanelState>().open);

    app.world_mut().write_message(OpenProjectSettingsRequest);
    app.world_mut().write_message(OpenProjectSettingsRequest);
    app.update();
    assert!(app.world().resource::<EditorProject>().show_project_settings);
    assert!(app.world().resource::<ProjectSettingsPanelState>().open);
}

#[test]
fn preferences_theme_switch_marks_dirty_and_rebuilds_with_active_palette_and_thumbnails() {
    use crate::theme::{ThemeLockedColor, ThemeManager, ThemePreference};
    use crate::ui::widgets::SegmentChip;

    let mut app = App::new();
    let theme_mgr = ThemeManager::new(ThemePreference::Bright);
    let bright_palette = theme_mgr.active.clone();

    app.add_plugins((
        TaskPoolPlugin::default(),
        bevy::asset::AssetPlugin::default(),
        bevy::scene::ScenePlugin,
    ))
    .init_asset::<Font>()
    .insert_resource(AppViewMode::Workbench)
    .insert_resource(EditorProject::load_embedded_demo())
    .insert_resource(HubState::load())
    .insert_resource(theme_mgr)
    .init_resource::<ProjectSettingsPanelState>()
    .add_message::<OpenProjectSettingsRequest>()
    .add_message::<OpenPreferencesRequest>()
    .add_message::<RequestRedraw>()
    .add_systems(
        Update,
        (
            consume_open_project_settings_requests,
            rebuild_project_settings_ui,
        )
            .chain(),
    );

    // Spawn minimal Preferences shell containers needed by rebuild_project_settings_ui.
    app.world_mut().spawn((
        ProjectSettingsBackdrop,
        Node {
            display: Display::None,
            ..default()
        },
    ));
    app.world_mut()
        .spawn((PreferencesSidebar, Node::default()));
    app.world_mut()
        .spawn((ProjectSettingsTabsBar, Node::default()));
    app.world_mut().spawn((
        ProjectSettingsScrollArea,
        Node::default(),
        ScrollPosition::default(),
    ));
    app.world_mut()
        .spawn((ProjectSettingsBody, Node::default()));
    app.world_mut()
        .spawn((ProjectSettingsFooter, Node::default()));
    app.world_mut().spawn((
        ProjectSettingsStatusText,
        Text::new(""),
        TextColor::default(),
    ));

    // Open Preferences directly on the Editor section while Bright theme is active.
    app.world_mut().write_message(OpenPreferencesRequest {
        section: PreferencesSection::Editor,
    });
    app.update();

    // All 3 visual theme thumbnail cards (Dark, Bright, FollowSystem) must be spawned via
    // shared `ui::preferences::spawn_theme_picker` with ThemeLockedColor swatches.
    let world = app.world_mut();
    let chips: Vec<String> = world
        .query::<&SegmentChip>()
        .iter(world)
        .filter(|c| ThemePreference::ALL.iter().any(|p| p.as_str() == c.id))
        .map(|c| c.id.clone())
        .collect();
    assert_eq!(
        chips,
        vec![
            ThemePreference::Dark.as_str().to_string(),
            ThemePreference::Bright.as_str().to_string(),
            ThemePreference::FollowSystem.as_str().to_string(),
        ],
        "Preferences -> Editor must render all three theme thumbnail cards"
    );
    let locked_count = world.query::<&ThemeLockedColor>().iter(world).count();
    assert!(
        locked_count >= 15,
        "Theme thumbnail preview panes must tag fixed swatches with ThemeLockedColor"
    );
    let has_bright_primary_text = world
        .query_filtered::<&TextColor, Without<ThemeLockedColor>>()
        .iter(world)
        .any(|tc| tc.0 == bright_palette.text_primary);
    assert!(
        has_bright_primary_text,
        "Preferences UI rebuilt in Bright mode must use Bright palette text_primary"
    );

    // Switching to Dark theme while Preferences is open must bump last_theme_revision and rebuild
    // with Dark palette text_primary (no stale black text).
    app.world_mut()
        .resource_mut::<ThemeManager>()
        .set_preference(ThemePreference::Dark);
    let dark_palette = app.world().resource::<ThemeManager>().active.clone();
    app.update();

    let world = app.world_mut();
    assert_eq!(
        world.resource::<ProjectSettingsPanelState>().last_theme_revision,
        world.resource::<ThemeManager>().revision,
        "Preferences state must track ThemeManager revision across live switches"
    );
    let has_dark_primary_text = world
        .query_filtered::<&TextColor, Without<ThemeLockedColor>>()
        .iter(world)
        .any(|tc| tc.0 == dark_palette.text_primary);
    assert!(
        has_dark_primary_text,
        "Preferences UI rebuilt after Bright -> Dark switch must use Dark palette text_primary"
    );
    let has_stale_bright_ink = world
        .query_filtered::<&TextColor, Without<ThemeLockedColor>>()
        .iter(world)
        .any(|tc| tc.0 == bright_palette.text_primary);
    assert!(
        !has_stale_bright_ink,
        "No stale Bright-mode dark text should remain after switching to Dark theme"
    );
}

#[test]
fn escape_dismisses_topmost_overlay_before_closing_preferences_dialog_shell() {
    use crate::ui::preferences::{EditorPreferencesPlugin, PreferencesPersistence};
    use crate::ui::widgets::{EditorWidgetsPlugin, PopoverPlacement, spawn_anchored_popover};

    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        bevy::asset::AssetPlugin::default(),
        bevy::scene::ScenePlugin,
        EditorWidgetsPlugin,
        EditorPreferencesPlugin,
        ProjectSettingsPanelPlugin,
    ))
    .init_asset::<Font>()
    .insert_resource(PreferencesPersistence {
        save_to_disk: false,
    })
    .insert_resource(AppViewMode::Workbench)
    .insert_resource(EditorProject::load_embedded_demo())
    .insert_resource(HubState::load())
    .init_resource::<ThemeManager>()
    .init_resource::<LanguageState>()
    .init_resource::<ButtonInput<KeyCode>>()
    .add_message::<RequestRedraw>();

    let backdrop = app
        .world_mut()
        .spawn_scene(project_settings_overlay_scene())
        .expect("spawn preferences scene")
        .id();

    app.world_mut().write_message(OpenPreferencesRequest {
        section: PreferencesSection::Editor,
    });
    app.update();
    assert!(app.world().resource::<ProjectSettingsPanelState>().open);
    assert_eq!(
        app.world().get::<DialogShell>(backdrop).map(|s| s.open),
        Some(true)
    );

    // Push an anchored popover onto OverlayStack while Preferences is open.
    let overlay = spawn_anchored_popover(
        app.world_mut(),
        backdrop,
        Vec2::new(160.0, 90.0),
        PopoverPlacement::BottomStart,
        4.0,
    );
    assert_eq!(
        app.world().resource::<crate::ui::widgets::OverlayStack>().top(),
        Some(overlay.root)
    );

    // First Escape dismisses only the topmost overlay; Preferences stays open.
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::Escape);
    app.update();
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .clear_just_pressed(KeyCode::Escape);
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .release(KeyCode::Escape);

    assert!(
        app.world().get_entity(overlay.root).is_err(),
        "First Escape must dismiss the topmost OverlayStack entry"
    );
    assert!(
        app.world().resource::<ProjectSettingsPanelState>().open,
        "Preferences dialog must remain open when Escape was consumed by OverlayStack"
    );

    // Second Escape reaches DialogShell and closes Preferences.
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::Escape);
    app.update();
    assert!(
        !app.world().resource::<ProjectSettingsPanelState>().open,
        "Second Escape must close Preferences DialogShell"
    );
    assert!(!app.world().resource::<EditorProject>().show_project_settings);
}

#[test]
fn preferences_editor_tab_delegates_toggles_to_shared_preferences_and_syncs_project() {
    use crate::model::HubConfig;
    use crate::ui::preferences::{
        EditorPreferencesPlugin, EditorSetting, PreferencesPersistence,
    };
    use crate::ui::widgets::{EditorWidgetsPlugin, PropertyBinding};

    let mut app = App::new();
    let mut hub = HubState::load();
    hub.config = HubConfig::default();

    app.add_plugins((
        TaskPoolPlugin::default(),
        bevy::asset::AssetPlugin::default(),
        bevy::scene::ScenePlugin,
        EditorWidgetsPlugin,
        EditorPreferencesPlugin,
        ProjectSettingsPanelPlugin,
    ))
    .init_asset::<Font>()
    .insert_resource(PreferencesPersistence {
        save_to_disk: false,
    })
    .insert_resource(AppViewMode::Workbench)
    .insert_resource(EditorProject::load_embedded_demo())
    .insert_resource(hub)
    .init_resource::<ThemeManager>()
    .init_resource::<LanguageState>()
    .init_resource::<ButtonInput<KeyCode>>()
    .add_message::<RequestRedraw>();

    app.world_mut()
        .spawn_scene(project_settings_overlay_scene())
        .expect("spawn preferences scene");

    app.world_mut().write_message(OpenPreferencesRequest {
        section: PreferencesSection::Editor,
    });
    app.update();

    let toggle_btn = app
        .world_mut()
        .query_filtered::<(Entity, &PropertyBinding<EditorSetting>), With<bevy::ui_widgets::Checkbox>>()
        .iter(app.world())
        .find(|(_, b)| b.key == EditorSetting::CallWires)
        .map(|(e, _)| e)
        .expect("Editor tab must mount shared EditorSetting::CallWires toggle");

    let before = app.world().resource::<HubState>().config.show_call_wires;
    app.world_mut().trigger(Activate { entity: toggle_btn });
    app.update();

    assert_eq!(
        app.world().resource::<HubState>().config.show_call_wires,
        !before
    );
    assert_eq!(
        app.world().resource::<EditorProject>().show_call_wires,
        !before
    );
}

struct TempDirGuard(std::path::PathBuf);
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn make_temp_dir(tag: &str) -> TempDirGuard {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    TempDirGuard(std::env::temp_dir().join(format!(
        "hiraku-editor-settings-panel-{tag}-{}-{}-{n}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    )))
}

fn find_mounted_form_row(world: &World, inspector_root: Entity, addr: &PropertyAddress) -> Entity {
    collect_descendants(world, inspector_root)
        .into_iter()
        .find(|&e| {
            world.get::<hiraku_petals::FormRow>(e).is_some()
                && world
                    .get::<UniversalControlBinding>(e)
                    .is_some_and(|b| &b.address == addr)
        })
        .unwrap_or_else(|| panic!("expected mounted FormRow for `{addr:?}`"))
}

#[test]
fn lossless_settings_panel_edits_canvas_blend_space_revert_tonemapping_undo_redo_and_commit_vs_save()
{
    use hiraku_engine::{BlendSpace, RenderingSettings, TonemappingMode};
    use hiraku_petals::{
        DropdownRow, FormRowState, PetalsScalarParts, PetalsSwitch, ScalarValueChange, SegmentChip,
    };

    use crate::model::scaffold_new_project_at;
    use crate::ui::preferences::{EditorPreferencesPlugin, PreferencesPersistence};
    use crate::ui::toolbar::PreviewLaunchRequest;
    use crate::ui::universal_inspector::UniversalRowChromeState;
    use crate::ui::widgets::EditorWidgetsPlugin;

    let tmp = make_temp_dir("lossless-hson");
    let ws_dir = scaffold_new_project_at(&tmp.0.join("sample_proj"), "Sample Lossless", (1920, 1080))
        .expect("scaffold test project");
    let settings_path = ws_dir.join("project").join("settings.hson");

    // Seed a handcrafted CRLF `settings.hson` with Chinese `//` comments, `(1920, 1080)` tuple
    // parens, SDR `rendering` (`hdr: false`), and unknown custom top-level + nested HSON fields.
    let initial_disk_hson = concat!(
        ".{\r\n",
        "    // 项目元信息（中文注释必须逐字节保留）\r\n",
        "    name: \"Sample Lossless\",\r\n",
        "    // 设计基准分辨率（保持圆括号元组语法）\r\n",
        "    canvasSize: (1920, 1080),\r\n",
        "    startup: \"startup.hks\",\r\n",
        "    // 3D 渲染与色调映射配置\r\n",
        "    rendering: .{\r\n",
        "        hdr: false,\r\n",
        "        tonemapping: \"tonyMcMapface\",\r\n",
        "    },\r\n",
        "    // 未知自定义扩展字段（严禁被 to_hson 擦除或重排）\r\n",
        "    customStudioMeta: .{\r\n",
        "        channel: \"steam-ea\",\r\n",
        "        buildNumber: 4201,\r\n",
        "    },\r\n",
        "}\r\n",
    );
    std::fs::write(&settings_path, initial_disk_hson).expect("seed handcrafted settings.hson");

    let project = EditorProject::load_directory(&ws_dir);
    assert_eq!(project.canvas_size, (1920, 1080));
    assert_eq!(project.blend_space, BlendSpace::Linear);
    assert!(!project.rendering_settings.hdr);
    assert_eq!(
        project.rendering_settings.tonemapping,
        TonemappingMode::TonyMcMapface
    );

    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        bevy::asset::AssetPlugin::default(),
        bevy::scene::ScenePlugin,
        EditorWidgetsPlugin,
        EditorPreferencesPlugin,
        ProjectSettingsPanelPlugin,
    ))
    .init_asset::<Font>()
    .insert_resource(PreferencesPersistence {
        save_to_disk: false,
    })
    .insert_resource(AppViewMode::Workbench)
    .insert_resource(project)
    .insert_resource(HubState::load())
    .init_resource::<ThemeManager>()
    .init_resource::<LanguageState>()
    .init_resource::<ButtonInput<KeyCode>>()
    .init_resource::<BlendSpace>()
    .init_resource::<RenderingSettings>()
    .add_message::<PreviewLaunchRequest>()
    .add_message::<RequestRedraw>();

    app.world_mut()
        .spawn_scene(project_settings_overlay_scene())
        .expect("spawn preferences scene");

    // Open Preferences on Project -> General tab.
    app.world_mut().write_message(OpenProjectSettingsRequest);
    app.update();

    let inspector_root = app
        .world_mut()
        .query_filtered::<Entity, With<ProjectSettingsInspectorRoot>>()
        .single(app.world())
        .expect("mounted ProjectSettingsInspectorRoot");

    let root_addr = settings_root_address();
    let canvas_addr = root_addr.child(PathSegment::Field("canvasSize".into()));
    let blend_addr = root_addr.child(PathSegment::Field("blendSpace".into()));
    let hdr_addr = root_addr
        .child(PathSegment::Field("rendering".into()))
        .child(PathSegment::Field("hdr".into()));
    let tone_addr = root_addr
        .child(PathSegment::Field("rendering".into()))
        .child(PathSegment::Field("tonemapping".into()));

    // -----------------------------------------------------------------------
    // 1. Verify initial state:
    //    - `blendSpace` omitted -> `Linear` active, NO 2px Override bar, NO `↺` Revert button;
    //    - `rendering.tonemapping` dimmed to `0.55` (`inactive_dimmed == true`) because `hdr == false`;
    //    - `canvasSize` mounts two integer `PetalsScalarInput`s (`W` and `H`).
    // -----------------------------------------------------------------------
    let (w_scalar, h_scalar) = {
        let w = app.world();
        let blend_row = find_mounted_form_row(w, inspector_root, &blend_addr);
        assert!(
            !w.get::<FormRowState>(blend_row).unwrap().override_indicator,
            "omitted blendSpace must NOT display 2px Override accent bar"
        );
        assert!(
            w.get::<UniversalRowChromeState>(blend_row)
                .unwrap()
                .revert_button
                .is_none(),
            "omitted blendSpace must NOT display `↺` Revert button"
        );

        let tone_row = find_mounted_form_row(w, inspector_root, &tone_addr);
        assert!(
            w.get::<FormRowState>(tone_row).unwrap().inactive_dimmed,
            "rendering.tonemapping must dim to 0.55 when sibling hdr == false"
        );

        let canvas_row = find_mounted_form_row(w, inspector_root, &canvas_addr);
        let scalars: Vec<Entity> = collect_descendants(w, canvas_row)
            .into_iter()
            .filter(|&e| w.get::<PetalsScalarParts>(e).is_some())
            .collect();
        assert_eq!(
            scalars.len(),
            2,
            "canvasSize must mount W and H PetalsScalarInputs"
        );
        (scalars[0], scalars[1])
    };

    // -----------------------------------------------------------------------
    // 2. Scrub `canvasSize` Width across 15 intermediate drag frames (`committed: false`),
    //    then release (`committed: true`) at `2560`:
    //    - Live `project.canvas_size` previews `(2200, 1080)` -> `(2560, 1080)`;
    //    - Coalesces into EXACTLY 1 `Cmd+Z` Undo entry;
    //    - Preserves `(2560, 1080)` tuple parens, Chinese comments, CRLF, and `customStudioMeta`;
    //    - Preserves `ProjectSettingsInspectorRoot` & `PetalsScalarInput` entities (NO `despawn_children()`!);
    //    - Does NOT write to disk (Commit vs Save, Astra §7.7 P0)!
    // -----------------------------------------------------------------------
    for step in 0..15u32 {
        let preview_w = 1960 + step * 40;
        app.world_mut().trigger(ScalarValueChange {
            entity: w_scalar,
            value: f64::from(preview_w),
            formatted: preview_w.to_string(),
            committed: false,
        });
        app.world_mut().flush();
    }
    assert_eq!(
        app.world().resource::<EditorProject>().canvas_size,
        (2520, 1080),
        "scrub_preview must refresh derived project.canvas_size live in memory"
    );
    assert_eq!(
        app.world()
            .resource::<EditorProject>()
            .hson_document(SETTINGS_DOC_PATH)
            .unwrap()
            .undo_stack
            .len(),
        0,
        "intermediate scrub_preview frames must push 0 Undo entries"
    );

    app.world_mut().trigger(ScalarValueChange {
        entity: w_scalar,
        value: 2560.0,
        formatted: "2560".into(),
        committed: true,
    });
    app.update();

    assert_eq!(
        app.world().resource::<EditorProject>().canvas_size,
        (2560, 1080)
    );
    assert_eq!(
        app.world()
            .resource::<EditorProject>()
            .hson_document(SETTINGS_DOC_PATH)
            .unwrap()
            .undo_stack
            .len(),
        1,
        "multi-frame canvasSize scrub + release must push exactly 1 Undo entry"
    );
    assert_eq!(
        std::fs::read_to_string(&settings_path).unwrap(),
        initial_disk_hson,
        "Commit MUST NOT write to disk before explicit Save"
    );
    assert!(
        app.world().get_entity(inspector_root).is_ok()
            && app.world().get_entity(w_scalar).is_ok()
            && app.world().get_entity(h_scalar).is_ok(),
        "Incremental reconciliation must preserve mounted scalar controls without despawn_children() tear-downs"
    );

    // -----------------------------------------------------------------------
    // 3. Toggle `blendSpace` chip to `srgb`, verify 2px Override accent bar + `↺` Revert button,
    //    insert a preceding comment line above `blendSpace: .srgb,`, and click `↺` Revert!
    // -----------------------------------------------------------------------
    let srgb_chip = app
        .world_mut()
        .query::<(Entity, &SegmentChip)>()
        .iter(app.world())
        .find(|(_, chip)| chip.id == "srgb")
        .map(|(e, _)| e)
        .expect("mounted `srgb` BlendSpace chip");
    app.world_mut().trigger(Activate { entity: srgb_chip });
    app.update();

    assert_eq!(
        app.world().resource::<EditorProject>().blend_space,
        BlendSpace::Srgb
    );
    assert_eq!(*app.world().resource::<BlendSpace>(), BlendSpace::Srgb);
    assert_eq!(
        app.world()
            .resource::<ProjectSettingsPanelState>()
            .doc
            .blend_space,
        BlendSpace::Srgb
    );
    assert_eq!(
        std::fs::read_to_string(&settings_path).unwrap(),
        initial_disk_hson,
        "toggling blendSpace chip must NOT touch disk before Save"
    );

    let _blend_revert_btn = {
        let w = app.world();
        let blend_row = find_mounted_form_row(w, inspector_root, &blend_addr);
        assert!(
            w.get::<FormRowState>(blend_row).unwrap().override_indicator,
            "overridden blendSpace: .srgb must display 2px Override accent bar"
        );
        w.get::<UniversalRowChromeState>(blend_row)
            .unwrap()
            .revert_button
            .expect("overridden blendSpace: .srgb must mount `↺` Revert button")
    };

    // Simulate a user adding a preceding `//` comment right above `blendSpace: .srgb,` in the
    // live working copy (e.g. via the code editor), then clicking `↺` Revert in Project Settings!
    {
        let mut proj = app.world_mut().resource_mut::<EditorProject>();
        let cur = proj.read_hson_text(SETTINGS_DOC_PATH).unwrap();
        assert!(
            cur.contains("    blendSpace: .srgb,\r\n"),
            "inserted blendSpace must preserve file CRLF line endings:\n{cur}"
        );
        let with_comment = cur.replace(
            "    blendSpace: .srgb,\r\n",
            "    // 传统 2D 立绘兼容混合空间（Revert 后注释必须保留）\r\n    blendSpace: .srgb,\r\n",
        );
        proj.apply_hson_edit(SETTINGS_DOC_PATH, None, with_comment)
            .expect("inject preceding comment above blendSpace");
    }
    app.update();

    let blend_revert_btn = {
        let w = app.world();
        let blend_row = find_mounted_form_row(w, inspector_root, &blend_addr);
        w.get::<UniversalRowChromeState>(blend_row)
            .unwrap()
            .revert_button
            .expect("blendSpace Revert button after sync")
    };
    app.world_mut().trigger(Activate {
        entity: blend_revert_btn,
    });
    app.update();

    assert_eq!(
        app.world().resource::<EditorProject>().blend_space,
        BlendSpace::Linear
    );
    assert_eq!(*app.world().resource::<BlendSpace>(), BlendSpace::Linear);
    {
        let w = app.world();
        let blend_row = find_mounted_form_row(w, inspector_root, &blend_addr);
        assert!(!w.get::<FormRowState>(blend_row).unwrap().override_indicator);
        assert!(
            w.get::<UniversalRowChromeState>(blend_row)
                .unwrap()
                .revert_button
                .is_none()
        );
        let after_revert = w
            .resource::<EditorProject>()
            .read_hson_text(SETTINGS_DOC_PATH)
            .unwrap();
        assert!(
            !after_revert.contains("blendSpace"),
            "Revert (`↺`) must losslessly delete `blendSpace: .srgb`:\n{after_revert}"
        );
        assert!(
            after_revert.contains("    // 传统 2D 立绘兼容混合空间（Revert 后注释必须保留）\r\n"),
            "Revert (`↺`) must preserve the preceding Chinese `//` comment line:\n{after_revert}"
        );
    }

    // -----------------------------------------------------------------------
    // 4. Select `rendering.tonemapping = agx` while `hdr == false` (dimmed `0.55`, still selectable!),
    //    then toggle `rendering.hdr` `PetalsSwitch` -> `true` (un-dims `tonemapping` to `1.0`!).
    // -----------------------------------------------------------------------
    let tone_dropdown_btn = {
        let w = app.world();
        let tone_row = find_mounted_form_row(w, inspector_root, &tone_addr);
        assert!(w.get::<FormRowState>(tone_row).unwrap().inactive_dimmed);
        let slot = w.get::<UniversalRowChromeState>(tone_row).unwrap().value_slot;
        collect_descendants(w, slot)
            .into_iter()
            .find(|&e| w.get::<bevy::ui_widgets::Button>(e).is_some())
            .expect("mounted tonemapping dropdown trigger button")
    };
    app.world_mut().trigger(Activate {
        entity: tone_dropdown_btn,
    });
    app.update();

    let agx_row = app
        .world_mut()
        .query::<(Entity, &DropdownRow)>()
        .iter(app.world())
        .find(|(_, r)| r.id == "agx")
        .map(|(e, _)| e)
        .expect("opened TonemappingMode DropdownRow for `agx`");
    app.world_mut().trigger(Activate { entity: agx_row });
    app.update();

    assert_eq!(
        app.world()
            .resource::<EditorProject>()
            .rendering_settings
            .tonemapping,
        TonemappingMode::AgX
    );
    assert_eq!(
        app.world().resource::<RenderingSettings>().tonemapping,
        TonemappingMode::AgX
    );
    {
        let w = app.world();
        let tone_row = find_mounted_form_row(w, inspector_root, &tone_addr);
        assert!(
            w.get::<FormRowState>(tone_row).unwrap().inactive_dimmed,
            "tonemapping must remain dimmed at 0.55 while hdr == false"
        );
    }

    let hdr_switch = {
        let w = app.world();
        let hdr_row = find_mounted_form_row(w, inspector_root, &hdr_addr);
        collect_descendants(w, hdr_row)
            .into_iter()
            .find(|&e| w.get::<PetalsSwitch>(e).is_some())
            .expect("mounted rendering.hdr PetalsSwitch")
    };
    app.world_mut().trigger(Activate { entity: hdr_switch });
    app.update();

    assert!(app.world().resource::<EditorProject>().rendering_settings.hdr);
    assert!(app.world().resource::<RenderingSettings>().hdr);
    {
        let w = app.world();
        let tone_row = find_mounted_form_row(w, inspector_root, &tone_addr);
        assert!(
            !w.get::<FormRowState>(tone_row).unwrap().inactive_dimmed,
            "tonemapping must un-dim immediately once rendering.hdr == true"
        );
    }

    // -----------------------------------------------------------------------
    // 5. Verify `Cmd+Z` / `Cmd+Shift+Z` Undo & Redo keyboard shortcuts inside Project Settings!
    // -----------------------------------------------------------------------
    let press_shortcut = |app: &mut App, shift: bool, key: KeyCode| {
        let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        keys.press(KeyCode::SuperLeft);
        if shift {
            keys.press(KeyCode::ShiftLeft);
        }
        keys.press(key);
        app.update();
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .reset_all();
    };

    // Undo `hdr: true -> false`
    press_shortcut(&mut app, false, KeyCode::KeyZ);
    assert!(!app.world().resource::<EditorProject>().rendering_settings.hdr);
    assert!(
        app.world()
            .get::<FormRowState>(find_mounted_form_row(app.world(), inspector_root, &tone_addr))
            .unwrap()
            .inactive_dimmed
    );

    // Undo `tonemapping: .agx -> "tonyMcMapface"`
    press_shortcut(&mut app, false, KeyCode::KeyZ);
    assert_eq!(
        app.world()
            .resource::<EditorProject>()
            .rendering_settings
            .tonemapping,
        TonemappingMode::TonyMcMapface
    );

    // Undo `blendSpace` Revert -> restores `blendSpace: .srgb`!
    press_shortcut(&mut app, false, KeyCode::KeyZ);
    assert_eq!(
        app.world().resource::<EditorProject>().blend_space,
        BlendSpace::Srgb
    );

    // Redo all 3 steps with `Cmd+Shift+Z`!
    press_shortcut(&mut app, true, KeyCode::KeyZ);
    assert_eq!(
        app.world().resource::<EditorProject>().blend_space,
        BlendSpace::Linear
    );
    press_shortcut(&mut app, true, KeyCode::KeyZ);
    assert_eq!(
        app.world()
            .resource::<EditorProject>()
            .rendering_settings
            .tonemapping,
        TonemappingMode::AgX
    );
    press_shortcut(&mut app, true, KeyCode::KeyZ);
    assert!(app.world().resource::<EditorProject>().rendering_settings.hdr);

    // Before Save: disk MUST STILL match `initial_disk_hson` byte-for-byte!
    assert_eq!(
        std::fs::read_to_string(&settings_path).unwrap(),
        initial_disk_hson,
        "Disk settings.hson must remain 100% untouched before explicit Save"
    );

    // -----------------------------------------------------------------------
    // 6. Press `Cmd+S` -> atomically flushes the lossless working copy to disk!
    // -----------------------------------------------------------------------
    press_shortcut(&mut app, false, KeyCode::KeyS);

    let saved_disk = std::fs::read_to_string(&settings_path).expect("read saved settings.hson");
    let expected_saved = concat!(
        ".{\r\n",
        "    // 项目元信息（中文注释必须逐字节保留）\r\n",
        "    name: \"Sample Lossless\",\r\n",
        "    // 设计基准分辨率（保持圆括号元组语法）\r\n",
        "    canvasSize: (2560, 1080),\r\n",
        "    startup: \"startup.hks\",\r\n",
        "    // 3D 渲染与色调映射配置\r\n",
        "    rendering: .{\r\n",
        "        hdr: true,\r\n",
        "        tonemapping: .agx,\r\n",
        "    },\r\n",
        "    // 未知自定义扩展字段（严禁被 to_hson 擦除或重排）\r\n",
        "    customStudioMeta: .{\r\n",
        "        channel: \"steam-ea\",\r\n",
        "        buildNumber: 4201,\r\n",
        "    },\r\n",
        "    // 传统 2D 立绘兼容混合空间（Revert 后注释必须保留）\r\n",
        "}\r\n",
    );
    assert_eq!(
        saved_disk, expected_saved,
        "Saved settings.hson must preserve Chinese comments, CRLF, (2560, 1080) tuple parens, and unknown custom fields byte-for-byte"
    );
    assert!(
        !app.world()
            .resource::<EditorProject>()
            .hson_document(SETTINGS_DOC_PATH)
            .unwrap()
            .dirty
    );
    let launches: Vec<PreviewLaunchRequest> = app
        .world_mut()
        .resource_mut::<Messages<PreviewLaunchRequest>>()
        .drain()
        .collect();
    assert_eq!(launches.len(), 1);
    assert!(launches[0].preserve_pause);

    // Ensure action toolbar stays mounted cleanly.
    let action_bars = app
        .world_mut()
        .query_filtered::<Entity, With<ProjectSettingsActionToolbar>>()
        .iter(app.world())
        .count();
    assert_eq!(action_bars, 1);
}

#[test]
fn unsaved_code_editor_settings_hson_and_project_settings_panel_stay_synchronized_without_clobbering()
{
    use hiraku_engine::BlendSpace;
    use hiraku_petals::SegmentChip;

    use crate::model::scaffold_new_project_at;
    use crate::ui::preferences::{EditorPreferencesPlugin, PreferencesPersistence};
    use crate::ui::widgets::EditorWidgetsPlugin;

    let tmp = make_temp_dir("code-editor-sync");
    let ws_dir = scaffold_new_project_at(&tmp.0.join("sync_proj"), "Sync Test", (1920, 1080))
        .expect("scaffold test project");
    let settings_path = ws_dir.join("project").join("settings.hson");
    let original_disk = std::fs::read_to_string(&settings_path).unwrap();

    let mut project = EditorProject::load_directory(&ws_dir);

    // 1. User makes an unsaved manual edit in the code editor (`sync_hson_working_copy`).
    let dirty_code_editor_hson = concat!(
        ".{\n",
        "    // 代码编辑器中尚未保存的手写注释\n",
        "    name: \"Code Editor Draft\",\n",
        "    canvasSize: (1600, 900),\n",
        "    startup: \"startup.hks\",\n",
        "    handwrittenFlag: \"do-not-clobber\",\n",
        "}\n",
    );
    project
        .sync_hson_working_copy(SETTINGS_DOC_PATH, dirty_code_editor_hson)
        .expect("sync unsaved code editor working copy");

    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        bevy::asset::AssetPlugin::default(),
        bevy::scene::ScenePlugin,
        EditorWidgetsPlugin,
        EditorPreferencesPlugin,
        ProjectSettingsPanelPlugin,
    ))
    .init_asset::<Font>()
    .insert_resource(PreferencesPersistence {
        save_to_disk: false,
    })
    .insert_resource(AppViewMode::Workbench)
    .insert_resource(project)
    .insert_resource(HubState::load())
    .init_resource::<ThemeManager>()
    .init_resource::<LanguageState>()
    .init_resource::<ButtonInput<KeyCode>>()
    .init_resource::<BlendSpace>()
    .add_message::<RequestRedraw>();

    app.world_mut()
        .spawn_scene(project_settings_overlay_scene())
        .expect("spawn preferences scene");

    // 2. Opening Project Settings reads the unsaved working copy (`(1600, 900)` & `"Code Editor Draft"`), NOT stale disk!
    app.world_mut().write_message(OpenProjectSettingsRequest);
    app.update();

    assert_eq!(
        app.world()
            .resource::<ProjectSettingsPanelState>()
            .doc
            .name
            .as_deref(),
        Some("Code Editor Draft")
    );
    assert_eq!(
        app.world()
            .resource::<ProjectSettingsPanelState>()
            .doc
            .canvas_size,
        Some([1600, 900])
    );

    // 3. Toggling `blendSpace` to `srgb` in Project Settings patches on top of the unsaved working copy!
    let srgb_chip = app
        .world_mut()
        .query::<(Entity, &SegmentChip)>()
        .iter(app.world())
        .find(|(_, chip)| chip.id == "srgb")
        .map(|(e, _)| e)
        .expect("srgb chip");
    app.world_mut().trigger(Activate { entity: srgb_chip });
    app.update();

    let combined = app
        .world()
        .resource::<EditorProject>()
        .read_hson_text(SETTINGS_DOC_PATH)
        .unwrap();
    assert!(combined.contains("// 代码编辑器中尚未保存的手写注释\n"));
    assert!(combined.contains("name: \"Code Editor Draft\",\n"));
    assert!(combined.contains("canvasSize: (1600, 900),\n"));
    assert!(combined.contains("handwrittenFlag: \"do-not-clobber\",\n"));
    assert!(combined.contains("blendSpace: .srgb,\n"));
    assert_eq!(
        std::fs::read_to_string(&settings_path).unwrap(),
        original_disk,
        "Disk must remain untouched until explicit Save"
    );

    // 4. `Cmd+Z` restores `dirty_code_editor_hson` verbatim without losing the user's unsaved draft!
    assert!(app.world_mut().resource_mut::<EditorProject>().undo_active());
    app.update();
    assert_eq!(
        app.world()
            .resource::<EditorProject>()
            .read_hson_text(SETTINGS_DOC_PATH)
            .unwrap(),
        dirty_code_editor_hson
    );
}

#[test]
fn sub_tabs_reconcile_gamepad_localization_and_preferences_in_place_without_despawning_inspector_root()
{
    use hiraku_petals::{PetalsScalarParts, ScalarValueChange, SegmentChip};

    use crate::model::scaffold_new_project_at;
    use crate::ui::preferences::{EditorPreferencesPlugin, PreferencesPersistence};
    use crate::ui::widgets::EditorWidgetsPlugin;

    let tmp = make_temp_dir("all-tabs");
    let ws_dir = scaffold_new_project_at(&tmp.0.join("tabs_proj"), "Tabs Project", (1920, 1080))
        .expect("scaffold test project");
    let project = EditorProject::load_directory(&ws_dir);

    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        bevy::asset::AssetPlugin::default(),
        bevy::scene::ScenePlugin,
        EditorWidgetsPlugin,
        EditorPreferencesPlugin,
        ProjectSettingsPanelPlugin,
    ))
    .init_asset::<Font>()
    .insert_resource(PreferencesPersistence {
        save_to_disk: false,
    })
    .insert_resource(AppViewMode::Workbench)
    .insert_resource(project)
    .insert_resource(HubState::load())
    .init_resource::<ThemeManager>()
    .init_resource::<LanguageState>()
    .init_resource::<ButtonInput<KeyCode>>()
    .add_message::<RequestRedraw>();

    app.world_mut()
        .spawn_scene(project_settings_overlay_scene())
        .expect("spawn preferences scene");

    app.world_mut().write_message(OpenProjectSettingsRequest);
    app.update();

    let inspector_root = app
        .world_mut()
        .query_filtered::<Entity, With<ProjectSettingsInspectorRoot>>()
        .single(app.world())
        .expect("ProjectSettingsInspectorRoot");

    // 1. Switch to `Input & Printer` tab -> enable `gamepadNavigation: Custom Table`.
    let input_tab_chip = app
        .world_mut()
        .query::<(Entity, &SegmentChip)>()
        .iter(app.world())
        .find(|(_, c)| c.id == "input_printer")
        .map(|(e, _)| e)
        .expect("input_printer tab chip");
    app.world_mut().trigger(Activate {
        entity: input_tab_chip,
    });
    app.update();
    assert_eq!(
        app.world_mut()
            .query_filtered::<Entity, With<ProjectSettingsInspectorRoot>>()
            .single(app.world())
            .unwrap(),
        inspector_root,
        "Switching Project Settings sub-tabs must reconcile in-place on the same ProjectSettingsInspectorRoot"
    );

    let custom_gp_chip = app
        .world_mut()
        .query::<(Entity, &SegmentChip)>()
        .iter(app.world())
        .find(|(_, c)| c.id == "custom")
        .map(|(e, _)| e)
        .expect("gamepadNavigation `custom` chip");
    app.world_mut().trigger(Activate {
        entity: custom_gp_chip,
    });
    app.update();

    let hson_after_gp = app
        .world()
        .resource::<EditorProject>()
        .read_hson_text(SETTINGS_DOC_PATH)
        .unwrap();
    assert!(
        hson_after_gp.contains("gamepadNavigation: .{"),
        "expected custom gamepadNavigation map in:\n{hson_after_gp}"
    );

    // 2. Switch to `Localization` tab -> enable `localization` -> verify valid initial `en` seed.
    let loc_tab_chip = app
        .world_mut()
        .query::<(Entity, &SegmentChip)>()
        .iter(app.world())
        .find(|(_, c)| c.id == "localization")
        .map(|(e, _)| e)
        .expect("localization tab chip");
    app.world_mut().trigger(Activate {
        entity: loc_tab_chip,
    });
    app.update();

    let enable_loc_chip = app
        .world_mut()
        .query::<(Entity, &SegmentChip)>()
        .iter(app.world())
        .find(|(_, c)| c.id == "enabled")
        .map(|(e, _)| e)
        .expect("localization `enabled` chip");
    app.world_mut().trigger(Activate {
        entity: enable_loc_chip,
    });
    app.update();

    let hson_after_loc = app
        .world()
        .resource::<EditorProject>()
        .read_hson_text(SETTINGS_DOC_PATH)
        .unwrap();
    assert!(
        hson_after_loc.contains("localization: .{"),
        "expected localization map in:\n{hson_after_loc}"
    );
    assert!(
        ProjectSettingsDocument::parse_and_validate(&hson_after_loc).is_ok(),
        "enabled localization seed must pass domain validation:\n{hson_after_loc}"
    );

    // 3. Switch to `Preferences` tab -> commit `userPreferences.masterVolume = 0.75`.
    let pref_tab_chip = app
        .world_mut()
        .query::<(Entity, &SegmentChip)>()
        .iter(app.world())
        .find(|(_, c)| c.id == "preferences")
        .map(|(e, _)| e)
        .expect("preferences tab chip");
    app.world_mut().trigger(Activate {
        entity: pref_tab_chip,
    });
    app.update();

    let master_vol_addr = settings_root_address()
        .child(PathSegment::Field("userPreferences".into()))
        .child(PathSegment::Field("masterVolume".into()));
    let master_vol_scalar = {
        let w = app.world();
        let row = find_mounted_form_row(w, inspector_root, &master_vol_addr);
        collect_descendants(w, row)
            .into_iter()
            .find(|&e| w.get::<PetalsScalarParts>(e).is_some())
            .expect("masterVolume PetalsScalarInput")
    };
    app.world_mut().trigger(ScalarValueChange {
        entity: master_vol_scalar,
        value: 0.75,
        formatted: "0.75".into(),
        committed: true,
    });
    app.update();

    let hson_after_pref = app
        .world()
        .resource::<EditorProject>()
        .read_hson_text(SETTINGS_DOC_PATH)
        .unwrap();
    assert!(
        hson_after_pref.contains("masterVolume: 0.75"),
        "expected `masterVolume: 0.75` inside `userPreferences`:\n{hson_after_pref}"
    );
}

#[test]
fn settings_panel_300_scrub_frames_coalesce_one_undo_preserve_full_80_history_on_cancel_and_reject_mid_scrub_external_edits()
{
    use hiraku_petals::{PetalsScalarParts, ScalarEditCancelled, ScalarValueChange};

    use crate::model::{project::MAX_DOCUMENT_UNDO_ENTRIES, scaffold_new_project_at};
    use crate::ui::preferences::{EditorPreferencesPlugin, PreferencesPersistence};
    use crate::ui::widgets::EditorWidgetsPlugin;

    let tmp = make_temp_dir("scrub-80-undo");
    let ws_dir = scaffold_new_project_at(&tmp.0.join("scrub_proj"), "Scrub Project", (1920, 1080))
        .expect("scaffold test project");
    let mut project = EditorProject::load_directory(&ws_dir);
    let baseline_hson = project.read_hson_text(SETTINGS_DOC_PATH).unwrap();
    project
        .sync_hson_working_copy(SETTINGS_DOC_PATH, &baseline_hson)
        .expect("load settings.hson into hson_documents");

    // Seed full 80-entry Undo history on `settings.hson`.
    {
        let hdoc = project.hson_documents.get_mut(SETTINGS_DOC_PATH).unwrap();
        for idx in 0..MAX_DOCUMENT_UNDO_ENTRIES {
            hdoc.undo_stack
                .push(format!(".{{ name: \"History #{idx}\" }}\n"));
        }
        hdoc.dirty = false;
    }
    let oldest_entry = project.hson_documents[SETTINGS_DOC_PATH].undo_stack[0].clone();

    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        bevy::asset::AssetPlugin::default(),
        bevy::scene::ScenePlugin,
        EditorWidgetsPlugin,
        EditorPreferencesPlugin,
        ProjectSettingsPanelPlugin,
    ))
    .init_asset::<Font>()
    .insert_resource(PreferencesPersistence {
        save_to_disk: false,
    })
    .insert_resource(AppViewMode::Workbench)
    .insert_resource(project)
    .insert_resource(HubState::load())
    .init_resource::<ThemeManager>()
    .init_resource::<LanguageState>()
    .init_resource::<ButtonInput<KeyCode>>()
    .add_message::<RequestRedraw>();

    app.world_mut()
        .spawn_scene(project_settings_overlay_scene())
        .expect("spawn preferences scene");

    app.world_mut().write_message(OpenProjectSettingsRequest);
    app.update();

    let inspector_root = app
        .world_mut()
        .query_filtered::<Entity, With<ProjectSettingsInspectorRoot>>()
        .single(app.world())
        .unwrap();
    let canvas_addr = settings_root_address().child(PathSegment::Field("canvasSize".into()));
    let w_scalar = {
        let w = app.world();
        let canvas_row = find_mounted_form_row(w, inspector_root, &canvas_addr);
        collect_descendants(w, canvas_row)
            .into_iter()
            .find(|&e| w.get::<PetalsScalarParts>(e).is_some())
            .expect("canvasSize W scalar")
    };

    // 1. Astra §13 #16: At full 80 Undo entries, scrub 300 frames + Cancel -> 0 history eviction!
    for i in 0..300u32 {
        let w_val = 1280 + (i % 1200);
        app.world_mut().trigger(ScalarValueChange {
            entity: w_scalar,
            value: f64::from(w_val),
            formatted: w_val.to_string(),
            committed: false,
        });
        app.world_mut().flush();
    }
    app.world_mut().trigger(ScalarEditCancelled {
        entity: w_scalar,
        restored_text: "1920".into(),
    });
    app.update();

    {
        let proj = app.world().resource::<EditorProject>();
        let hdoc = proj.hson_document(SETTINGS_DOC_PATH).unwrap();
        assert_eq!(hdoc.undo_stack.len(), MAX_DOCUMENT_UNDO_ENTRIES);
        assert_eq!(
            hdoc.undo_stack[0], oldest_entry,
            "Scrub + Cancel at 80 Undo entries must NEVER evict oldest history entry"
        );
        assert!(!hdoc.dirty);
        assert_eq!(hdoc.source, baseline_hson);
        assert_eq!(proj.canvas_size, (1920, 1080));
    }

    // 2. Astra §13 #15: Scrub 300 frames + Commit -> pushes ONLY 1 single Undo entry!
    let w_scalar = {
        let w = app.world();
        let canvas_row = find_mounted_form_row(w, inspector_root, &canvas_addr);
        collect_descendants(w, canvas_row)
            .into_iter()
            .find(|&e| w.get::<PetalsScalarParts>(e).is_some())
            .expect("canvasSize W scalar after cancel reconcile")
    };
    {
        let mut proj = app.world_mut().resource_mut::<EditorProject>();
        proj.hson_documents
            .get_mut(SETTINGS_DOC_PATH)
            .unwrap()
            .undo_stack
            .clear();
    }
    for i in 0..300u32 {
        let w_val = 1280 + (i % 1280);
        app.world_mut().trigger(ScalarValueChange {
            entity: w_scalar,
            value: f64::from(w_val),
            formatted: w_val.to_string(),
            committed: false,
        });
        app.world_mut().flush();
    }
    app.world_mut().trigger(ScalarValueChange {
        entity: w_scalar,
        value: 3840.0,
        formatted: "3840".into(),
        committed: true,
    });
    app.update();

    assert_eq!(
        app.world()
            .resource::<EditorProject>()
            .hson_document(SETTINGS_DOC_PATH)
            .unwrap()
            .undo_stack
            .len(),
        1,
        "300 consecutive scrub frames + 1 release must record exactly 1 Undo entry"
    );
    assert_eq!(
        app.world().resource::<EditorProject>().canvas_size,
        (3840, 1080)
    );

    // 3. Astra §13 #17: External modification mid-scrub rejects stale scrub & release without clobbering!
    let w_scalar = {
        let w = app.world();
        let canvas_row = find_mounted_form_row(w, inspector_root, &canvas_addr);
        collect_descendants(w, canvas_row)
            .into_iter()
            .find(|&e| w.get::<PetalsScalarParts>(e).is_some())
            .expect("canvasSize W scalar after commit reconcile")
    };
    app.world_mut().trigger(ScalarValueChange {
        entity: w_scalar,
        value: 2000.0,
        formatted: "2000".into(),
        committed: false,
    });
    app.world_mut().flush();

    let external_edit =
        ".{\n    // 外部代码编辑器紧急修改\n    name: \"External Override\",\n    canvasSize: (1440, 900),\n    startup: \"startup.hks\",\n}\n";
    app.world_mut()
        .resource_mut::<EditorProject>()
        .sync_hson_working_copy(SETTINGS_DOC_PATH, external_edit)
        .expect("external edit mid-scrub");

    // Trailing scrub frame AND pointer-release commit from the stale gesture MUST both be rejected!
    app.world_mut().trigger(ScalarValueChange {
        entity: w_scalar,
        value: 2100.0,
        formatted: "2100".into(),
        committed: false,
    });
    app.world_mut().flush();
    app.world_mut().trigger(ScalarValueChange {
        entity: w_scalar,
        value: 2200.0,
        formatted: "2200".into(),
        committed: true,
    });
    app.update();

    assert_eq!(
        app.world()
            .resource::<EditorProject>()
            .read_hson_text(SETTINGS_DOC_PATH)
            .unwrap(),
        external_edit,
        "Mid-scrub external edit must NEVER be overwritten by stale drag release"
    );
    assert_eq!(
        app.world().resource::<EditorProject>().canvas_size,
        (1440, 900)
    );
    assert!(
        app.world()
            .resource::<ProjectSettingsPanelState>()
            .status_is_error
    );
}

#[test]
fn live_icon_import_patches_working_copy_losslessly_with_one_undo_step_and_leaves_disk_untouched_until_save()
{
    use hiraku_engine::{BlendSpace, RenderingSettings};

    use crate::model::scaffold_new_project_at;
    use crate::ui::asset_browser::AssetBrowserPlugin;
    use crate::ui::file_dialog::FileDialogResult;
    use crate::ui::preferences::{EditorPreferencesPlugin, PreferencesPersistence};
    use crate::ui::toolbar::PreviewLaunchRequest;
    use crate::ui::widgets::EditorWidgetsPlugin;

    // Minimal valid 1x1 transparent PNG payload.
    const TINY_PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    let tmp = make_temp_dir("live-icon-import");
    let ws_dir = scaffold_new_project_at(&tmp.0.join("icon_proj"), "Keep", (1920, 1080))
        .expect("scaffold test project");
    let assets_dir = ws_dir.join("project");
    let settings_path = assets_dir.join("settings.hson");

    // Exact Astra P0-02 counterexample fixture: `.{` with CRLF, same-line sibling `name: "Keep"`,
    // and trailing Chinese `// 重要` comment.
    let initial_disk_hson = ".{\r\n    icon: \"old.png\", name: \"Keep\", // 重要\r\n}\r\n";
    std::fs::write(assets_dir.join("old.png"), TINY_PNG).expect("seed old.png");
    std::fs::write(&settings_path, initial_disk_hson).expect("seed settings.hson");

    let new_icon_src = tmp.0.join("new_icon.png");
    std::fs::write(&new_icon_src, TINY_PNG).expect("write external new_icon.png");

    let project = EditorProject::load_directory(&ws_dir);
    assert_eq!(project.settings_icon.as_deref(), Some("old.png"));
    assert_eq!(project.name, "Keep");

    let mut script_editor = ScriptEditorState::default();
    script_editor.open_file(&project, SETTINGS_DOC_PATH, None);

    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        bevy::asset::AssetPlugin::default(),
        bevy::scene::ScenePlugin,
        EditorWidgetsPlugin,
        EditorPreferencesPlugin,
        AssetBrowserPlugin,
        ProjectSettingsPanelPlugin,
    ))
    .init_asset::<Font>()
    .insert_resource(PreferencesPersistence {
        save_to_disk: false,
    })
    .insert_resource(AppViewMode::Workbench)
    .insert_resource(project)
    .insert_resource(script_editor)
    .insert_resource(HubState::load())
    .init_resource::<ThemeManager>()
    .init_resource::<LanguageState>()
    .init_resource::<ButtonInput<KeyCode>>()
    .init_resource::<BlendSpace>()
    .init_resource::<RenderingSettings>()
    .add_message::<OpenFileDialogRequest>()
    .add_message::<FileDialogResult>()
    .add_message::<PreviewLaunchRequest>()
    .add_message::<RequestRedraw>();

    app.world_mut()
        .spawn_scene(project_settings_overlay_scene())
        .expect("spawn preferences scene");

    // Open Project Settings on General tab.
    app.world_mut().write_message(OpenProjectSettingsRequest);
    app.update();

    // Click "Import Icon..." inside ProjectSettingsActionToolbar and verify dialog request.
    let action_toolbar = app
        .world_mut()
        .query_filtered::<Entity, With<ProjectSettingsActionToolbar>>()
        .single(app.world())
        .expect("mounted ProjectSettingsActionToolbar");
    let import_btn = collect_descendants(app.world(), action_toolbar)
        .into_iter()
        .find(|&e| app.world().get::<bevy::ui_widgets::Button>(e).is_some())
        .expect("Import Icon... button");
    app.world_mut().trigger(Activate { entity: import_btn });
    app.update();

    let dialog_reqs: Vec<OpenFileDialogRequest> = app
        .world_mut()
        .resource_mut::<Messages<OpenFileDialogRequest>>()
        .drain()
        .collect();
    assert_eq!(dialog_reqs.len(), 1);
    assert_eq!(dialog_reqs[0].purpose, FileDialogPurpose::AssetImportIcon);

    // Deliver the file dialog selection to `AssetBrowserPlugin` and pump until async copy completes.
    app.world_mut().write_message(FileDialogResult {
        purpose: FileDialogPurpose::AssetImportIcon,
        paths: vec![new_icon_src],
    });
    app.update();

    for _ in 0..500 {
        if !app.world().resource::<EditorProject>().async_busy {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
        app.update();
    }
    // Run two additional frames while Project Settings is open to prove zero double-commit!
    app.update();
    app.update();

    assert!(
        !app.world().resource::<EditorProject>().async_busy,
        "async icon import worker should finish cleanly"
    );
    assert!(
        assets_dir.join("new_icon.png").is_file(),
        "worker must copy new_icon.png into project assets directory"
    );

    // P0-02 invariant 1: Disk `settings.hson` MUST remain 100% untouched before explicit Save!
    assert_eq!(
        std::fs::read_to_string(&settings_path).unwrap(),
        initial_disk_hson,
        "Live icon import must NEVER modify settings.hson on disk before explicit Save!"
    );

    // P0-02 invariant 2: Working copy preserves same-line `name: "Keep"`, `// 重要`, and CRLF!
    let expected_patched = ".{\r\n    icon: \"new_icon.png\", name: \"Keep\", // 重要\r\n}\r\n";
    {
        let proj = app.world().resource::<EditorProject>();
        assert_eq!(
            proj.read_hson_text(SETTINGS_DOC_PATH).unwrap(),
            expected_patched
        );
        assert_eq!(proj.settings_icon.as_deref(), Some("new_icon.png"));
        assert_eq!(proj.name, "Keep");

        let hdoc = proj
            .hson_document(SETTINGS_DOC_PATH)
            .expect("tracked settings.hson working copy");
        assert!(hdoc.dirty, "working copy must be marked dirty before Save");
        assert_eq!(
            hdoc.undo_stack.len(),
            1,
            "live icon import must push exactly 1 Undo step (no double-commit when panel is open!)"
        );

        // `CodeBuffer` normalizes display lines to `\n` while `EditorProject` preserves `\r\n`.
        let expected_display = expected_patched.replace("\r\n", "\n");
        let se = app.world().resource::<ScriptEditorState>();
        assert_eq!(
            se.hson_buffer_source(SETTINGS_DOC_PATH),
            Some((expected_display.as_str(), true))
        );
        assert_eq!(
            se.hson_disk_source(SETTINGS_DOC_PATH),
            Some(initial_disk_hson)
        );
    }

    // P0-02 invariant 3: 1-step `Cmd+Z` Undo & `Cmd+Shift+Z` Redo round-trip byte-for-byte!
    let press_shortcut = |app: &mut App, shift: bool, key: KeyCode| {
        let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        keys.press(KeyCode::SuperLeft);
        if shift {
            keys.press(KeyCode::ShiftLeft);
        }
        keys.press(key);
        app.update();
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .reset_all();
    };

    press_shortcut(&mut app, false, KeyCode::KeyZ);

    {
        let proj = app.world().resource::<EditorProject>();
        assert_eq!(
            proj.read_hson_text(SETTINGS_DOC_PATH).unwrap(),
            initial_disk_hson
        );
        assert_eq!(proj.settings_icon.as_deref(), Some("old.png"));
        assert!(!proj.hson_document(SETTINGS_DOC_PATH).unwrap().dirty);
    }

    press_shortcut(&mut app, true, KeyCode::KeyZ);

    assert_eq!(
        app.world()
            .resource::<EditorProject>()
            .read_hson_text(SETTINGS_DOC_PATH)
            .unwrap(),
        expected_patched
    );

    // P0-02 invariant 4: Explicit `Cmd+S` Save flushes `expected_patched` atomically to disk!
    press_shortcut(&mut app, false, KeyCode::KeyS);

    assert_eq!(
        std::fs::read_to_string(&settings_path).unwrap(),
        expected_patched,
        "Explicit Save must write the exact lossless working copy to disk"
    );
    assert!(
        !app.world()
            .resource::<EditorProject>()
            .hson_document(SETTINGS_DOC_PATH)
            .unwrap()
            .dirty
    );
    {
        let expected_display = expected_patched.replace("\r\n", "\n");
        let se = app.world().resource::<ScriptEditorState>();
        assert_eq!(
            se.hson_buffer_source(SETTINGS_DOC_PATH).map(|(t, _)| t),
            Some(expected_display.as_str())
        );
        assert_eq!(
            se.hson_disk_source(SETTINGS_DOC_PATH),
            Some(expected_patched)
        );
    }
}

#[test]
fn reload_reads_external_disk_edits_and_save_settings_leaves_unrelated_dirty_char_hson_untouched() {
    use hiraku_engine::{BlendSpace, RenderingSettings};
    use hiraku_petals::{PetalsScalarParts, ScalarValueChange};

    use crate::model::scaffold_new_project_at;
    use crate::ui::preferences::{EditorPreferencesPlugin, PreferencesPersistence};
    use crate::ui::toolbar::PreviewLaunchRequest;
    use crate::ui::widgets::EditorWidgetsPlugin;

    let tmp = make_temp_dir("reload-and-scoped-save");
    let ws_dir =
        scaffold_new_project_at(&tmp.0.join("scoped_proj"), "Scoped Settings", (1920, 1080))
            .expect("scaffold test project");
    let assets_dir = ws_dir.join("project");
    let settings_path = assets_dir.join("settings.hson");

    let initial_settings = concat!(
        ".{\r\n",
        "    name: \"Scoped Settings\",\r\n",
        "    canvasSize: (1920, 1080),\r\n",
        "    startup: \"startup.hks\",\r\n",
        "}\r\n",
    );
    std::fs::write(&settings_path, initial_settings).expect("seed settings.hson");

    // Seed an on-disk `characters/hero.char.hson` that will carry unrelated unsaved edits in memory.
    let chars_dir = assets_dir.join("characters");
    std::fs::create_dir_all(&chars_dir).expect("create characters dir");
    let hero_disk_path = chars_dir.join("hero.char.hson");
    let hero_initial_disk = ".{\n    // 角色原始磁盘内容\n    name: \"Hero Disk\",\n}\n";
    std::fs::write(&hero_disk_path, hero_initial_disk).expect("seed hero.char.hson");

    let mut project = EditorProject::load_directory(&ws_dir);
    let hero_unsaved_working = ".{\n    // 角色未保存内存草稿（Save Settings 严禁偷写到磁盘！）\n    name: \"Hero Unsaved Draft\",\n}\n";
    project
        .apply_hson_edit(
            "characters/hero.char.hson",
            None,
            hero_unsaved_working.to_string(),
        )
        .expect("dirty hero.char.hson in memory");
    assert!(
        project
            .hson_document("characters/hero.char.hson")
            .unwrap()
            .dirty
    );

    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        bevy::asset::AssetPlugin::default(),
        bevy::scene::ScenePlugin,
        EditorWidgetsPlugin,
        EditorPreferencesPlugin,
        ProjectSettingsPanelPlugin,
    ))
    .init_asset::<Font>()
    .insert_resource(PreferencesPersistence {
        save_to_disk: false,
    })
    .insert_resource(AppViewMode::Workbench)
    .insert_resource(project)
    .insert_resource(HubState::load())
    .init_resource::<ThemeManager>()
    .init_resource::<LanguageState>()
    .init_resource::<ButtonInput<KeyCode>>()
    .init_resource::<BlendSpace>()
    .init_resource::<RenderingSettings>()
    .add_message::<PreviewLaunchRequest>()
    .add_message::<RequestRedraw>();

    app.world_mut()
        .spawn_scene(project_settings_overlay_scene())
        .expect("spawn preferences scene");

    app.world_mut().write_message(OpenProjectSettingsRequest);
    app.update();

    let inspector_root = app
        .world_mut()
        .query_filtered::<Entity, With<ProjectSettingsInspectorRoot>>()
        .single(app.world())
        .expect("mounted ProjectSettingsInspectorRoot");
    let footer = app
        .world_mut()
        .query_filtered::<Entity, With<ProjectSettingsFooter>>()
        .single(app.world())
        .expect("mounted ProjectSettingsFooter");

    let find_footer_btn = |world: &World, i18n_key: &str| -> Entity {
        collect_descendants(world, footer)
            .into_iter()
            .find(|&e| {
                world.get::<bevy::ui_widgets::Button>(e).is_some()
                    && collect_descendants(world, e).into_iter().any(|c| {
                        world
                            .get::<LocalizedText>(c)
                            .is_some_and(|lt| lt.0 == i18n_key)
                    })
            })
            .unwrap_or_else(|| panic!("expected footer button `{i18n_key}`"))
    };

    // -----------------------------------------------------------------------
    // Part 1 (§6.2 P2 — Scoped Save): Edit `canvasSize.W` to 2560 and click
    // "Save Settings" -> flushes ONLY `settings.hson`, NOT `characters/hero.char.hson`!
    // -----------------------------------------------------------------------
    let canvas_addr = settings_root_address().child(PathSegment::Field("canvasSize".into()));
    let w_scalar = {
        let w = app.world();
        let canvas_row = find_mounted_form_row(w, inspector_root, &canvas_addr);
        collect_descendants(w, canvas_row)
            .into_iter()
            .find(|&e| w.get::<PetalsScalarParts>(e).is_some())
            .expect("canvasSize W scalar")
    };
    app.world_mut().trigger(ScalarValueChange {
        entity: w_scalar,
        value: 2560.0,
        formatted: "2560".into(),
        committed: true,
    });
    app.update();

    let save_btn = find_footer_btn(app.world(), "preferences.save_project_settings");
    app.world_mut().trigger(Activate { entity: save_btn });
    app.update();

    let saved_settings_disk = std::fs::read_to_string(&settings_path).unwrap();
    assert!(
        saved_settings_disk.contains("canvasSize: (2560, 1080),\r\n"),
        "Save Settings must flush settings.hson to disk: {saved_settings_disk}"
    );
    assert!(
        !app.world()
            .resource::<EditorProject>()
            .hson_document(SETTINGS_DOC_PATH)
            .unwrap()
            .dirty
    );

    // Unrelated dirty `characters/hero.char.hson` MUST still be dirty in memory and untouched on disk!
    assert_eq!(
        std::fs::read_to_string(&hero_disk_path).unwrap(),
        hero_initial_disk,
        "Save Settings must NEVER flush unrelated dirty *.char.hson working copies to disk!"
    );
    {
        let proj = app.world().resource::<EditorProject>();
        let hero_hdoc = proj
            .hson_document("characters/hero.char.hson")
            .expect("hero.char.hson working copy");
        assert!(
            hero_hdoc.dirty,
            "unrelated *.char.hson working copy must remain dirty after Save Settings"
        );
        assert_eq!(hero_hdoc.source, hero_unsaved_working);
    }

    // -----------------------------------------------------------------------
    // Part 2 (§6.2 P2 — Reload reads external disk edits): Modify `settings.hson`
    // externally on disk while `hdoc.disk_source` still caches `(2560, 1080)`,
    // AND make an unsaved in-memory edit `(1280, 1080)`, then click "Reload"!
    // -----------------------------------------------------------------------
    let w_scalar = {
        let w = app.world();
        let canvas_row = find_mounted_form_row(w, inspector_root, &canvas_addr);
        collect_descendants(w, canvas_row)
            .into_iter()
            .find(|&e| w.get::<PetalsScalarParts>(e).is_some())
            .expect("canvasSize W scalar after save")
    };
    app.world_mut().trigger(ScalarValueChange {
        entity: w_scalar,
        value: 1280.0,
        formatted: "1280".into(),
        committed: true,
    });
    app.update();

    let external_disk_edit = concat!(
        ".{\r\n",
        "    // 外部工具在磁盘上修改了分辨率与混合空间\r\n",
        "    name: \"External Reloaded\",\r\n",
        "    canvasSize: (3440, 1440),\r\n",
        "    blendSpace: .srgb,\r\n",
        "    startup: \"startup.hks\",\r\n",
        "}\r\n",
    );
    std::fs::write(&settings_path, external_disk_edit).expect("write external settings.hson edit");

    let reload_btn = find_footer_btn(app.world(), "preferences.reload");
    app.world_mut().trigger(Activate { entity: reload_btn });
    app.update();

    {
        let proj = app.world().resource::<EditorProject>();
        assert_eq!(
            proj.read_hson_text(SETTINGS_DOC_PATH).unwrap(),
            external_disk_edit,
            "Reload must read external disk changes rather than stale cached disk_source"
        );
        let hdoc = proj.hson_document(SETTINGS_DOC_PATH).unwrap();
        assert_eq!(
            hdoc.disk_source, external_disk_edit,
            "Reload must refresh hdoc.disk_source to match the external disk file"
        );
        assert!(
            !hdoc.dirty,
            "Reloaded settings.hson must be clean against disk"
        );
        assert_eq!(proj.name, "External Reloaded");
        assert_eq!(proj.canvas_size, (3440, 1440));
        assert_eq!(proj.blend_space, BlendSpace::Srgb);
    }
    assert_eq!(
        *app.world().resource::<BlendSpace>(),
        BlendSpace::Srgb,
        "Reload must synchronize live BlendSpace host resource"
    );
}

#[test]
fn p1_g_cross_project_async_icon_import_completion_never_mutates_newly_opened_project_settings() {
    use hiraku_engine::{BlendSpace, RenderingSettings};

    use crate::model::scaffold_new_project_at;
    use crate::ui::asset_browser::{
        AssetBrowserPlugin, queue_test_finished_icon_import_event,
    };
    use crate::ui::file_dialog::FileDialogResult;
    use crate::ui::preferences::{EditorPreferencesPlugin, PreferencesPersistence};
    use crate::ui::toolbar::PreviewLaunchRequest;
    use crate::ui::widgets::EditorWidgetsPlugin;

    const TINY_PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    let tmp = make_temp_dir("p1-g-cross-project-icon");
    let ws_a = scaffold_new_project_at(&tmp.0.join("proj_a"), "Project A", (1920, 1080))
        .expect("scaffold Project A");
    let ws_b = scaffold_new_project_at(&tmp.0.join("proj_b"), "Project B", (1920, 1080))
        .expect("scaffold Project B");

    let settings_b_path = ws_b.join("project").join("settings.hson");
    let settings_b_disk = ".{\r\n    icon: \"b_keep.png\", name: \"Project B\", // keep B\r\n}\r\n";
    std::fs::write(ws_b.join("project/b_keep.png"), TINY_PNG).expect("seed b_keep.png");
    std::fs::write(ws_b.join("project/b_new.png"), TINY_PNG).expect("seed b_new.png");
    std::fs::write(&settings_b_path, settings_b_disk).expect("seed Project B settings.hson");

    let project_a = EditorProject::load_directory(&ws_a);
    let root_a = project_a.root.clone();
    let session_id_a = project_a.session_id;

    let project_b = EditorProject::load_directory(&ws_b);
    let root_b = project_b.root.clone();
    let session_id_b = project_b.session_id;
    assert_ne!(root_a, root_b);
    assert_ne!(session_id_a, session_id_b);

    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        bevy::asset::AssetPlugin::default(),
        bevy::scene::ScenePlugin,
        EditorWidgetsPlugin,
        EditorPreferencesPlugin,
        AssetBrowserPlugin,
        ProjectSettingsPanelPlugin,
    ))
    .init_asset::<Font>()
    .insert_resource(PreferencesPersistence {
        save_to_disk: false,
    })
    .insert_resource(AppViewMode::Workbench)
    .insert_resource(project_a)
    .insert_resource(HubState::load())
    .init_resource::<ThemeManager>()
    .init_resource::<LanguageState>()
    .init_resource::<ButtonInput<KeyCode>>()
    .init_resource::<BlendSpace>()
    .init_resource::<RenderingSettings>()
    .add_message::<OpenFileDialogRequest>()
    .add_message::<FileDialogResult>()
    .add_message::<PreviewLaunchRequest>()
    .add_message::<RequestRedraw>();

    app.world_mut()
        .spawn_scene(project_settings_overlay_scene())
        .expect("spawn preferences scene");
    app.world_mut().write_message(OpenProjectSettingsRequest);
    app.update();

    // 1. Simulate Project A's async icon import being in flight when the user switches to Project B.
    let mut switched_b = project_b;
    switched_b.show_project_settings = true;
    switched_b.async_busy = true;
    app.world_mut().insert_resource(switched_b);

    queue_test_finished_icon_import_event(
        app.world_mut(),
        root_a,
        session_id_a,
        Some("a_icon.png".to_string()),
        "Imported a_icon.png",
    );
    app.update();
    app.update();

    // Project B MUST remain 100% untouched (clean, original icon, 0 Undo steps, disk unchanged)!
    {
        let proj_b = app.world().resource::<EditorProject>();
        assert!(!proj_b.async_busy, "stale finished event must clear async_busy");
        assert_eq!(proj_b.settings_icon.as_deref(), Some("b_keep.png"));
        assert_eq!(
            proj_b.read_hson_text(SETTINGS_DOC_PATH).unwrap(),
            settings_b_disk
        );
        assert!(
            proj_b
                .hson_document(SETTINGS_DOC_PATH)
                .is_none_or(|d| !d.dirty && d.undo_stack.is_empty()),
            "Project B settings.hson must neither be dirtied nor gain Undo entries from Project A's import!"
        );
        assert!(proj_b.recent_undo_targets.is_empty());
        assert_eq!(
            std::fs::read_to_string(&settings_b_path).unwrap(),
            settings_b_disk
        );
    }

    // 2. Also verify same `root_b` with a stale `session_id` (same folder reopened) is rejected!
    queue_test_finished_icon_import_event(
        app.world_mut(),
        root_b.clone(),
        session_id_b.wrapping_sub(1),
        Some("stale_session_icon.png".to_string()),
        "Imported stale_session_icon.png",
    );
    app.update();
    {
        let proj_b = app.world().resource::<EditorProject>();
        assert_eq!(proj_b.settings_icon.as_deref(), Some("b_keep.png"));
        assert_eq!(
            proj_b.read_hson_text(SETTINGS_DOC_PATH).unwrap(),
            settings_b_disk
        );
    }

    // 3. Positive control: an import originating from `(root_b, session_id_b)` DOES commit cleanly!
    queue_test_finished_icon_import_event(
        app.world_mut(),
        root_b,
        session_id_b,
        Some("b_new.png".to_string()),
        "Imported b_new.png",
    );
    app.update();
    {
        let proj_b = app.world().resource::<EditorProject>();
        assert_eq!(proj_b.settings_icon.as_deref(), Some("b_new.png"));
        assert_eq!(
            proj_b.read_hson_text(SETTINGS_DOC_PATH).unwrap(),
            ".{\r\n    icon: \"b_new.png\", name: \"Project B\", // keep B\r\n}\r\n"
        );
        let hdoc = proj_b.hson_document(SETTINGS_DOC_PATH).unwrap();
        assert!(hdoc.dirty);
        assert_eq!(hdoc.undo_stack.len(), 1);
    }
}

#[test]
fn p2_a_reload_reports_explicit_error_when_settings_hson_deleted_externally_and_preserves_working_copy()
{
    use hiraku_engine::{BlendSpace, RenderingSettings};
    use hiraku_petals::{PetalsScalarParts, ScalarValueChange};

    use crate::model::scaffold_new_project_at;
    use crate::ui::preferences::{EditorPreferencesPlugin, PreferencesPersistence};
    use crate::ui::toolbar::PreviewLaunchRequest;
    use crate::ui::widgets::EditorWidgetsPlugin;

    let tmp = make_temp_dir("p2-a-missing-file-reload");
    let ws_dir = scaffold_new_project_at(&tmp.0.join("missing_reload_proj"), "Missing Reload", (1920, 1080))
        .expect("scaffold test project");
    let settings_path = ws_dir.join("project").join("settings.hson");

    let project = EditorProject::load_directory(&ws_dir);

    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        bevy::asset::AssetPlugin::default(),
        bevy::scene::ScenePlugin,
        EditorWidgetsPlugin,
        EditorPreferencesPlugin,
        ProjectSettingsPanelPlugin,
    ))
    .init_asset::<Font>()
    .insert_resource(PreferencesPersistence {
        save_to_disk: false,
    })
    .insert_resource(AppViewMode::Workbench)
    .insert_resource(project)
    .insert_resource(HubState::load())
    .init_resource::<ThemeManager>()
    .init_resource::<LanguageState>()
    .init_resource::<ButtonInput<KeyCode>>()
    .init_resource::<BlendSpace>()
    .init_resource::<RenderingSettings>()
    .add_message::<PreviewLaunchRequest>()
    .add_message::<RequestRedraw>();

    app.world_mut()
        .spawn_scene(project_settings_overlay_scene())
        .expect("spawn preferences scene");
    app.world_mut().write_message(OpenProjectSettingsRequest);
    app.update();

    let inspector_root = app
        .world_mut()
        .query_filtered::<Entity, With<ProjectSettingsInspectorRoot>>()
        .single(app.world())
        .expect("mounted ProjectSettingsInspectorRoot");
    let footer = app
        .world_mut()
        .query_filtered::<Entity, With<ProjectSettingsFooter>>()
        .single(app.world())
        .expect("mounted ProjectSettingsFooter");

    let reload_btn = collect_descendants(app.world(), footer)
        .into_iter()
        .find(|&e| {
            app.world().get::<bevy::ui_widgets::Button>(e).is_some()
                && collect_descendants(app.world(), e).into_iter().any(|c| {
                    app.world()
                        .get::<LocalizedText>(c)
                        .is_some_and(|lt| lt.0 == "preferences.reload")
                })
        })
        .expect("Reload button");

    // Dirty the working copy in memory (`canvasSize.W` -> 2560).
    let canvas_addr = settings_root_address().child(PathSegment::Field("canvasSize".into()));
    let w_scalar = {
        let w = app.world();
        let canvas_row = find_mounted_form_row(w, inspector_root, &canvas_addr);
        collect_descendants(w, canvas_row)
            .into_iter()
            .find(|&e| w.get::<PetalsScalarParts>(e).is_some())
            .expect("canvasSize W scalar")
    };
    app.world_mut().trigger(ScalarValueChange {
        entity: w_scalar,
        value: 2560.0,
        formatted: "2560".into(),
        committed: true,
    });
    app.update();

    let dirty_working_copy = app
        .world()
        .resource::<EditorProject>()
        .read_hson_text(SETTINGS_DOC_PATH)
        .unwrap();
    assert!(
        app.world()
            .resource::<EditorProject>()
            .hson_document(SETTINGS_DOC_PATH)
            .unwrap()
            .dirty
    );

    // Delete `settings.hson` externally from disk and click "Reload".
    std::fs::remove_file(&settings_path).expect("delete settings.hson on disk");
    assert!(!settings_path.exists());

    app.world_mut().trigger(Activate { entity: reload_btn });
    app.update();

    {
        let panel = app.world().resource::<ProjectSettingsPanelState>();
        assert!(
            panel.status_is_error,
            "Reload on missing disk file must report status_is_error = true"
        );
        let msg = panel
            .status_message
            .as_deref()
            .expect("explicit missing-file error message");
        assert!(
            msg.contains("does not exist on disk"),
            "expected explicit missing-file error message, got: {msg}"
        );
    }
    {
        let proj = app.world().resource::<EditorProject>();
        let hdoc = proj.hson_document(SETTINGS_DOC_PATH).unwrap();
        assert!(
            hdoc.dirty,
            "missing disk file must NEVER falsely mark dirty working copy as saved!"
        );
        assert_eq!(
            proj.read_hson_text(SETTINGS_DOC_PATH).unwrap(),
            dirty_working_copy,
            "missing disk file must preserve the user's in-memory working copy intact"
        );
        assert_eq!(proj.canvas_size, (2560, 1080));
    }
}

#[test]
fn round3_reload_rejects_deleted_project_directory_and_cancel_scrub_validates_token_and_owner() {
    use hiraku_engine::{BlendSpace, RenderingSettings};
    use hiraku_petals::{PetalsScalarParts, ScalarEditCancelled, ScalarValueChange};

    use crate::model::scaffold_new_project_at;
    use crate::model::universal_inspector::InteractionToken;
    use crate::ui::preferences::{EditorPreferencesPlugin, PreferencesPersistence};
    use crate::ui::toolbar::PreviewLaunchRequest;
    use crate::ui::widgets::EditorWidgetsPlugin;

    let tmp = make_temp_dir("round3-deleted-root-and-cancel-scrub");
    let ws_dir = scaffold_new_project_at(
        &tmp.0.join("vanishing_proj"),
        "Vanishing Project",
        (1920, 1080),
    )
    .expect("scaffold test project");

    let project = EditorProject::load_directory(&ws_dir);

    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        bevy::asset::AssetPlugin::default(),
        bevy::scene::ScenePlugin,
        EditorWidgetsPlugin,
        EditorPreferencesPlugin,
        ProjectSettingsPanelPlugin,
    ))
    .init_asset::<Font>()
    .insert_resource(PreferencesPersistence {
        save_to_disk: false,
    })
    .insert_resource(AppViewMode::Workbench)
    .insert_resource(project)
    .insert_resource(HubState::load())
    .init_resource::<ThemeManager>()
    .init_resource::<LanguageState>()
    .init_resource::<ButtonInput<KeyCode>>()
    .init_resource::<BlendSpace>()
    .init_resource::<RenderingSettings>()
    .add_message::<PreviewLaunchRequest>()
    .add_message::<RequestRedraw>();

    app.world_mut()
        .spawn_scene(project_settings_overlay_scene())
        .expect("spawn preferences scene");
    app.world_mut().write_message(OpenProjectSettingsRequest);
    app.update();

    let inspector_root = app
        .world_mut()
        .query_filtered::<Entity, With<ProjectSettingsInspectorRoot>>()
        .single(app.world())
        .expect("mounted ProjectSettingsInspectorRoot");
    let footer = app
        .world_mut()
        .query_filtered::<Entity, With<ProjectSettingsFooter>>()
        .single(app.world())
        .expect("mounted ProjectSettingsFooter");
    let reload_btn = collect_descendants(app.world(), footer)
        .into_iter()
        .find(|&e| {
            app.world().get::<bevy::ui_widgets::Button>(e).is_some()
                && collect_descendants(app.world(), e).into_iter().any(|c| {
                    app.world()
                        .get::<LocalizedText>(c)
                        .is_some_and(|lt| lt.0 == "preferences.reload")
                })
        })
        .expect("Reload button");

    let name_addr = settings_root_address().child(PathSegment::Field("name".into()));
    let canvas_addr = settings_root_address().child(PathSegment::Field("canvasSize".into()));

    // -----------------------------------------------------------------------
    // Part 1: Verify `CancelScrub` rejects stale/forged tokens and non-owner
    // tokens from another row while keeping a live scrub active!
    // -----------------------------------------------------------------------
    let (w_scalar, canvas_binding, name_binding) = {
        let w = app.world();
        let canvas_row = find_mounted_form_row(w, inspector_root, &canvas_addr);
        let name_row = find_mounted_form_row(w, inspector_root, &name_addr);
        let w_sc = collect_descendants(w, canvas_row)
            .into_iter()
            .find(|&e| w.get::<PetalsScalarParts>(e).is_some())
            .expect("canvasSize W scalar");
        let cb = w
            .get::<UniversalControlBinding>(w_sc)
            .expect("W scalar binding")
            .clone();
        let nb = w
            .get::<UniversalControlBinding>(name_row)
            .expect("name row binding")
            .clone();
        (w_sc, cb, nb)
    };

    // Start an active scrub on `canvasSize.W` (`1920 -> 3440`, uncommitted).
    app.world_mut().trigger(ScalarValueChange {
        entity: w_scalar,
        value: 3440.0,
        formatted: "3440".into(),
        committed: false,
    });
    app.world_mut().flush();
    assert_eq!(
        app.world().resource::<EditorProject>().canvas_size,
        (3440, 1080)
    );
    assert!(
        app.world()
            .resource::<EditorProject>()
            .has_active_transaction_for_doc(SETTINGS_DOC_PATH)
    );

    // 1a. Default/invalid token -> MUST NOT cancel the active scrub!
    app.world_mut().trigger(UniversalPropertyEdited {
        entity: inspector_root,
        source_control: w_scalar,
        address: canvas_addr.clone(),
        schema: canvas_binding.schema.clone(),
        action: UniversalPropertyAction::CancelScrub,
        anchor: canvas_binding.anchor.clone(),
        token: InteractionToken::default(),
        committed: false,
    });
    app.world_mut().flush();
    assert_eq!(
        app.world().resource::<EditorProject>().canvas_size,
        (3440, 1080),
        "CancelScrub with invalid/default token must be rejected"
    );

    // 1b. Stale `form_generation` token -> MUST NOT cancel the active scrub!
    let mut stale_gen_token = canvas_binding.token;
    stale_gen_token.form_generation = stale_gen_token.form_generation.wrapping_add(99);
    app.world_mut().trigger(UniversalPropertyEdited {
        entity: inspector_root,
        source_control: w_scalar,
        address: canvas_addr.clone(),
        schema: canvas_binding.schema.clone(),
        action: UniversalPropertyAction::CancelScrub,
        anchor: canvas_binding.anchor.clone(),
        token: stale_gen_token,
        committed: false,
    });
    app.world_mut().flush();
    assert_eq!(
        app.world().resource::<EditorProject>().canvas_size,
        (3440, 1080),
        "CancelScrub from stale form_generation must be rejected"
    );

    // 1c. Valid same-generation token belonging to a DIFFERENT row (`name`) -> MUST NOT cancel!
    app.world_mut().trigger(UniversalPropertyEdited {
        entity: inspector_root,
        source_control: w_scalar,
        address: name_binding.address.clone(),
        schema: name_binding.schema.clone(),
        action: UniversalPropertyAction::CancelScrub,
        anchor: name_binding.anchor.clone(),
        token: name_binding.token,
        committed: false,
    });
    app.world_mut().flush();
    assert_eq!(
        app.world().resource::<EditorProject>().canvas_size,
        (3440, 1080),
        "CancelScrub from non-owner row token must not cancel canvasSize's active scrub"
    );
    assert!(
        app.world()
            .resource::<EditorProject>()
            .has_active_transaction_for_doc(SETTINGS_DOC_PATH)
    );

    // 1d. Owner control's legitimate `ScalarEditCancelled` DOES cancel the scrub cleanly!
    app.world_mut().trigger(ScalarEditCancelled {
        entity: w_scalar,
        restored_text: "1920".into(),
    });
    app.update();
    assert_eq!(
        app.world().resource::<EditorProject>().canvas_size,
        (1920, 1080)
    );
    assert!(
        !app.world()
            .resource::<EditorProject>()
            .has_active_transaction_for_doc(SETTINGS_DOC_PATH)
    );

    // -----------------------------------------------------------------------
    // Part 2 (§4.2 P2-A / §4.3 P2): Commit an unsaved edit (`2560`), remove the
    // ENTIRE project workspace directory externally, and click "Reload"!
    // -----------------------------------------------------------------------
    let w_scalar = {
        let w = app.world();
        let canvas_row = find_mounted_form_row(w, inspector_root, &canvas_addr);
        collect_descendants(w, canvas_row)
            .into_iter()
            .find(|&e| w.get::<PetalsScalarParts>(e).is_some())
            .expect("canvasSize W scalar after cancel")
    };
    app.world_mut().trigger(ScalarValueChange {
        entity: w_scalar,
        value: 2560.0,
        formatted: "2560".into(),
        committed: true,
    });
    app.update();

    let dirty_working_copy = app
        .world()
        .resource::<EditorProject>()
        .read_hson_text(SETTINGS_DOC_PATH)
        .unwrap();
    assert!(
        app.world()
            .resource::<EditorProject>()
            .hson_document(SETTINGS_DOC_PATH)
            .unwrap()
            .dirty
    );

    // Delete the entire workspace & `project/` directory externally!
    std::fs::remove_dir_all(&ws_dir).expect("remove entire temp project directory");
    assert!(!ws_dir.exists());
    assert!(!app.world().resource::<EditorProject>().root.is_dir());

    app.world_mut().trigger(Activate { entity: reload_btn });
    app.update();

    {
        let panel = app.world().resource::<ProjectSettingsPanelState>();
        assert!(
            panel.status_is_error,
            "Reload when entire project directory was deleted must set status_is_error = true"
        );
        let msg = panel
            .status_message
            .as_deref()
            .expect("explicit missing project directory error message");
        assert!(
            msg.contains("project directory") && msg.contains("does not exist"),
            "expected explicit missing-project-directory message, got: {msg}"
        );
    }
    {
        let proj = app.world().resource::<EditorProject>();
        let hdoc = proj.hson_document(SETTINGS_DOC_PATH).unwrap();
        assert!(
            hdoc.dirty,
            "deleted project directory must NEVER classify as virtual project or mark working copy saved!"
        );
        assert_eq!(
            proj.read_hson_text(SETTINGS_DOC_PATH).unwrap(),
            dirty_working_copy,
            "deleted project directory must leave dirty in-memory working copy 100% intact"
        );
        assert_eq!(proj.canvas_size, (2560, 1080));
    }
}
