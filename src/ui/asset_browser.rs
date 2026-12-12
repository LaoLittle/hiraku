//! Floating, draggable Asset Browser & Importer panel built with Bevy 0.20 `bsn!`,
//! official `bevy_feathers` controls, Lucide icons, and native `rfd` file pickers.
//!
//! Displays categorized project assets (Characters, Textures, Music, SFX, Fonts),
//! supports importing raw images/audio/fonts and `.texture.hson`/`.char.hson`/`.music.hson`/`.sfx.hson`/`.font.hson`
//! bundles via `crate::model::asset_import`, and emits `PreviewRequest` when clicking a Character
//! or Texture row to open the Character & Asset Previewer.

use std::path::PathBuf;

use bevy::{
    feathers::{
        constants::{fonts, size},
        controls::{
            ButtonVariant, FeathersButton, FeathersTextInput, FeathersTextInputContainer,
            FeathersToolButton,
        },
        display::caption,
        font_styles::InheritableFont,
    },
    input::mouse::{MouseMotion, MouseScrollUnit, MouseWheel},
    input_focus::InputFocus,
    picking::{cursor::EntityCursor, hover::HoverMap},
    prelude::*,
    text::{EditableText, FontSourceTemplate, TextEditChange},
    ui_widgets::Activate,
    window::{PrimaryWindow, RequestRedraw, SystemCursorIcon},
};

use crate::icons::{self, Icon};
use crate::layout::Tooltip;
use crate::model::{
    EditorProject,
    asset_import::{
        AudioCategory, AudioImportOptions, TextureCategory, TextureImportOptions, import_audio,
        import_character_bundle, import_font, import_texture, refresh_project_after_import,
    },
};
use crate::theme::colors;
use crate::ui::character_preview::PreviewRequest;

const BROWSER_WINDOW_W: f32 = 580.0;
const BROWSER_WINDOW_H: f32 = 500.0;
const MAX_VISIBLE_ROWS: usize = 250;

/// Requests toggling or opening the floating Asset Browser panel.
#[derive(Message, Clone, Copy, Debug, Default)]
pub struct AssetBrowserToggle;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum AssetTab {
    #[default]
    Characters,
    Textures,
    Music,
    Sfx,
    Fonts,
}

impl AssetTab {
    const ALL: [Self; 5] = [
        Self::Characters,
        Self::Textures,
        Self::Music,
        Self::Sfx,
        Self::Fonts,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Characters => "Characters",
            Self::Textures => "Textures",
            Self::Music => "Music",
            Self::Sfx => "SFX",
            Self::Fonts => "Fonts",
        }
    }
}

#[derive(Resource)]
struct AssetBrowserState {
    open: bool,
    active_tab: AssetTab,
    filter: String,
    show_character_atlas_parts: bool,
    status_message: String,
    status_is_error: bool,
    dragging: bool,
    position: Option<Vec2>,
    dirty: bool,
    last_project_revision: u64,
}

impl Default for AssetBrowserState {
    fn default() -> Self {
        Self {
            open: false,
            active_tab: AssetTab::Characters,
            filter: String::new(),
            show_character_atlas_parts: false,
            status_message: "Click a Character or Texture to preview, or use Import buttons above."
                .to_string(),
            status_is_error: false,
            dragging: false,
            position: None,
            dirty: true,
            last_project_revision: u64::MAX,
        }
    }
}

#[derive(Component, Default, Clone, Copy)]
pub struct FloatingAssetBrowserWindow;

#[derive(Component, Default, Clone, Copy)]
struct AssetBrowserHeader;

#[derive(Component, Default, Clone, Copy)]
struct AssetBrowserCountBadge;

#[derive(Component, Default, Clone, Copy)]
struct AssetBrowserFilterInput;

#[derive(Component, Default, Clone, Copy)]
struct AssetBrowserTabsBar;

#[derive(Component, Default, Clone, Copy)]
struct AssetBrowserScrollArea;

#[derive(Component, Default, Clone, Copy)]
struct AssetBrowserListBody;

#[derive(Component, Default, Clone, Copy)]
struct AssetBrowserStatusLabel;

#[derive(Component, Clone, Copy)]
struct AssetTabButton(AssetTab);

#[derive(Component, Clone)]
enum AssetPreviewAction {
    Character(String),
    Texture(String),
}

pub struct AssetBrowserPlugin;

impl Plugin for AssetBrowserPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<AssetBrowserToggle>()
            .init_resource::<AssetBrowserState>()
            .add_systems(
                Update,
                (
                    handle_asset_browser_toggle,
                    handle_asset_browser_shortcuts,
                    handle_asset_browser_drag_and_scroll,
                    sync_asset_browser_ui,
                ),
            );
    }
}

pub fn asset_browser_overlay_scene() -> impl Scene {
    bsn! {
        Node {
            position_type: PositionType::Absolute,
            left: px(28),
            top: px(52),
            width: px(BROWSER_WINDOW_W),
            height: px(BROWSER_WINDOW_H),
            display: Display::None,
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::Stretch,
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(8)),
            overflow: Overflow::clip(),
        }
        ZIndex(82)
        FloatingAssetBrowserWindow
        BackgroundColor({colors::PANEL_BG.with_alpha(0.98)})
        BorderColor::all(colors::ROW_SELECTED_BORDER.with_alpha(0.65))
        Pickable::default()
        on(on_browser_absorb_press)
        Children [
            // Draggable header bar
            Node {
                width: percent(100),
                height: px(34),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                padding: UiRect::horizontal(px(10)),
                column_gap: px(8),
                border: UiRect::bottom(px(1)),
            }
            AssetBrowserHeader
            BackgroundColor({colors::PANEL_HEADER_BG})
            BorderColor::all(colors::PANEL_BORDER)
            EntityCursor::System(SystemCursorIcon::Grab)
            on(on_header_press)
            Children [
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(7),
                }
                Children [
                    @{icons::icon(Icon::FolderTree, 14.0, colors::GRAPH_NODE_SELECTED_BORDER)}
                    --
                    Text("Asset Browser")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: size::MEDIUM_FONT,
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                    --
                    Node {
                        padding: UiRect::axes(px(6), px(1)),
                        border_radius: BorderRadius::all(px(10)),
                    }
                    BackgroundColor({colors::GRAPH_PORT_BG})
                    Pickable::IGNORE
                    Children [
                        Text("0")
                        AssetBrowserCountBadge
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(10.5),
                        }
                        TextColor({colors::TEXT_MUTED})
                        Pickable::IGNORE
                    ]
                ]
                --
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                }
                Children [
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::RefreshCw, 13.0)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Refresh Asset Catalog")
                    on(on_refresh_assets_clicked)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::X, 13.5)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Close (Esc)")
                    on(on_close_browser_clicked)
                ]
            ]
            --
            // Import action toolbar
            Node {
                width: percent(100),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                align_items: AlignItems::Center,
                padding: UiRect::axes(px(10), px(7)),
                column_gap: px(6),
                row_gap: px(6),
                border: UiRect::bottom(px(1)),
            }
            BackgroundColor({colors::TOOLBAR_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                @FeathersButton {
                    @caption: bsn_list! {
                        @{icons::button_icon(Icon::Image, 12.5)}
                        --
                        Node { margin: UiRect::left(px(4)) }
                        @caption("Texture")
                    },
                    @variant: ButtonVariant::Normal,
                }
                Tooltip("Import .texture.hson or raw PNG/JPG/WebP image")
                on(on_import_texture_clicked)
                --
                @FeathersButton {
                    @caption: bsn_list! {
                        @{icons::button_icon(Icon::User, 12.5)}
                        --
                        Node { margin: UiRect::left(px(4)) }
                        @caption("Character")
                    },
                    @variant: ButtonVariant::Primary,
                }
                Tooltip("Import .char.hson bundle + referenced part textures")
                on(on_import_character_clicked)
                --
                @FeathersButton {
                    @caption: bsn_list! {
                        @{icons::button_icon(Icon::Music, 12.5)}
                        --
                        Node { margin: UiRect::left(px(4)) }
                        @caption("BGM")
                    },
                    @variant: ButtonVariant::Normal,
                }
                Tooltip("Import .music.hson or raw BGM audio file")
                on(on_import_music_clicked)
                --
                @FeathersButton {
                    @caption: bsn_list! {
                        @{icons::button_icon(Icon::Sparkles, 12.5)}
                        --
                        Node { margin: UiRect::left(px(4)) }
                        @caption("SFX")
                    },
                    @variant: ButtonVariant::Normal,
                }
                Tooltip("Import .sfx.hson or raw sound effect audio file")
                on(on_import_sfx_clicked)
                --
                @FeathersButton {
                    @caption: bsn_list! {
                        @{icons::button_icon(Icon::FileText, 12.5)}
                        --
                        Node { margin: UiRect::left(px(4)) }
                        @caption("Font")
                    },
                    @variant: ButtonVariant::Normal,
                }
                Tooltip("Import .font.hson or .ttf/.otf font into project/fonts/")
                on(on_import_font_clicked)
            ]
            --
            // Category tabs + filter bar
            Node {
                width: percent(100),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                padding: UiRect::axes(px(10), px(6)),
                column_gap: px(8),
                border: UiRect::bottom(px(1)),
            }
            BackgroundColor({colors::PANEL_HEADER_BG.with_alpha(0.75)})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                }
                AssetBrowserTabsBar
                --
                @FeathersTextInputContainer
                Node {
                    width: px(155),
                    height: px(24),
                    flex_grow: 0.0,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                }
                Children [
                    @{icons::icon(Icon::Search, 11.5, colors::TEXT_MUTED)}
                    --
                    @FeathersTextInput
                    AssetBrowserFilterInput
                    InheritableFont {
                        font: fonts::REGULAR,
                        font_size: size::COMPACT_FONT,
                    }
                    on(on_filter_changed)
                ]
            ]
            --
            // Scrollable asset rows
            Node {
                width: percent(100),
                flex_grow: 1.0,
                flex_basis: px(0),
                min_height: px(0),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                overflow: Overflow {
                    x: OverflowAxis::Clip,
                    y: OverflowAxis::Scroll,
                },
                padding: UiRect::all(px(8)),
            }
            AssetBrowserScrollArea
            ScrollPosition::default()
            Pickable::default()
            Children [
                Node {
                    width: percent(100),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(4),
                }
                AssetBrowserListBody
            ]
            --
            // Status footer
            Node {
                width: percent(100),
                height: px(28),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                padding: UiRect::horizontal(px(10)),
                border: UiRect::top(px(1)),
                overflow: Overflow::clip(),
            }
            BackgroundColor({colors::TOOLBAR_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Text("")
                AssetBrowserStatusLabel
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(11.0),
                }
                TextColor({colors::TEXT_MUTED})
            ]
        ]
    }
}

fn on_browser_absorb_press(mut press: On<PointerPress>) {
    press.propagate(false);
}

fn on_header_press(mut press: On<PointerPress>, mut state: ResMut<AssetBrowserState>) {
    press.propagate(false);
    if press.button != PointerButton::Primary {
        return;
    }
    state.dragging = true;
}

fn on_close_browser_clicked(_: On<Activate>, mut state: ResMut<AssetBrowserState>) {
    state.open = false;
    state.dirty = true;
}

fn on_refresh_assets_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<AssetBrowserState>,
) {
    project.refresh_assets();
    project.run_diagnostics();
    project.bump();
    state.status_message = format!(
        "Refreshed catalog: {} characters, {} textures, {} bgm, {} sfx, {} fonts",
        project.assets.engine_catalog.characters.len(),
        project.assets.engine_catalog.textures.len(),
        project.assets.engine_catalog.music.len(),
        project.assets.engine_catalog.sfx.len(),
        project.assets.fonts.len(),
    );
    state.status_is_error = false;
    state.dirty = true;
}

fn on_filter_changed(
    _: On<TextEditChange>,
    q_input: Single<&EditableText, With<AssetBrowserFilterInput>>,
    mut state: ResMut<AssetBrowserState>,
) {
    let next = q_input.value().to_string();
    if state.filter != next {
        state.filter = next;
        state.dirty = true;
    }
}

fn on_tab_clicked(
    mut press: On<PointerPress>,
    tabs: Query<&AssetTabButton>,
    mut state: ResMut<AssetBrowserState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(&AssetTabButton(tab)) = tabs.get(press.event_target()) {
        if state.active_tab != tab {
            state.active_tab = tab;
            state.dirty = true;
        }
        press.propagate(false);
    }
}

fn on_toggle_atlas_parts_clicked(_: On<Activate>, mut state: ResMut<AssetBrowserState>) {
    state.show_character_atlas_parts = !state.show_character_atlas_parts;
    state.dirty = true;
}

fn on_asset_row_pressed(
    mut press: On<PointerPress>,
    actions: Query<&AssetPreviewAction>,
    mut preview: MessageWriter<PreviewRequest>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(action) = actions.get(press.event_target()) {
        match action {
            AssetPreviewAction::Character(id) => {
                preview.write(PreviewRequest::Character {
                    character_id: id.clone(),
                    poses: Vec::new(),
                });
            }
            AssetPreviewAction::Texture(id) => {
                preview.write(PreviewRequest::Texture {
                    texture_id: id.clone(),
                });
            }
        }
        press.propagate(false);
    }
}

fn run_batch_import<F>(
    files: Option<Vec<PathBuf>>,
    project: &mut EditorProject,
    state: &mut AssetBrowserState,
    tab_after: AssetTab,
    mut importer: F,
) where
    F: FnMut(&std::path::Path, &std::path::Path) -> Result<crate::model::asset_import::ImportReport, String>,
{
    let Some(paths) = files else {
        return;
    };
    if paths.is_empty() {
        return;
    }

    let assets_root = project.root.clone();
    let mut imported_count = 0usize;
    let mut last_summary = String::new();
    let mut errors = Vec::new();

    for path in paths {
        match importer(&assets_root, &path) {
            Ok(report) => {
                last_summary = report.summary_line();
                refresh_project_after_import(project, &report);
                imported_count += 1;
            }
            Err(err) => {
                project.log_error(format!("Asset import failed: {err}"));
                errors.push(err);
            }
        }
    }

    if errors.is_empty() {
        state.active_tab = tab_after;
        state.status_message = if imported_count == 1 {
            last_summary
        } else {
            format!("Imported {imported_count} assets successfully")
        };
        state.status_is_error = false;
    } else {
        state.status_message = format!("Import error: {}", errors[0]);
        state.status_is_error = true;
    }
    state.dirty = true;
}

fn on_import_texture_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<AssetBrowserState>,
) {
    let files = rfd::FileDialog::new()
        .set_title("Import Texture (.texture.hson or Image)")
        .add_filter(
            "Textures & Images",
            &["hson", "png", "jpg", "jpeg", "webp", "bmp", "tga"],
        )
        .pick_files();
    let opts = TextureImportOptions {
        category: TextureCategory::Background,
        target_subdir: None,
        custom_id: None,
    };
    run_batch_import(files, &mut project, &mut state, AssetTab::Textures, |root, p| {
        import_texture(root, p, &opts)
    });
}

fn on_import_character_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<AssetBrowserState>,
) {
    let files = rfd::FileDialog::new()
        .set_title("Import Character Bundle (.char.hson)")
        .add_filter("Character Descriptor", &["hson"])
        .pick_files();
    run_batch_import(
        files,
        &mut project,
        &mut state,
        AssetTab::Characters,
        import_character_bundle,
    );
}

fn on_import_music_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<AssetBrowserState>,
) {
    let files = rfd::FileDialog::new()
        .set_title("Import Music / BGM (.music.hson or Audio)")
        .add_filter("Music & Audio", &["hson", "ogg", "wav", "flac", "mp3", "opus"])
        .pick_files();
    let opts = AudioImportOptions {
        category: Some(AudioCategory::Music),
        target_subdir: None,
        custom_id: None,
    };
    run_batch_import(files, &mut project, &mut state, AssetTab::Music, |root, p| {
        import_audio(root, p, &opts)
    });
}

fn on_import_sfx_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<AssetBrowserState>,
) {
    let files = rfd::FileDialog::new()
        .set_title("Import Sound Effect (.sfx.hson or Audio)")
        .add_filter("SFX & Audio", &["hson", "ogg", "wav", "flac", "mp3", "opus"])
        .pick_files();
    let opts = AudioImportOptions {
        category: Some(AudioCategory::Sfx),
        target_subdir: None,
        custom_id: None,
    };
    run_batch_import(files, &mut project, &mut state, AssetTab::Sfx, |root, p| {
        import_audio(root, p, &opts)
    });
}

fn on_import_font_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<AssetBrowserState>,
) {
    let files = rfd::FileDialog::new()
        .set_title("Import Font (.font.hson or .ttf / .otf)")
        .add_filter("Fonts", &["hson", "ttf", "otf", "ttc"])
        .pick_files();
    run_batch_import(files, &mut project, &mut state, AssetTab::Fonts, import_font);
}

fn handle_asset_browser_toggle(
    mut toggle_reader: MessageReader<AssetBrowserToggle>,
    mut state: ResMut<AssetBrowserState>,
) {
    let mut toggled = false;
    for _ in toggle_reader.read() {
        state.open = !state.open;
        toggled = true;
    }
    if toggled {
        state.dirty = true;
    }
}

fn handle_asset_browser_shortcuts(
    keys: Res<ButtonInput<KeyCode>>,
    focus: Res<InputFocus>,
    editable: Query<(), With<EditableText>>,
    mut state: ResMut<AssetBrowserState>,
) {
    if !state.open {
        return;
    }
    if focus.get().is_some_and(|e| editable.contains(e)) {
        return;
    }
    if keys.just_pressed(KeyCode::Escape) {
        state.open = false;
        state.dirty = true;
    }
}

fn handle_asset_browser_drag_and_scroll(
    mouse_buttons: Res<ButtonInput<MouseButton>>,
    mut motion: MessageReader<MouseMotion>,
    mut wheel: MessageReader<MouseWheel>,
    hover_map: Res<HoverMap>,
    parents: Query<&ChildOf>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut state: ResMut<AssetBrowserState>,
    mut q_win: Query<&mut Node, With<FloatingAssetBrowserWindow>>,
    mut q_header: Query<&mut EntityCursor, With<AssetBrowserHeader>>,
    mut q_scroll: Query<
        (Entity, &ComputedNode, &mut ScrollPosition),
        With<AssetBrowserScrollArea>,
    >,
    q_body: Query<&ComputedNode, (With<AssetBrowserListBody>, Without<AssetBrowserScrollArea>)>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let mut mouse_delta = Vec2::ZERO;
    for ev in motion.read() {
        mouse_delta += ev.delta;
    }

    if !state.open || !mouse_buttons.pressed(MouseButton::Left) {
        if state.dragging {
            state.dragging = false;
            if let Ok(mut cursor) = q_header.single_mut() {
                *cursor = EntityCursor::System(SystemCursorIcon::Grab);
            }
        }
    } else if state.dragging {
        if let Ok(mut cursor) = q_header.single_mut() {
            *cursor = EntityCursor::System(SystemCursorIcon::Grabbing);
        }
        if mouse_delta != Vec2::ZERO {
            let (win_w, win_h) = windows
                .single()
                .map(|w| (w.width(), w.height()))
                .unwrap_or((1540.0, 920.0));
            let pos = state.position.get_or_insert_with(|| Vec2::new(28.0, 52.0));
            *pos += mouse_delta;
            pos.x = pos.x.clamp(8.0, (win_w - BROWSER_WINDOW_W - 8.0).max(8.0));
            pos.y = pos.y.clamp(42.0, (win_h - BROWSER_WINDOW_H - 8.0).max(42.0));
            if let Ok(mut node) = q_win.single_mut() {
                node.left = px(pos.x);
                node.top = px(pos.y);
            }
        }
    }

    if !state.open {
        wheel.clear();
        return;
    }

    let Ok((scroll_entity, scroll_computed, mut scroll_pos)) = q_scroll.single_mut() else {
        return;
    };
    let mut delta_y = 0.0f32;
    for ev in wheel.read() {
        delta_y += match ev.unit {
            MouseScrollUnit::Line => ev.y * 28.0,
            MouseScrollUnit::Pixel => ev.y,
        };
    }
    if delta_y.abs() < f32::EPSILON {
        return;
    }
    let hovered = hover_map.values().any(|map| {
        map.keys().any(|&ent| {
            ent == scroll_entity || parents.iter_ancestors(ent).any(|a| a == scroll_entity)
        })
    });
    if hovered {
        let viewport_h =
            (scroll_computed.size().y * scroll_computed.inverse_scale_factor() - 16.0).max(1.0);
        let content_h = q_body
            .single()
            .ok()
            .map(|b| b.size().y * b.inverse_scale_factor())
            .unwrap_or(0.0);
        let max_scroll = (content_h - viewport_h).max(0.0);
        let next_y = (scroll_pos.y - delta_y).clamp(0.0, max_scroll);
        if (next_y - scroll_pos.y).abs() > 0.01 {
            scroll_pos.y = next_y;
            redraw.write(RequestRedraw);
        }
    }
}

fn sync_asset_browser_ui(
    project: Res<EditorProject>,
    mut state: ResMut<AssetBrowserState>,
    mut q_win: Query<&mut Node, With<FloatingAssetBrowserWindow>>,
    mut q_badge: Query<
        &mut Text,
        (With<AssetBrowserCountBadge>, Without<AssetBrowserStatusLabel>),
    >,
    mut q_status: Query<
        (&mut Text, &mut TextColor),
        (With<AssetBrowserStatusLabel>, Without<AssetBrowserCountBadge>),
    >,
    q_tabs: Query<Entity, With<AssetBrowserTabsBar>>,
    q_body: Query<Entity, With<AssetBrowserListBody>>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if !state.dirty && state.last_project_revision == project.revision {
        return;
    }
    state.dirty = false;
    state.last_project_revision = project.revision;
    redraw.write(RequestRedraw);

    if let Ok(mut win_node) = q_win.single_mut() {
        win_node.display = if state.open {
            Display::Flex
        } else {
            Display::None
        };
    }

    let catalog = &project.assets.engine_catalog;
    let standalone_tex_count = catalog
        .textures
        .iter()
        .filter(|e| !is_character_part_texture(&e.source_path))
        .count();
    let total_count = catalog.characters.len()
        + standalone_tex_count
        + catalog.music.len()
        + catalog.sfx.len()
        + project.assets.fonts.len();

    if let Ok(mut badge) = q_badge.single_mut() {
        badge.0 = total_count.to_string();
    }

    if let Ok((mut status_text, mut status_color)) = q_status.single_mut() {
        status_text.0 = state.status_message.clone();
        status_color.0 = if state.status_is_error {
            colors::ERROR_RED
        } else {
            colors::TEXT_MUTED
        };
    }

    if !state.open {
        return;
    }

    // Rebuild category tabs with live counts
    if let Ok(tabs_entity) = q_tabs.single() {
        commands.entity(tabs_entity).despawn_children();
        for tab in AssetTab::ALL {
            let count = match tab {
                AssetTab::Characters => catalog.characters.len(),
                AssetTab::Textures => {
                    if state.show_character_atlas_parts {
                        catalog.textures.len()
                    } else {
                        standalone_tex_count
                    }
                }
                AssetTab::Music => catalog.music.len(),
                AssetTab::Sfx => catalog.sfx.len(),
                AssetTab::Fonts => project.assets.fonts.len(),
            };
            let active = state.active_tab == tab;
            let bg = if active {
                colors::TAB_ACTIVE_BG
            } else {
                colors::TAB_INACTIVE_BG
            };
            let border = if active {
                colors::TAB_ACTIVE_BORDER
            } else {
                colors::PANEL_BORDER
            };
            let label_color = if active {
                colors::TEXT_PRIMARY
            } else {
                colors::TEXT_MUTED
            };
            let label = format!("{} ({count})", tab.label());

            let tab_id = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(7), px(3)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({bg})
                    BorderColor::all(border)
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    Children [
                        Text({label})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(11.0),
                        }
                        TextColor({label_color})
                        Pickable::IGNORE
                    ]
                })
                .insert(AssetTabButton(tab))
                .observe(on_tab_clicked)
                .id();
            commands.entity(tabs_entity).add_child(tab_id);
        }
    }

    // Rebuild asset list rows
    let Ok(body_entity) = q_body.single() else {
        return;
    };
    commands.entity(body_entity).despawn_children();

    let query = state.filter.trim().to_ascii_lowercase();
    let mut rendered = 0usize;
    let mut truncated_total = 0usize;

    match state.active_tab {
        AssetTab::Characters => {
            for ch in &catalog.characters {
                if !query.is_empty()
                    && !ch.id.to_ascii_lowercase().contains(&query)
                    && !ch.display_name.to_ascii_lowercase().contains(&query)
                {
                    continue;
                }
                let subtitle = format!("{} ({} poses)", ch.display_name, ch.poses.len());
                let row = spawn_asset_row(
                    &mut commands,
                    Icon::User,
                    Color::srgb(0.95, 0.62, 0.38),
                    ch.id.clone(),
                    subtitle,
                    Some(AssetPreviewAction::Character(ch.id.clone())),
                );
                commands.entity(body_entity).add_child(row);
                rendered += 1;
            }
        }
        AssetTab::Textures => {
            let show_parts = state.show_character_atlas_parts || !query.is_empty();
            // Compact toggle bar for character atlas sub-textures
            let hidden_parts = catalog.textures.len().saturating_sub(standalone_tex_count);
            if hidden_parts > 0 {
                let toggle_label = if state.show_character_atlas_parts {
                    format!("Hide {hidden_parts} character part textures")
                } else {
                    format!("Show {hidden_parts} character part textures")
                };
                let bar = commands
                    .spawn_scene(bsn! {
                        Node {
                            width: percent(100),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            justify_content: JustifyContent::FlexEnd,
                            margin: UiRect::bottom(px(2)),
                        }
                        Children [
                            @FeathersButton {
                                @caption: bsn! { @caption({toggle_label}) },
                                @variant: ButtonVariant::Plain,
                            }
                            on(on_toggle_atlas_parts_clicked)
                        ]
                    })
                    .id();
                commands.entity(body_entity).add_child(bar);
            }

            for tex in &catalog.textures {
                if !show_parts && is_character_part_texture(&tex.source_path) {
                    continue;
                }
                if !query.is_empty()
                    && !tex.id.to_ascii_lowercase().contains(&query)
                    && !tex.source_path.to_ascii_lowercase().contains(&query)
                {
                    continue;
                }
                if rendered >= MAX_VISIBLE_ROWS {
                    truncated_total += 1;
                    continue;
                }
                let row = spawn_asset_row(
                    &mut commands,
                    Icon::Image,
                    Color::srgb(0.92, 0.76, 0.42),
                    tex.id.clone(),
                    tex.source_path.clone(),
                    Some(AssetPreviewAction::Texture(tex.id.clone())),
                );
                commands.entity(body_entity).add_child(row);
                rendered += 1;
            }
        }
        AssetTab::Music => {
            for entry in &catalog.music {
                if !query.is_empty()
                    && !entry.id.to_ascii_lowercase().contains(&query)
                    && !entry.source_path.to_ascii_lowercase().contains(&query)
                {
                    continue;
                }
                if rendered >= MAX_VISIBLE_ROWS {
                    truncated_total += 1;
                    continue;
                }
                let row = spawn_asset_row(
                    &mut commands,
                    Icon::Music,
                    Color::srgb(0.76, 0.58, 0.96),
                    entry.id.clone(),
                    entry.source_path.clone(),
                    None,
                );
                commands.entity(body_entity).add_child(row);
                rendered += 1;
            }
        }
        AssetTab::Sfx => {
            for entry in &catalog.sfx {
                if !query.is_empty()
                    && !entry.id.to_ascii_lowercase().contains(&query)
                    && !entry.source_path.to_ascii_lowercase().contains(&query)
                {
                    continue;
                }
                if rendered >= MAX_VISIBLE_ROWS {
                    truncated_total += 1;
                    continue;
                }
                let row = spawn_asset_row(
                    &mut commands,
                    Icon::Sparkles,
                    Color::srgb(0.44, 0.84, 0.78),
                    entry.id.clone(),
                    entry.source_path.clone(),
                    None,
                );
                commands.entity(body_entity).add_child(row);
                rendered += 1;
            }
        }
        AssetTab::Fonts => {
            for font_path in &project.assets.fonts {
                if !query.is_empty() && !font_path.to_ascii_lowercase().contains(&query) {
                    continue;
                }
                let file_name = std::path::Path::new(font_path)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(font_path)
                    .to_string();
                let row = spawn_asset_row(
                    &mut commands,
                    Icon::FileText,
                    Color::srgb(0.55, 0.80, 1.0),
                    file_name,
                    font_path.clone(),
                    None,
                );
                commands.entity(body_entity).add_child(row);
                rendered += 1;
            }
        }
    }

    if rendered == 0 {
        let empty_msg = if query.is_empty() {
            format!(
                "No {} imported yet. Use the Import buttons above to add assets.",
                state.active_tab.label().to_ascii_lowercase()
            )
        } else {
            format!("No matching assets for \"{}\".", state.filter.trim())
        };
        let empty = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    padding: UiRect::all(px(18)),
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                }
                Children [
                    Text({empty_msg})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: size::COMPACT_FONT,
                    }
                    TextColor({colors::TEXT_MUTED})
                ]
            })
            .id();
        commands.entity(body_entity).add_child(empty);
    } else if truncated_total > 0 {
        let note = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    padding: UiRect::axes(px(8), px(6)),
                    justify_content: JustifyContent::Center,
                }
                Children [
                    Text({format!("+ {truncated_total} more items — type in Search to filter")})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                ]
            })
            .id();
        commands.entity(body_entity).add_child(note);
    }
}

fn spawn_asset_row(
    commands: &mut Commands,
    glyph: Icon,
    accent: Color,
    primary_label: String,
    secondary_label: String,
    preview_action: Option<AssetPreviewAction>,
) -> Entity {
    let previewable = preview_action.is_some();
    let badge_text = if previewable { "Preview" } else { "" };

    let mut cmd = commands.spawn_scene(bsn! {
        Node {
            width: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            justify_content: JustifyContent::SpaceBetween,
            column_gap: px(8),
            padding: UiRect::axes(px(9), px(6)),
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(4)),
        }
        BackgroundColor({colors::GRAPH_PORT_BG.with_alpha(0.65)})
        BorderColor::all(colors::PANEL_BORDER.with_alpha(0.75))
        Children [
            Node {
                flex_grow: 1.0,
                min_width: px(0),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(8),
                overflow: Overflow::clip(),
            }
            Pickable::IGNORE
            Children [
                @{icons::icon(glyph, 13.0, accent)}
                --
                Node {
                    flex_grow: 1.0,
                    min_width: px(0),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(1),
                }
                Pickable::IGNORE
                Children [
                    Text({primary_label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(11.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                    --
                    Text({secondary_label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({colors::TEXT_MUTED})
                    Pickable::IGNORE
                ]
            ]
            --
            Text({badge_text.to_string()})
            TextFont {
                font: FontSourceTemplate::Handle(fonts::REGULAR),
                font_size: FontSize::Px(10.5),
            }
            TextColor({colors::GRAPH_NODE_SELECTED_BORDER})
            Pickable::IGNORE
        ]
    });

    if let Some(action) = preview_action {
        cmd.insert((action, EntityCursor::System(SystemCursorIcon::Pointer)));
        cmd.observe(on_asset_row_pressed);
    }

    cmd.id()
}

fn is_character_part_texture(source_path: &str) -> bool {
    let lower = source_path.to_ascii_lowercase();
    lower.contains("/characters/") || lower.starts_with("characters/")
}
