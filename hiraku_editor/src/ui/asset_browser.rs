//! Docked bottom-left Asset Browser & Importer panel built with Bevy 0.20 `bsn!`,
//! official `bevy_feathers` controls, Lucide icons, and the in-app File Dialog.
//!
//! Displays categorized project assets (Characters, Textures, BGM, SFX, Fonts),
//! supports importing raw images/audio/fonts and `.texture.hson`/`.char.hson`/`.music.hson`/
//! `.sfx.hson`/`.font.hson` bundles via `crate::model::asset_import`, and emits `PreviewRequest`
//! when clicking a Character (auto-switching to the `Characters` workspace tab) or Texture.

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
    input::mouse::{MouseScrollUnit, MouseWheel},
    picking::{cursor::EntityCursor, hover::HoverMap},
    prelude::*,
    text::{EditableText, FontSourceTemplate, TextEditChange},
    ui_widgets::Activate,
    window::{RequestRedraw, SystemCursorIcon},
};

use crate::icons::{self, Icon};
use crate::layout::Tooltip;
use crate::model::{
    EditorProject,
    asset_import::{
        AudioCategory, AudioImportOptions, ImportReport, TextureCategory, TextureImportOptions,
        import_audio, import_character_bundle, import_font, import_movie, import_psd,
        import_texture, refresh_project_after_import,
    },
};
use crate::theme::colors;
use crate::ui::character_preview::PreviewRequest;
use crate::ui::file_dialog::{
    FileDialogFilter, FileDialogMode, FileDialogPurpose, FileDialogResult, OpenFileDialogRequest,
};
use crate::ui::start_screen::AppViewMode;

const MAX_VISIBLE_ROWS: usize = 250;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum AssetTab {
    #[default]
    Characters,
    Textures,
    Music,
    Sfx,
    Movies,
    Fonts,
}

impl AssetTab {
    const ALL: [Self; 6] = [
        Self::Characters,
        Self::Textures,
        Self::Music,
        Self::Sfx,
        Self::Movies,
        Self::Fonts,
    ];

    fn short_label(self) -> &'static str {
        match self {
            Self::Characters => "Chars",
            Self::Textures => "Tex",
            Self::Music => "BGM",
            Self::Sfx => "SFX",
            Self::Movies => "Mov",
            Self::Fonts => "Fonts",
        }
    }

    fn empty_label(self) -> &'static str {
        match self {
            Self::Characters => "characters",
            Self::Textures => "textures",
            Self::Music => "music tracks",
            Self::Sfx => "sound effects",
            Self::Movies => "movies",
            Self::Fonts => "fonts",
        }
    }
}

#[derive(Resource)]
struct AssetBrowserState {
    active_tab: AssetTab,
    filter: String,
    show_character_atlas_parts: bool,
    status_message: String,
    status_is_error: bool,
    dirty: bool,
    last_project_revision: u64,
}

impl Default for AssetBrowserState {
    fn default() -> Self {
        Self {
            active_tab: AssetTab::Characters,
            filter: String::new(),
            show_character_atlas_parts: false,
            status_message: "Click a character or texture to preview".to_string(),
            status_is_error: false,
            dirty: true,
            last_project_revision: u64::MAX,
        }
    }
}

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
        app.init_resource::<AssetBrowserState>().add_systems(
            Update,
            (
                handle_asset_browser_file_dialog_results,
                handle_asset_browser_scroll,
                sync_asset_browser_ui,
            ),
        );
    }
}

/// Docked bottom-left Asset Browser & Importer panel intended for `LeftColumnPane`.
pub fn asset_browser_panel_scene() -> impl Scene {
    bsn! {
        Node {
            width: percent(100),
            height: percent(100),
            min_width: px(0),
            min_height: px(0),
            display: Display::Flex,
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::Stretch,
            overflow: Overflow::clip(),
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(6)),
        }
        BackgroundColor({colors::PANEL_BG})
        BorderColor::all(colors::PANEL_BORDER)
        Children [
            // Compact header bar: title + count badge + quick import icon buttons
            Node {
                width: percent(100),
                height: px(32),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                padding: UiRect::horizontal(px(8)),
                column_gap: px(4),
                border: UiRect::bottom(px(1)),
                overflow: Overflow::clip(),
            }
            BackgroundColor({colors::PANEL_HEADER_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(5),
                    flex_shrink: 0.0,
                }
                Children [
                    @{icons::icon(Icon::FolderTree, 13.0, colors::GRAPH_NODE_SELECTED_BORDER)}
                    --
                    Text("Assets")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: size::COMPACT_FONT,
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                    --
                    Node {
                        padding: UiRect::axes(px(5), px(1)),
                        border_radius: BorderRadius::all(px(8)),
                    }
                    BackgroundColor({colors::GRAPH_PORT_BG})
                    Pickable::IGNORE
                    Children [
                        Text("0")
                        AssetBrowserCountBadge
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(10.0),
                        }
                        TextColor({colors::TEXT_MUTED})
                        Pickable::IGNORE
                    ]
                ]
                --
                // Compact +Import actions cluster
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(2),
                    flex_shrink: 0.0,
                }
                Children [
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::User, 12.5)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Import Character (.char.hson or .psd)")
                    on(on_import_character_clicked)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::Image, 12.5)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Import Texture (.texture.hson, Image, or .psd)")
                    on(on_import_texture_clicked)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::Music, 12.5)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Import Music / BGM (.music.hson or Audio)")
                    on(on_import_music_clicked)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::Sparkles, 12.5)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Import SFX (.sfx.hson or Audio)")
                    on(on_import_sfx_clicked)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::Film, 12.5)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Import Movie (.movie.hson, WebM, MKV, MP4, MOV)")
                    on(on_import_movie_clicked)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::FileText, 12.5)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Import Font (.font.hson or .ttf/.otf)")
                    on(on_import_font_clicked)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::RefreshCw, 12.0)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Refresh Asset Catalog")
                    on(on_refresh_assets_clicked)
                ]
            ]
            --
            // Category filter pills + search box
            Node {
                width: percent(100),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                padding: UiRect::axes(px(7), px(5)),
                row_gap: px(5),
                border: UiRect::bottom(px(1)),
            }
            BackgroundColor({colors::TOOLBAR_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    align_items: AlignItems::Center,
                    column_gap: px(3),
                    row_gap: px(3),
                }
                AssetBrowserTabsBar
                --
                @FeathersTextInputContainer
                Node {
                    width: percent(100),
                    height: px(22),
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                }
                Children [
                    @{icons::icon(Icon::Search, 11.0, colors::TEXT_MUTED)}
                    --
                    @FeathersTextInput
                    AssetBrowserFilterInput
                    InheritableFont {
                        font: fonts::REGULAR,
                        font_size: FontSize::Px(11.0),
                    }
                    on(on_filter_changed)
                ]
            ]
            --
            // Scrollable asset list body
            Node {
                width: percent(100),
                flex_grow: 1.0,
                flex_basis: px(0),
                min_height: px(0),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                overflow: Overflow::scroll_y(),
                padding: UiRect::all(px(6)),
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
                    row_gap: px(3),
                }
                AssetBrowserListBody
            ]
            --
            // Compact status footer
            Node {
                width: percent(100),
                height: px(22),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                padding: UiRect::horizontal(px(8)),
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
                    font_size: FontSize::Px(10.0),
                }
                TextColor({colors::TEXT_MUTED})
            ]
        ]
    }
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
        "Refreshed: {} chars, {} tex, {} bgm, {} sfx, {} fonts",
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
    mut q_scroll: Query<&mut ScrollPosition, With<AssetBrowserScrollArea>>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(&AssetTabButton(tab)) = tabs.get(press.event_target()) {
        if state.active_tab != tab {
            state.active_tab = tab;
            state.dirty = true;
            if let Ok(mut scroll) = q_scroll.single_mut() {
                scroll.y = 0.0;
            }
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

fn on_asset_row_over(
    over: On<PointerOver>,
    mut q_bg: Query<&mut BackgroundColor, With<AssetPreviewAction>>,
) {
    if let Ok(mut bg) = q_bg.get_mut(over.event_target()) {
        bg.0 = colors::ROW_HOVER;
    }
}

fn on_asset_row_out(
    out: On<PointerOut>,
    mut q_bg: Query<&mut BackgroundColor, With<AssetPreviewAction>>,
) {
    if let Ok(mut bg) = q_bg.get_mut(out.event_target()) {
        bg.0 = colors::GRAPH_PORT_BG.with_alpha(0.65);
    }
}

fn run_batch_import<F>(
    files: Option<Vec<PathBuf>>,
    project: &mut EditorProject,
    state: &mut AssetBrowserState,
    tab_after: AssetTab,
    mut importer: F,
) where
    F: FnMut(&std::path::Path, &std::path::Path) -> Result<ImportReport, String>,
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
            format!("Imported {imported_count} assets")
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
    mut file_dialog: MessageWriter<OpenFileDialogRequest>,
) {
    file_dialog.write(OpenFileDialogRequest {
        title: "Import Texture (.texture.hson, Image, or .psd)".to_string(),
        mode: FileDialogMode::OpenFiles,
        initial_dir: None,
        filters: vec![FileDialogFilter::new(
            "Textures, Images & PSD",
            &["texture.hson", "png", "jpg", "jpeg", "webp", "bmp", "tga", "psd"],
        )],
        purpose: FileDialogPurpose::AssetImportTexture,
    });
}

fn on_import_character_clicked(
    _: On<Activate>,
    mut file_dialog: MessageWriter<OpenFileDialogRequest>,
) {
    file_dialog.write(OpenFileDialogRequest {
        title: "Import Character (.char.hson or .psd)".to_string(),
        mode: FileDialogMode::OpenFiles,
        initial_dir: None,
        filters: vec![FileDialogFilter::new(
            "Character (.char.hson, .psd)",
            &["char.hson", "psd"],
        )],
        purpose: FileDialogPurpose::AssetImportCharacter,
    });
}

fn on_import_music_clicked(
    _: On<Activate>,
    mut file_dialog: MessageWriter<OpenFileDialogRequest>,
) {
    file_dialog.write(OpenFileDialogRequest {
        title: "Import Music / BGM (.music.hson or Audio)".to_string(),
        mode: FileDialogMode::OpenFiles,
        initial_dir: None,
        filters: vec![FileDialogFilter::new(
            "Music & Audio",
            &["music.hson", "ogg", "wav", "flac", "mp3", "opus"],
        )],
        purpose: FileDialogPurpose::AssetImportBgm,
    });
}

fn on_import_sfx_clicked(
    _: On<Activate>,
    mut file_dialog: MessageWriter<OpenFileDialogRequest>,
) {
    file_dialog.write(OpenFileDialogRequest {
        title: "Import Sound Effect (.sfx.hson or Audio)".to_string(),
        mode: FileDialogMode::OpenFiles,
        initial_dir: None,
        filters: vec![FileDialogFilter::new(
            "SFX & Audio",
            &["sfx.hson", "ogg", "wav", "flac", "mp3", "opus"],
        )],
        purpose: FileDialogPurpose::AssetImportSfx,
    });
}

fn on_import_font_clicked(
    _: On<Activate>,
    mut file_dialog: MessageWriter<OpenFileDialogRequest>,
) {
    file_dialog.write(OpenFileDialogRequest {
        title: "Import Font (.font.hson or .ttf / .otf)".to_string(),
        mode: FileDialogMode::OpenFiles,
        initial_dir: None,
        filters: vec![FileDialogFilter::new("Fonts", &["font.hson", "ttf", "otf", "ttc"])],
        purpose: FileDialogPurpose::AssetImportFont,
    });
}

fn on_import_movie_clicked(
    _: On<Activate>,
    mut file_dialog: MessageWriter<OpenFileDialogRequest>,
) {
    file_dialog.write(OpenFileDialogRequest {
        title: "Import Movie (.movie.hson, WebM, MKV, MP4, MOV)".to_string(),
        mode: FileDialogMode::OpenFiles,
        initial_dir: None,
        filters: vec![FileDialogFilter::new(
            "Movies & Videos",
            &["movie.hson", "webm", "mkv", "webma", "mkva", "mp4", "mov", "m4v"],
        )],
        purpose: FileDialogPurpose::AssetImportMovie,
    });
}

fn handle_asset_browser_file_dialog_results(
    mut results: MessageReader<FileDialogResult>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<AssetBrowserState>,
) {
    for res in results.read() {
        let files = Some(res.paths.clone());
        match res.purpose {
            FileDialogPurpose::AssetImportTexture => {
                let opts = TextureImportOptions {
                    category: TextureCategory::Background,
                    target_subdir: None,
                    custom_id: None,
                };
                run_batch_import(files, &mut project, &mut state, AssetTab::Textures, |root, p| {
                    if p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("psd")) {
                        import_psd(root, p, false)
                    } else {
                        import_texture(root, p, &opts)
                    }
                });
            }
            FileDialogPurpose::AssetImportCharacter => {
                run_batch_import(
                    files,
                    &mut project,
                    &mut state,
                    AssetTab::Characters,
                    |root, p| {
                        if p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("psd")) {
                            import_psd(root, p, true)
                        } else {
                            import_character_bundle(root, p)
                        }
                    },
                );
            }
            FileDialogPurpose::AssetImportBgm => {
                let opts = AudioImportOptions {
                    category: Some(AudioCategory::Music),
                    target_subdir: None,
                    custom_id: None,
                };
                run_batch_import(files, &mut project, &mut state, AssetTab::Music, |root, p| {
                    import_audio(root, p, &opts)
                });
            }
            FileDialogPurpose::AssetImportSfx => {
                let opts = AudioImportOptions {
                    category: Some(AudioCategory::Sfx),
                    target_subdir: None,
                    custom_id: None,
                };
                run_batch_import(files, &mut project, &mut state, AssetTab::Sfx, |root, p| {
                    import_audio(root, p, &opts)
                });
            }
            FileDialogPurpose::AssetImportMovie => {
                run_batch_import(files, &mut project, &mut state, AssetTab::Movies, import_movie);
            }
            FileDialogPurpose::AssetImportFont => {
                run_batch_import(files, &mut project, &mut state, AssetTab::Fonts, import_font);
            }
            _ => {}
        }
    }
}

fn handle_asset_browser_scroll(
    view_mode: Res<AppViewMode>,
    mut wheel: MessageReader<MouseWheel>,
    hover_map: Res<HoverMap>,
    parents: Query<&ChildOf>,
    mut q_scroll: Query<
        (Entity, &ComputedNode, &mut ScrollPosition),
        With<AssetBrowserScrollArea>,
    >,
    q_body: Query<&ComputedNode, (With<AssetBrowserListBody>, Without<AssetBrowserScrollArea>)>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if *view_mode != AppViewMode::Workbench {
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
            (scroll_computed.size().y * scroll_computed.inverse_scale_factor() - 12.0).max(1.0);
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
    view_mode: Res<AppViewMode>,
    project: Res<EditorProject>,
    mut state: ResMut<AssetBrowserState>,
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
    if *view_mode != AppViewMode::Workbench {
        return;
    }
    if !state.dirty && state.last_project_revision == project.assets_revision {
        return;
    }
    state.dirty = false;
    state.last_project_revision = project.assets_revision;
    redraw.write(RequestRedraw);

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
        + catalog.movies.len()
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

    // Rebuild compact category pills with live counts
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
                AssetTab::Movies => catalog.movies.len(),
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
            let label = format!("{} {count}", tab.short_label());

            let tab_id = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(5), px(2)),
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
                            font_size: FontSize::Px(10.0),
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

    // Rebuild scrollable asset rows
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
                let subtitle = format!("{} · {} poses", ch.display_name, ch.poses.len());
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
            let hidden_parts = catalog.textures.len().saturating_sub(standalone_tex_count);
            if hidden_parts > 0 {
                let toggle_label = if state.show_character_atlas_parts {
                    format!("Hide {hidden_parts} char parts")
                } else {
                    format!("+{hidden_parts} char parts")
                };
                let bar = commands
                    .spawn_scene(bsn! {
                        Node {
                            width: percent(100),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            justify_content: JustifyContent::FlexEnd,
                            margin: UiRect::bottom(px(1)),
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
        AssetTab::Movies => {
            for mov in &catalog.movies {
                if !query.is_empty()
                    && !mov.id.to_ascii_lowercase().contains(&query)
                    && !mov.source_path.to_ascii_lowercase().contains(&query)
                {
                    continue;
                }
                let lower = mov.source_path.to_ascii_lowercase();
                let tag = if lower.ends_with(".mp4") || lower.ends_with(".mov") || lower.ends_with(".m4v") {
                    format!("{} · HW preview (AV1 on Build)", mov.source_path)
                } else {
                    mov.source_path.clone()
                };
                let row = spawn_asset_row(
                    &mut commands,
                    Icon::Film,
                    Color::srgb(0.84, 0.56, 0.98),
                    mov.id.clone(),
                    tag,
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
                "No {} yet — use header import buttons.",
                state.active_tab.empty_label()
            )
        } else {
            format!("No matches for \"{}\"", state.filter.trim())
        };
        let empty = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    padding: UiRect::all(px(12)),
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                }
                Children [
                    Text({empty_msg})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.0),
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
                    padding: UiRect::axes(px(6), px(4)),
                    justify_content: JustifyContent::Center,
                }
                Children [
                    Text({format!("+{truncated_total} more — filter to narrow")})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.5),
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
    let trailing_text = match &preview_action {
        Some(AssetPreviewAction::Character(_)) => "Open",
        Some(AssetPreviewAction::Texture(_)) => "View",
        None => "",
    };

    let mut cmd = commands.spawn_scene(bsn! {
        Node {
            width: percent(100),
            min_width: px(0),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            justify_content: JustifyContent::SpaceBetween,
            column_gap: px(6),
            padding: UiRect::axes(px(7), px(4)),
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(4)),
            overflow: Overflow::clip(),
        }
        BackgroundColor({colors::GRAPH_PORT_BG.with_alpha(0.65)})
        BorderColor::all(colors::PANEL_BORDER.with_alpha(0.70))
        Children [
            Node {
                flex_grow: 1.0,
                flex_basis: px(0),
                min_width: px(0),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(6),
                overflow: Overflow::clip(),
            }
            Pickable::IGNORE
            Children [
                @{icons::icon(glyph, 12.0, accent)}
                --
                Node {
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_width: px(0),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(1),
                    overflow: Overflow::clip(),
                }
                Pickable::IGNORE
                Children [
                    Text({primary_label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                    --
                    Text({secondary_label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(9.5),
                    }
                    TextColor({colors::TEXT_MUTED})
                    Pickable::IGNORE
                ]
            ]
            --
            Text({trailing_text.to_string()})
            TextFont {
                font: FontSourceTemplate::Handle(fonts::REGULAR),
                font_size: FontSize::Px(10.0),
            }
            TextColor({colors::GRAPH_NODE_SELECTED_BORDER})
            Pickable::IGNORE
        ]
    });

    if let Some(action) = preview_action {
        cmd.insert((action, EntityCursor::System(SystemCursorIcon::Pointer)));
        cmd.observe(on_asset_row_pressed);
        cmd.observe(on_asset_row_over);
        cmd.observe(on_asset_row_out);
    }

    cmd.id()
}

fn is_character_part_texture(source_path: &str) -> bool {
    let lower = source_path.to_ascii_lowercase();
    lower.contains("/characters/") || lower.starts_with("characters/")
}
