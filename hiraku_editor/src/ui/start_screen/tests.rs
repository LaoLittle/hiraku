use super::*;
use super::new_project_modal::{next_available_project_name, preview_slug};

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
            assert_eq!(bg, bright.graph_port_bg);
            assert_eq!(border, bright.panel_border);
        }
    }

    let mut q_locked = app
        .world_mut()
        .query_filtered::<Entity, With<ThemeLockedColor>>();
    assert!(
        q_locked.iter(app.world()).count() >= 30,
        "Miniature Dark/Bright preview swatches and active check badge must be ThemeLockedColor"
    );
}
