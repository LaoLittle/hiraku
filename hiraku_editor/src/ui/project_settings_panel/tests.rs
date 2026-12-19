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
    use crate::ui::start_screen::SettingsThemeChip;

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

    // All 3 visual theme thumbnail cards (Dark, Bright, FollowSystem) must be spawned
    // with ThemeLockedColor preview swatches and Bright-theme active typography.
    let world = app.world_mut();
    let chips: Vec<ThemePreference> = world
        .query::<&SettingsThemeChip>()
        .iter(world)
        .map(|c| c.0)
        .collect();
    assert_eq!(
        chips,
        vec![
            ThemePreference::Dark,
            ThemePreference::Bright,
            ThemePreference::FollowSystem,
        ],
        "Preferences -> Editor must render all three theme thumbnail cards"
    );
    let locked_count = world.query::<&ThemeLockedColor>().iter(world).count();
    assert!(
        locked_count >= 20,
        "Theme thumbnail preview panes must tag fixed swatches with ThemeLockedColor"
    );
    // Active sidebar item text must use Bright palette primary ink (dark), not Dark white ink.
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
