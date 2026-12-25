use super::state::{
    PreferencesSidebar, ProjectSettingsBody, ProjectSettingsFooter, ProjectSettingsScrollArea,
    ProjectSettingsStatusText, ProjectSettingsTabsBar,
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

#[test]
fn project_general_tab_mounts_blend_space_chips_updates_observer_state_and_persists_hson() {
    use std::path::PathBuf;

    use hiraku_engine::BlendSpace;

    use crate::model::scaffold_new_project_at;
    use crate::ui::preferences::{EditorPreferencesPlugin, PreferencesPersistence};
    use crate::ui::toolbar::PreviewLaunchRequest;
    use crate::ui::widgets::{EditorWidgetsPlugin, SegmentChip};

    struct TempDirGuard(PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    let tmp = TempDirGuard(std::env::temp_dir().join(format!(
        "hiraku-editor-blend-space-panel-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    )));
    let ws_dir = scaffold_new_project_at(&tmp.0.join("sample_proj"), "Sample Blend", (1920, 1080))
        .expect("scaffold test project");
    let project = EditorProject::load_directory(&ws_dir);
    let settings_path = project.root.join("settings.hson");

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
    .add_message::<PreviewLaunchRequest>()
    .add_message::<RequestRedraw>();

    app.world_mut()
        .spawn_scene(project_settings_overlay_scene())
        .expect("spawn preferences scene");

    // Open Preferences on Project -> General tab.
    app.world_mut().write_message(OpenProjectSettingsRequest);
    app.update();

    assert_eq!(
        app.world()
            .resource::<ProjectSettingsPanelState>()
            .doc
            .blend_space,
        BlendSpace::Linear
    );

    // Find the `srgb` and `linear` SegmentChip entities mounted under General -> Rendering.
    let srgb_chip = app
        .world_mut()
        .query::<(Entity, &SegmentChip)>()
        .iter(app.world())
        .find(|(_, chip)| chip.id == "srgb")
        .map(|(e, _)| e)
        .expect("Project -> General tab must mount `srgb` Blend Space chip");
    let linear_chip_exists = app
        .world_mut()
        .query::<&SegmentChip>()
        .iter(app.world())
        .any(|chip| chip.id == "linear");
    assert!(
        linear_chip_exists,
        "Project -> General tab must mount `linear` Blend Space chip"
    );

    // Activate `srgb` chip -> observer updates `state.doc.blend_space` to `BlendSpace::Srgb`.
    app.world_mut().trigger(Activate { entity: srgb_chip });
    app.update();
    assert_eq!(
        app.world()
            .resource::<ProjectSettingsPanelState>()
            .doc
            .blend_space,
        BlendSpace::Srgb
    );

    // Press Cmd+S inside Project Settings -> writes `blendSpace: .srgb,` to disk, syncs Host
    // `Res<BlendSpace>`, and queues a pause-preserving `PreviewLaunchRequest`!
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::SuperLeft);
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::KeyS);
    app.update();
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .reset_all();

    let saved_srgb = std::fs::read_to_string(&settings_path).expect("read saved settings.hson");
    assert!(
        saved_srgb.contains("    blendSpace: .srgb,\n"),
        "expected `blendSpace: .srgb,` in saved settings.hson:\n{saved_srgb}"
    );
    assert_eq!(*app.world().resource::<BlendSpace>(), BlendSpace::Srgb);
    let launches: Vec<PreviewLaunchRequest> = app
        .world_mut()
        .resource_mut::<Messages<PreviewLaunchRequest>>()
        .drain()
        .collect();
    assert_eq!(launches.len(), 1);
    assert!(launches[0].preserve_pause);

    // Switch back to `linear` chip and save -> `blendSpace` is omitted from `settings.hson`
    // and Host `Res<BlendSpace>` returns to `BlendSpace::Linear`.
    let linear_chip = app
        .world_mut()
        .query::<(Entity, &SegmentChip)>()
        .iter(app.world())
        .find(|(_, chip)| chip.id == "linear")
        .map(|(e, _)| e)
        .expect("rebuilt General tab must mount `linear` Blend Space chip");
    app.world_mut().trigger(Activate {
        entity: linear_chip,
    });
    app.update();
    assert_eq!(
        app.world()
            .resource::<ProjectSettingsPanelState>()
            .doc
            .blend_space,
        BlendSpace::Linear
    );

    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::SuperLeft);
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::KeyS);
    app.update();

    let saved_linear = std::fs::read_to_string(&settings_path).expect("read re-saved settings.hson");
    assert!(
        !saved_linear.contains("blendSpace"),
        "default Linear must omit `blendSpace` on save:\n{saved_linear}"
    );
    assert_eq!(*app.world().resource::<BlendSpace>(), BlendSpace::Linear);
}
