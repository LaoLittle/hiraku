use super::*;
use crate::theme::ThemeLockedColor;
use super::new_project_modal::{next_available_project_name, preview_slug};
use super::state::{
    HubNewProjectModal, HubProjectsScrollArea, HubSettingsContainer, HubSettingsView,
};
use crate::ui::preferences::{
    EditorPreferencesPlugin, EditorSetting, PreferencesPersistence,
};
use crate::ui::widgets::{EditorWidgetsPlugin, PropertyBinding, ScrollContainer};

fn setup_hub_test_app() -> App {
    let mut app = App::new();
    let mut hub = HubState::load();
    hub.config = HubConfig::default();
    app.add_plugins((
        TaskPoolPlugin::default(),
        bevy::asset::AssetPlugin::default(),
        bevy::scene::ScenePlugin,
        EditorWidgetsPlugin,
        EditorPreferencesPlugin,
        StartScreenPlugin,
    ))
    .init_asset::<Font>()
    .init_asset::<Image>()
    .insert_resource(PreferencesPersistence {
        save_to_disk: false,
    })
    .insert_resource(AppViewMode::Hub)
    .insert_resource(hub)
    .insert_resource(EditorProject::load_embedded_demo())
    .init_resource::<EditorLayoutState>()
    .init_resource::<ViewportPlaybackState>()
    .init_resource::<FileDialogState>()
    .init_resource::<LanguageState>()
    .init_resource::<ThemeManager>()
    .init_resource::<ButtonInput<KeyCode>>()
    .add_message::<FileDialogResult>()
    .add_message::<OpenFileDialogRequest>()
    .add_message::<RuntimeControl>()
    .add_message::<RequestRedraw>();

    app.world_mut()
        .spawn_scene(start_screen_scene())
        .expect("spawn start screen scene");
    app.world_mut().flush();
    app.update();
    app
}

#[test]
fn next_available_project_name_avoids_existing_folder_collisions() {
    let tmp = std::env::temp_dir().join(format!(
        "hiraku_start_screen_test_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    assert_eq!(
        next_available_project_name(&tmp, "My Visual Novel"),
        "My Visual Novel"
    );
    std::fs::create_dir_all(tmp.join("My_Visual_Novel")).unwrap();
    assert_eq!(
        next_available_project_name(&tmp, "My Visual Novel"),
        "My Visual Novel 2"
    );
    std::fs::create_dir_all(tmp.join("My_Visual_Novel_2")).unwrap();
    assert_eq!(
        next_available_project_name(&tmp, "My Visual Novel"),
        "My Visual Novel 3"
    );
    assert_eq!(preview_slug("星光物语 01"), "星光物语_01");

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn canvas_size_presets_cover_720p_1080p_2160p_and_custom_validation() {
    assert_eq!(CanvasSizePreset::P720.dimensions(), Some((1280, 720)));
    assert_eq!(CanvasSizePreset::P1080.dimensions(), Some((1920, 1080)));
    assert_eq!(CanvasSizePreset::P2160.dimensions(), Some((3840, 2160)));
    assert_eq!(CanvasSizePreset::Custom.dimensions(), None);

    assert_eq!(
        CanvasSizePreset::from_dimensions((1280, 720)),
        CanvasSizePreset::P720
    );
    assert_eq!(
        CanvasSizePreset::from_dimensions((1920, 1080)),
        CanvasSizePreset::P1080
    );
    assert_eq!(
        CanvasSizePreset::from_dimensions((3840, 2160)),
        CanvasSizePreset::P2160
    );
    assert_eq!(
        CanvasSizePreset::from_dimensions((1600, 900)),
        CanvasSizePreset::Custom
    );

    assert_eq!(validate_canvas_dimensions("1600", "900"), Ok((1600, 900)));
    assert!(validate_canvas_dimensions("100", "900").is_err());
    assert!(validate_canvas_dimensions("abc", "900").is_err());
}

#[test]
fn theme_thumbnail_picker_spawns_all_three_cards_with_locked_preview_swatches() {
    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        bevy::asset::AssetPlugin::default(),
        bevy::scene::ScenePlugin,
    ))
    .init_asset::<Font>();

    let bright = EditorPalette::bright();
    let parent = app.world_mut().spawn(Node::default()).id();
    {
        let mut commands = app.world_mut().commands();
        spawn_theme_thumbnail_picker(
            &mut commands,
            parent,
            ThemePreference::FollowSystem,
            &bright,
        );
    }
    app.world_mut().flush();

    let mut q_chips = app
        .world_mut()
        .query::<(&SettingsThemeChip, &BackgroundColor, &BorderColor)>();
    let chips: Vec<(ThemePreference, Color, Color)> = q_chips
        .iter(app.world())
        .map(|(c, bg, b)| (c.0, bg.0, b.top))
        .collect();
    assert_eq!(chips.len(), 3, "Expected Dark, Bright, and FollowSystem cards");
    for (pref, bg, border) in chips {
        if pref == ThemePreference::FollowSystem {
            assert_eq!(bg, bright.row_selected_bg);
            assert_eq!(border, bright.row_selected_border);
        } else {
            assert_eq!(bg, bright.tab_inactive_bg);
            assert_eq!(border, bright.panel_border);
        }
    }

    let mut q_locked = app
        .world_mut()
        .query_filtered::<Entity, With<ThemeLockedColor>>();
    assert!(
        q_locked.iter(app.world()).count() >= 20,
        "Miniature Dark/Bright preview swatches must be ThemeLockedColor"
    );
}

#[test]
fn new_project_modal_closes_via_dialog_close_requested_and_escape() {
    let mut app = setup_hub_test_app();

    // Native ScrollArea is mounted on both Hub scroll containers (never paired with ScrollContainer).
    {
        let world = app.world_mut();
        let projects_scroll = world
            .query_filtered::<Entity, With<HubProjectsScrollArea>>()
            .single(world)
            .unwrap();
        assert!(world.get::<ScrollArea>(projects_scroll).is_some());
        assert!(world.get::<ScrollContainer>(projects_scroll).is_none());

        let settings_scroll = world
            .query_filtered::<Entity, With<HubSettingsView>>()
            .single(world)
            .unwrap();
        assert!(world.get::<ScrollArea>(settings_scroll).is_some());
        assert!(world.get::<ScrollContainer>(settings_scroll).is_none());
    }

    // Open New Project modal and verify DialogShell drives Node::display + segmented preset chips work.
    app.world_mut().resource_mut::<HubState>().open_new_modal();
    app.update();

    let modal = {
        let world = app.world_mut();
        let (entity, shell, node) = world
            .query_filtered::<(Entity, &DialogShell, &Node), With<HubNewProjectModal>>()
            .single(world)
            .unwrap();
        assert!(shell.open);
        assert_eq!(node.display, Display::Flex);
        entity
    };

    // Clicking a resolution SegmentChip updates HubState through SegmentSelected.
    {
        let world = app.world_mut();
        let p2160 = world
            .query::<(Entity, &SegmentChip)>()
            .iter(world)
            .find(|(_, chip)| chip.id == CanvasSizePreset::P2160.id())
            .map(|(e, _)| e)
            .expect("New Project modal must mount 2160p SegmentChip");
        world.trigger(Activate { entity: p2160 });
        world.flush();
    }
    assert_eq!(
        app.world().resource::<HubState>().new_canvas_preset,
        CanvasSizePreset::P2160
    );
    assert_eq!(app.world().resource::<HubState>().new_canvas, (3840, 2160));

    // Escape closes the modal through OverlayStack -> escape_dialogs -> DialogCloseRequested.
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::Escape);
    app.update();
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .clear();

    assert!(!app.world().resource::<HubState>().new_modal_open);
    assert!(!app.world().get::<DialogShell>(modal).unwrap().open);
    assert_eq!(
        app.world().get::<Node>(modal).unwrap().display,
        Display::None
    );

    // Direct DialogCloseRequested (CloseButton / Cancel path) also closes and hides the modal.
    app.world_mut().resource_mut::<HubState>().open_new_modal();
    app.update();
    assert_eq!(
        app.world().get::<Node>(modal).unwrap().display,
        Display::Flex
    );

    app.world_mut().trigger(DialogCloseRequested {
        entity: modal,
        reason: DialogCloseReason::CloseButton,
    });
    app.update();

    assert!(!app.world().resource::<HubState>().new_modal_open);
    assert_eq!(
        app.world().get::<Node>(modal).unwrap().display,
        Display::None
    );
}

#[test]
fn hub_settings_mounts_shared_preferences_cards_and_syncs_hub_state() {
    let mut app = setup_hub_test_app();
    {
        let mut hub = app.world_mut().resource_mut::<HubState>();
        hub.tab = HubTab::Settings;
        hub.bump();
    }
    app.update();

    let settings_root = {
        let world = app.world_mut();
        world
            .query_filtered::<Entity, With<HubSettingsContainer>>()
            .single(world)
            .unwrap()
    };
    assert!(
        app.world()
            .get::<Children>(settings_root)
            .is_some_and(|c| !c.is_empty())
    );

    // Shared theme picker mounts 3 SegmentChips (Dark, Bright, FollowSystem).
    let bright_chip = {
        let world = app.world_mut();
        let theme_chips: Vec<(Entity, ThemePreference)> = world
            .query::<(Entity, &SettingsThemeChip, &SegmentChip)>()
            .iter(world)
            .map(|(e, t, _)| (e, t.0))
            .collect();
        assert_eq!(theme_chips.len(), 3);
        theme_chips
            .into_iter()
            .find(|(_, pref)| *pref == ThemePreference::Bright)
            .unwrap()
            .0
    };

    // Shared editor settings mount the 7 PropertyBinding<EditorSetting> toggle switches.
    let call_wires_toggle = {
        let world = app.world_mut();
        let toggles: Vec<(Entity, EditorSetting)> = world
            .query_filtered::<(Entity, &PropertyBinding<EditorSetting>), With<bevy::ui_widgets::Checkbox>>()
            .iter(world)
            .map(|(e, b)| (e, b.key))
            .collect();
        assert_eq!(toggles.len(), 7);
        toggles
            .into_iter()
            .find(|(_, k)| *k == EditorSetting::CallWires)
            .unwrap()
            .0
    };

    // Activating the Bright theme chip syncs ThemeManager and HubState.
    app.world_mut().trigger(Activate {
        entity: bright_chip,
    });
    app.world_mut().flush();
    assert_eq!(
        app.world().resource::<ThemeManager>().preference,
        ThemePreference::Bright
    );
    assert_eq!(
        app.world().resource::<HubState>().config.theme,
        ThemePreference::Bright
    );

    // Activating a PropertyBinding<EditorSetting> toggle syncs HubState (without tearing down cards).
    let before = app.world().resource::<HubState>().config.show_call_wires;
    app.world_mut().trigger(Activate {
        entity: call_wires_toggle,
    });
    app.world_mut().flush();
    app.update();
    assert_eq!(
        app.world().resource::<HubState>().config.show_call_wires,
        !before
    );
}
