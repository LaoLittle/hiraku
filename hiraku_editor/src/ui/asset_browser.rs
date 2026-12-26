//! Docked bottom-left Asset Browser & Importer panel built with Bevy 0.20 `bsn!`,
//! official `bevy_feathers` controls, Lucide icons, and the in-app File Dialog.
//!
//! Displays categorized project assets (Characters, Textures, BGM, SFX, Voices, Movies, Fonts,
//! Data [Localization & Icon]), supports single/multi-file and recursive folder imports via
//! `crate::model::asset_import` on a background worker thread with live footer progress and a
//! single post-batch catalog + diagnostics refresh, and emits `PreviewRequest` when clicking a
//! Character or Texture.

use std::path::{Path, PathBuf};

use crossbeam_channel::{Receiver, Sender, TryRecvError};

use bevy::{
    feathers::{
        constants::{fonts, size},
        font_styles::InheritableFont,
    },
    picking::cursor::EntityCursor,
    prelude::*,
    text::{EditableText, FontSourceTemplate, TextEditChange},
    ui_widgets::Activate,
    window::{RequestRedraw, SystemCursorIcon},
};
use hiraku_petals::{
    PetalsButton, PetalsButtonVariant, PetalsTextInput, PetalsTextInputContainer, PetalsToolButton,
    petals_caption,
};

use crate::icons::{self, Icon};
use crate::layout::Tooltip;
use crate::ui::widgets::{BoundaryPolicy, ScrollAxis, ScrollContainer, ScrollExtent};
use crate::model::{
    EditorProject,
    asset_import::{
        AssetImportKind, AudioCategory, AudioImportOptions, BatchImportContext,
        FolderImportOptions, TextureCategory, TextureImportOptions, copy_project_icon_file,
        find_movie_alpha_layout, import_audio, import_character_bundle_with_ctx,
        import_folder_recursive_with_progress, import_font, import_localization_csv, import_movie,
        import_psd, import_texture_with_ctx, toggle_movie_alpha_layout,
    },
};
use crate::theme::colors;
use crate::ui::character_preview::PreviewRequest;
use crate::ui::file_dialog::{
    FileDialogFilter, FileDialogMode, FileDialogPurpose, FileDialogResult, OpenFileDialogRequest,
};
use crate::ui::start_screen::AppViewMode;

const MAX_VISIBLE_ROWS: usize = 250;

const RAW_TEXTURE_CATEGORIES: &[(TextureCategory, &str)] = &[
    (TextureCategory::Background, "bg"),
    (TextureCategory::Ui, "ui"),
    (TextureCategory::Character, "char"),
    (TextureCategory::Still, "still"),
    (TextureCategory::Transition, "transition"),
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum AssetTab {
    #[default]
    Characters,
    Textures,
    Music,
    Sfx,
    Voices,
    Movies,
    Fonts,
    Data,
}

impl AssetTab {
    const ALL: [Self; 8] = [
        Self::Characters,
        Self::Textures,
        Self::Music,
        Self::Sfx,
        Self::Voices,
        Self::Movies,
        Self::Fonts,
        Self::Data,
    ];

    fn short_label(self) -> &'static str {
        match self {
            Self::Characters => "Chars",
            Self::Textures => "Tex",
            Self::Music => "BGM",
            Self::Sfx => "SFX",
            Self::Voices => "Voices",
            Self::Movies => "Mov",
            Self::Fonts => "Fonts",
            Self::Data => "Data",
        }
    }

    fn empty_label(self) -> &'static str {
        match self {
            Self::Characters => "characters",
            Self::Textures => "textures",
            Self::Music => "music tracks",
            Self::Sfx => "sound effects",
            Self::Voices => "voice clips",
            Self::Movies => "movies",
            Self::Fonts => "fonts",
            Self::Data => "localization or icon files",
        }
    }
}

#[derive(Clone, Debug)]
enum ImportJobKind {
    Textures(TextureCategory),
    Characters,
    Audio(AudioCategory),
    Movies,
    Fonts,
    Localization,
    Icon,
    FolderRecursive {
        default_texture_category: TextureCategory,
    },
}

enum AsyncImportEvent {
    Progress {
        origin_project_root: PathBuf,
        origin_project_session_id: u64,
        done: usize,
        total: usize,
        label: String,
    },
    Finished {
        origin_project_root: PathBuf,
        origin_project_session_id: u64,
        tab_after: Option<AssetTab>,
        summary: String,
        warnings: Vec<String>,
        errors: Vec<String>,
        updated_icon: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ActiveImportJobOrigin {
    project_root: PathBuf,
    project_session_id: u64,
}

#[derive(Resource, Default)]
struct AsyncAssetImportWorker {
    active_rx: Option<Receiver<AsyncImportEvent>>,
    active_origin: Option<ActiveImportJobOrigin>,
}

#[derive(Resource)]
struct AssetBrowserState {
    active_tab: AssetTab,
    raw_texture_category: TextureCategory,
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
            raw_texture_category: TextureCategory::Background,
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

/// Asset list viewport; wheel input is routed by the shared `ScrollContainer` observer.
#[derive(Component, Default, Clone, Copy)]
#[require(ScrollContainer = asset_list_scroll())]
struct AssetBrowserScrollArea;

fn asset_list_scroll() -> ScrollContainer {
    ScrollContainer {
        axis: ScrollAxis::Vertical,
        boundary: BoundaryPolicy::Contain,
        extent: ScrollExtent::Computed,
    }
}

#[derive(Component, Default, Clone, Copy)]
struct AssetBrowserListBody;

#[derive(Component, Default, Clone, Copy)]
struct AssetBrowserStatusLabel;

#[derive(Component, Clone, Copy)]
struct AssetTabButton(AssetTab);

#[derive(Component, Clone, Copy)]
struct RawTextureCategoryChip(TextureCategory);

#[derive(Component, Clone)]
enum AssetPreviewAction {
    Character(String),
    Texture(String),
    ToggleMovieLayout { movie_id: String, layout: String },
}

pub struct AssetBrowserPlugin;

impl Plugin for AssetBrowserPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<AssetBrowserState>()
            .init_resource::<AsyncAssetImportWorker>()
            .add_systems(
                Update,
                (
                    handle_asset_browser_file_dialog_results,
                    poll_async_asset_import,
                    sync_asset_browser_ui,
                )
                    .chain(),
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
            // Header bar: title + count badge + Refresh
            Node {
                width: percent(100),
                min_height: px(30),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                padding: UiRect::axes(px(8), px(4)),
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
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(3),
                    flex_shrink: 0.0,
                }
                Children [
                    @PetalsToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::RefreshCw, 12.0)} },
                        @variant: PetalsButtonVariant::Plain,
                    }
                    Tooltip("Refresh Asset Catalog")
                    on(on_refresh_assets_clicked)
                ]
            ]
            --
            // Wrapping per-category +Import toolbar strip (never clips at narrow pane widths)
            Node {
                width: percent(100),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                align_items: AlignItems::Center,
                padding: UiRect::axes(px(6), px(4)),
                column_gap: px(2),
                row_gap: px(2),
                border: UiRect::bottom(px(1)),
            }
            BackgroundColor({colors::PANEL_HEADER_BG.with_alpha(0.65)})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                @PetalsToolButton {
                    @caption: bsn! { @{icons::button_icon(Icon::User, 12.5)} },
                    @variant: PetalsButtonVariant::Plain,
                }
                Tooltip("Import Character (.char.hson or .psd)")
                on(on_import_character_clicked)
                --
                @PetalsToolButton {
                    @caption: bsn! { @{icons::button_icon(Icon::Image, 12.5)} },
                    @variant: PetalsButtonVariant::Plain,
                }
                Tooltip("Import Texture (.texture.hson, Image, or .psd)")
                on(on_import_texture_clicked)
                --
                @PetalsToolButton {
                    @caption: bsn! { @{icons::button_icon(Icon::Music, 12.5)} },
                    @variant: PetalsButtonVariant::Plain,
                }
                Tooltip("Import Music / BGM")
                on(on_import_music_clicked)
                --
                @PetalsToolButton {
                    @caption: bsn! { @{icons::button_icon(Icon::Sparkles, 12.5)} },
                    @variant: PetalsButtonVariant::Plain,
                }
                Tooltip("Import SFX")
                on(on_import_sfx_clicked)
                --
                @PetalsToolButton {
                    @caption: bsn! { @{icons::button_icon(Icon::Mic, 12.5)} },
                    @variant: PetalsButtonVariant::Plain,
                }
                Tooltip("+ Voice (.voice.hson, .voices.hson, or Audio)")
                on(on_import_voice_clicked)
                --
                @PetalsToolButton {
                    @caption: bsn! { @{icons::button_icon(Icon::Film, 12.5)} },
                    @variant: PetalsButtonVariant::Plain,
                }
                Tooltip("Import Movie (.movie.hson or Video)")
                on(on_import_movie_clicked)
                --
                @PetalsToolButton {
                    @caption: bsn! { @{icons::button_icon(Icon::FileText, 12.5)} },
                    @variant: PetalsButtonVariant::Plain,
                }
                Tooltip("Import Font (.font.hson, .ttf, .otf)")
                on(on_import_font_clicked)
                --
                @PetalsToolButton {
                    @caption: bsn! { @{icons::button_icon(Icon::Languages, 12.5)} },
                    @variant: PetalsButtonVariant::Plain,
                }
                Tooltip("+ Localization (localization.csv)")
                on(on_import_localization_clicked)
                --
                @PetalsToolButton {
                    @caption: bsn! { @{icons::button_icon(Icon::Star, 12.5)} },
                    @variant: PetalsButtonVariant::Plain,
                }
                Tooltip("+ Icon (Project Icon Image)")
                on(on_import_icon_clicked)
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
                @PetalsTextInputContainer
                Node {
                    width: percent(100),
                    height: px(22),
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                }
                Children [
                    @{icons::icon(Icon::Search, 11.0, colors::TEXT_MUTED)}
                    --
                    @PetalsTextInput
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
            // Compact status & live import progress footer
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
        "Refreshed: {} chars, {} tex, {} bgm, {} sfx, {} voices, {} mov, {} fonts",
        project.assets.engine_catalog.characters.len(),
        project.assets.engine_catalog.textures.len(),
        project.assets.engine_catalog.music.len(),
        project.assets.engine_catalog.sfx.len(),
        project.assets.engine_catalog.voices.len(),
        project.assets.engine_catalog.movies.len(),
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

fn on_raw_texture_category_clicked(
    mut press: On<PointerPress>,
    chips: Query<&RawTextureCategoryChip>,
    mut state: ResMut<AssetBrowserState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(&RawTextureCategoryChip(cat)) = chips.get(press.event_target()) {
        if state.raw_texture_category != cat {
            state.raw_texture_category = cat;
            state.status_message = format!(
                "Raw texture import category set to `{}`",
                cat.default_id_prefix()
            );
            state.status_is_error = false;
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
    mut project: ResMut<EditorProject>,
    mut state: ResMut<AssetBrowserState>,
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
            AssetPreviewAction::ToggleMovieLayout { movie_id, .. } => {
                match toggle_movie_alpha_layout(&project.root, movie_id) {
                    Ok(next_layout) => {
                        project.refresh_assets();
                        project.run_diagnostics();
                        project.log_info(format!(
                            "Set alpha layout of `{movie_id}` to \"{next_layout}\""
                        ));
                        project.bump();
                        state.status_message = format!("Alpha layout: {next_layout}");
                        state.status_is_error = false;
                        state.dirty = true;
                    }
                    Err(err) => {
                        project.log_error(err.clone());
                        state.status_message = err;
                        state.status_is_error = true;
                        state.dirty = true;
                    }
                }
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

fn start_async_import(
    paths: Vec<PathBuf>,
    kind: ImportJobKind,
    tab_after: Option<AssetTab>,
    project: &mut EditorProject,
    state: &mut AssetBrowserState,
    worker: &mut AsyncAssetImportWorker,
) {
    if paths.is_empty() {
        return;
    }
    if worker.active_rx.is_some() {
        let same_project = worker.active_origin.as_ref().is_some_and(|origin| {
            origin.project_session_id == project.session_id && origin.project_root == project.root
        });
        if same_project {
            state.status_message = "An asset import is already running...".to_string();
            state.status_is_error = true;
            state.dirty = true;
            return;
        }
        worker.active_rx = None;
        worker.active_origin = None;
    }

    let assets_root = project.root.clone();
    let origin_session_id = project.session_id;
    let (tx, rx) = crossbeam_channel::unbounded::<AsyncImportEvent>();
    project.async_busy = true;
    state.status_message = match &kind {
        ImportJobKind::FolderRecursive { .. } => "Scanning folder for assets...".to_string(),
        _ => format!("Importing {} item(s)...", paths.len()),
    };
    state.status_is_error = false;
    state.dirty = true;

    let worker_root = assets_root.clone();
    let run_job = move || {
        execute_import_job(
            &worker_root,
            origin_session_id,
            paths,
            kind,
            tab_after,
            &tx,
        );
    };

    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = std::thread::Builder::new()
            .name("hiraku-asset-importer".to_string())
            .spawn(run_job);
    }
    #[cfg(target_arch = "wasm32")]
    {
        run_job();
    }

    worker.active_rx = Some(rx);
    worker.active_origin = Some(ActiveImportJobOrigin {
        project_root: assets_root,
        project_session_id: origin_session_id,
    });
}

fn execute_import_job(
    assets_root: &Path,
    origin_project_session_id: u64,
    paths: Vec<PathBuf>,
    kind: ImportJobKind,
    tab_after: Option<AssetTab>,
    tx: &Sender<AsyncImportEvent>,
) {
    let origin_root_buf = assets_root.to_path_buf();
    if let ImportJobKind::FolderRecursive {
        default_texture_category,
    } = kind
    {
        let folder = &paths[0];
        let opts = FolderImportOptions {
            default_texture_category,
            default_audio_category: None,
            import_psd_as_character: false,
            include_icon_and_localization: true,
            patch_settings_on_disk: false,
        };
        let progress_root = origin_root_buf.clone();
        let result = import_folder_recursive_with_progress(
            assets_root,
            folder,
            None,
            &opts,
            |done, total, label| {
                let _ = tx.send(AsyncImportEvent::Progress {
                    origin_project_root: progress_root.clone(),
                    origin_project_session_id,
                    done,
                    total,
                    label: label.to_string(),
                });
            },
        );
        match result {
            Ok(report) => {
                let updated_icon = report.imported_icon.clone();
                let summary = if report.errors.is_empty() {
                    report.summary_line()
                } else {
                    format!(
                        "{} ({} error(s): {})",
                        report.summary_line(),
                        report.errors.len(),
                        report.errors[0]
                    )
                };
                let _ = tx.send(AsyncImportEvent::Finished {
                    origin_project_root: origin_root_buf,
                    origin_project_session_id,
                    tab_after,
                    summary,
                    warnings: report.warnings,
                    errors: report.errors,
                    updated_icon,
                });
            }
            Err(err) => {
                let _ = tx.send(AsyncImportEvent::Finished {
                    origin_project_root: origin_root_buf,
                    origin_project_session_id,
                    tab_after: None,
                    summary: format!("Folder import error: {err}"),
                    warnings: Vec::new(),
                    errors: vec![err],
                    updated_icon: None,
                });
            }
        }
        return;
    }

    let total = paths.len();
    let mut ctx = BatchImportContext::new(assets_root);
    let mut imported_count = 0usize;
    let mut last_summary = String::new();
    let mut warnings = Vec::new();
    let mut errors = Vec::new();
    let mut updated_icon = None;

    for (idx, path) in paths.iter().enumerate() {
        let label = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("asset")
            .to_string();
        let _ = tx.send(AsyncImportEvent::Progress {
            origin_project_root: origin_root_buf.clone(),
            origin_project_session_id,
            done: idx,
            total,
            label,
        });

        let is_psd = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("psd"));

        let res = match kind {
            ImportJobKind::Textures(category) => {
                if is_psd {
                    import_psd(assets_root, path, false)
                } else {
                    let opts = TextureImportOptions {
                        category,
                        target_subdir: None,
                        custom_id: None,
                    };
                    import_texture_with_ctx(&mut ctx, path, &opts)
                }
            }
            ImportJobKind::Characters => {
                if is_psd {
                    import_psd(assets_root, path, true)
                } else {
                    import_character_bundle_with_ctx(&mut ctx, path, false)
                }
            }
            ImportJobKind::Audio(category) => {
                let opts = AudioImportOptions {
                    category: Some(category),
                    target_subdir: None,
                    custom_id: None,
                };
                import_audio(assets_root, path, &opts)
            }
            ImportJobKind::Movies => import_movie(assets_root, path),
            ImportJobKind::Fonts => import_font(assets_root, path),
            ImportJobKind::Localization => import_localization_csv(assets_root, path),
            ImportJobKind::Icon => copy_project_icon_file(assets_root, path),
            ImportJobKind::FolderRecursive { .. } => unreachable!(),
        };

        match res {
            Ok(report) => {
                if report.kind == AssetImportKind::Icon
                    && let Some(first_id) = report.asset_ids.first()
                {
                    updated_icon = Some(first_id.clone());
                }
                last_summary = report.summary_line();
                warnings.extend(report.warnings);
                imported_count += 1;
            }
            Err(err) => {
                errors.push(err);
            }
        }
    }

    let summary = if errors.is_empty() {
        if imported_count == 1 {
            last_summary
        } else {
            format!("Imported {imported_count} assets")
        }
    } else if imported_count > 0 {
        format!(
            "Imported {imported_count} ({} error(s): {})",
            errors.len(),
            errors[0]
        )
    } else {
        format!("Import error: {}", errors[0])
    };

    let _ = tx.send(AsyncImportEvent::Finished {
        origin_project_root: origin_root_buf,
        origin_project_session_id,
        tab_after,
        summary,
        warnings,
        errors,
        updated_icon,
    });
}

#[cfg(test)]
pub(crate) fn queue_test_finished_icon_import_event(
    world: &mut World,
    origin_project_root: PathBuf,
    origin_project_session_id: u64,
    updated_icon: Option<String>,
    summary: &str,
) {
    let (tx, rx) = crossbeam_channel::unbounded::<AsyncImportEvent>();
    let _ = tx.send(AsyncImportEvent::Finished {
        origin_project_root: origin_project_root.clone(),
        origin_project_session_id,
        tab_after: Some(AssetTab::Data),
        summary: summary.to_string(),
        warnings: Vec::new(),
        errors: Vec::new(),
        updated_icon,
    });
    drop(tx);
    let mut worker = world.resource_mut::<AsyncAssetImportWorker>();
    worker.active_rx = Some(rx);
    worker.active_origin = Some(ActiveImportJobOrigin {
        project_root: origin_project_root,
        project_session_id: origin_project_session_id,
    });
}

#[allow(clippy::too_many_arguments)]
fn poll_async_asset_import(
    mut worker: ResMut<AsyncAssetImportWorker>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<AssetBrowserState>,
    mut settings_panel: Option<ResMut<crate::ui::project_settings_panel::ProjectSettingsPanelState>>,
    mut script_editor: Option<ResMut<crate::ui::script_editor::ScriptEditorState>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let mut events = Vec::new();
    let mut disconnected = false;
    if let Some(rx) = &worker.active_rx {
        loop {
            match rx.try_recv() {
                Ok(ev) => events.push(ev),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
    }

    if events.is_empty() {
        if disconnected {
            let matches_active = worker.active_origin.as_ref().is_some_and(|origin| {
                origin.project_session_id == project.session_id
                    && origin.project_root == project.root
            });
            worker.active_rx = None;
            worker.active_origin = None;
            project.async_busy = false;
            if matches_active {
                state.dirty = true;
                redraw.write(RequestRedraw);
            }
        }
        return;
    }

    let mut finished_event = None;
    for ev in events {
        match ev {
            AsyncImportEvent::Progress {
                origin_project_root,
                origin_project_session_id,
                done,
                total,
                label,
            } => {
                if origin_project_session_id == project.session_id
                    && origin_project_root == project.root
                {
                    state.status_message = if total > 0 {
                        format!("Importing {}/{total}: {label}", (done + 1).min(total))
                    } else {
                        format!("Importing: {label}")
                    };
                    state.status_is_error = false;
                    state.dirty = true;
                    redraw.write(RequestRedraw);
                }
            }
            fin @ AsyncImportEvent::Finished { .. } => {
                finished_event = Some(fin);
            }
        }
    }

    if let Some(AsyncImportEvent::Finished {
        origin_project_root,
        origin_project_session_id,
        tab_after,
        summary,
        warnings,
        mut errors,
        updated_icon,
    }) = finished_event
    {
        worker.active_rx = None;
        worker.active_origin = None;
        project.async_busy = false;

        // P1-G guard: if the user switched to another project (or reopened a fresh session) while
        // the background import worker was running, discard stale completion effects so we never
        // mutate the newly opened project's `settings.hson`, `settings_icon`, Undo stack, or catalog.
        if origin_project_session_id != project.session_id || origin_project_root != project.root {
            state.dirty = true;
            redraw.write(RequestRedraw);
            return;
        }

        if let Some(icon) = updated_icon
            && let Err(err) = crate::ui::project_settings_panel::commit_imported_project_icon(
                &mut project,
                settings_panel.as_deref_mut(),
                script_editor.as_deref_mut(),
                &icon,
            )
        {
            errors.push(err);
        }

        // Refresh catalog and diagnostics ONCE at the end of the entire batch.
        project.refresh_assets();
        project.run_diagnostics();
        project.log_info(summary.clone());
        for w in &warnings {
            project.log_warn(format!("Import warning: {w}"));
        }
        for e in &errors {
            project.log_error(format!("Asset import failed: {e}"));
        }
        project.bump();

        if errors.is_empty()
            && let Some(tab) = tab_after
        {
            state.active_tab = tab;
        }
        state.status_message = summary;
        state.status_is_error = !errors.is_empty();
        state.dirty = true;
        redraw.write(RequestRedraw);
    }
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
            &[
                "texture.hson",
                "png",
                "jpg",
                "jpeg",
                "webp",
                "bmp",
                "tga",
                "psd",
            ],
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

fn on_import_voice_clicked(
    _: On<Activate>,
    mut file_dialog: MessageWriter<OpenFileDialogRequest>,
) {
    file_dialog.write(OpenFileDialogRequest {
        title: "Import Voice (.voice.hson, .voices.hson, or Audio)".to_string(),
        mode: FileDialogMode::OpenFiles,
        initial_dir: None,
        filters: vec![FileDialogFilter::new(
            "Voice & Audio",
            &[
                "voices.hson",
                "voice.hson",
                "ogg",
                "wav",
                "flac",
                "mp3",
                "opus",
            ],
        )],
        purpose: FileDialogPurpose::AssetImportVoice,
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
        filters: vec![FileDialogFilter::new(
            "Fonts",
            &["font.hson", "ttf", "otf", "ttc"],
        )],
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
            &[
                "movie.hson",
                "webm",
                "mkv",
                "webma",
                "mkva",
                "mp4",
                "mov",
                "m4v",
            ],
        )],
        purpose: FileDialogPurpose::AssetImportMovie,
    });
}

fn on_import_localization_clicked(
    _: On<Activate>,
    mut file_dialog: MessageWriter<OpenFileDialogRequest>,
) {
    file_dialog.write(OpenFileDialogRequest {
        title: "Import Localization Catalog (.csv)".to_string(),
        mode: FileDialogMode::OpenFile,
        initial_dir: None,
        filters: vec![FileDialogFilter::new("Localization CSV", &["csv"])],
        purpose: FileDialogPurpose::AssetImportLocalization,
    });
}

fn on_import_icon_clicked(
    _: On<Activate>,
    mut file_dialog: MessageWriter<OpenFileDialogRequest>,
) {
    file_dialog.write(OpenFileDialogRequest {
        title: "Import Project Icon (.png, .ico, .icns)".to_string(),
        mode: FileDialogMode::OpenFile,
        initial_dir: None,
        filters: vec![FileDialogFilter::new(
            "Icon Images",
            &["png", "ico", "icns", "webp", "jpg", "jpeg"],
        )],
        purpose: FileDialogPurpose::AssetImportIcon,
    });
}

fn handle_asset_browser_file_dialog_results(
    mut results: MessageReader<FileDialogResult>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<AssetBrowserState>,
    mut worker: ResMut<AsyncAssetImportWorker>,
) {
    for res in results.read() {
        let paths = res.paths.clone();
        match res.purpose {
            FileDialogPurpose::AssetImportTexture => {
                let category = state.raw_texture_category;
                start_async_import(
                    paths,
                    ImportJobKind::Textures(category),
                    Some(AssetTab::Textures),
                    &mut project,
                    &mut state,
                    &mut worker,
                );
            }
            FileDialogPurpose::AssetImportCharacter => {
                start_async_import(
                    paths,
                    ImportJobKind::Characters,
                    Some(AssetTab::Characters),
                    &mut project,
                    &mut state,
                    &mut worker,
                );
            }
            FileDialogPurpose::AssetImportBgm => {
                start_async_import(
                    paths,
                    ImportJobKind::Audio(AudioCategory::Music),
                    Some(AssetTab::Music),
                    &mut project,
                    &mut state,
                    &mut worker,
                );
            }
            FileDialogPurpose::AssetImportSfx => {
                start_async_import(
                    paths,
                    ImportJobKind::Audio(AudioCategory::Sfx),
                    Some(AssetTab::Sfx),
                    &mut project,
                    &mut state,
                    &mut worker,
                );
            }
            FileDialogPurpose::AssetImportVoice => {
                start_async_import(
                    paths,
                    ImportJobKind::Audio(AudioCategory::Voice),
                    Some(AssetTab::Voices),
                    &mut project,
                    &mut state,
                    &mut worker,
                );
            }
            FileDialogPurpose::AssetImportMovie => {
                start_async_import(
                    paths,
                    ImportJobKind::Movies,
                    Some(AssetTab::Movies),
                    &mut project,
                    &mut state,
                    &mut worker,
                );
            }
            FileDialogPurpose::AssetImportFont => {
                start_async_import(
                    paths,
                    ImportJobKind::Fonts,
                    Some(AssetTab::Fonts),
                    &mut project,
                    &mut state,
                    &mut worker,
                );
            }
            FileDialogPurpose::AssetImportLocalization => {
                start_async_import(
                    paths,
                    ImportJobKind::Localization,
                    Some(AssetTab::Data),
                    &mut project,
                    &mut state,
                    &mut worker,
                );
            }
            FileDialogPurpose::AssetImportIcon => {
                start_async_import(
                    paths,
                    ImportJobKind::Icon,
                    Some(AssetTab::Data),
                    &mut project,
                    &mut state,
                    &mut worker,
                );
            }
            FileDialogPurpose::AssetImportFolder => {
                let category = state.raw_texture_category;
                start_async_import(
                    paths,
                    ImportJobKind::FolderRecursive {
                        default_texture_category: category,
                    },
                    None,
                    &mut project,
                    &mut state,
                    &mut worker,
                );
            }
            _ => {}
        }
    }
}

fn count_project_data_items(project: &EditorProject) -> usize {
    let mut n = 0usize;
    if project.root.join("localization.csv").is_file() {
        n += 1;
    }
    if project
        .settings_icon
        .as_deref()
        .is_some_and(|rel| !rel.trim().is_empty())
    {
        n += 1;
    }
    n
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
    let data_count = count_project_data_items(&project);
    let total_count = catalog.characters.len()
        + standalone_tex_count
        + catalog.music.len()
        + catalog.sfx.len()
        + catalog.voices.len()
        + catalog.movies.len()
        + project.assets.fonts.len()
        + data_count;

    if let Ok(mut badge) = q_badge.single_mut() {
        badge.0 = total_count.to_string();
    }

    if let Ok((mut status_text, mut status_color)) = q_status.single_mut() {
        status_text.0 = state.status_message.clone();
        status_color.0 = if state.status_is_error {
            colors::ERROR_RED
        } else if project.async_busy {
            colors::PAUSE_AMBER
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
                AssetTab::Voices => catalog.voices.len(),
                AssetTab::Movies => catalog.movies.len(),
                AssetTab::Fonts => project.assets.fonts.len(),
                AssetTab::Data => data_count,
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
                if rendered >= MAX_VISIBLE_ROWS {
                    truncated_total += 1;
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
            // Raw texture import category selector chips (`bg`, `ui`, `char`, `still`, `transition`)
            let cat_strip = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        flex_wrap: FlexWrap::Wrap,
                        align_items: AlignItems::Center,
                        column_gap: px(3),
                        row_gap: px(3),
                        margin: UiRect::bottom(px(3)),
                    }
                    Children [
                        Text("Import as:")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(9.5),
                        }
                        TextColor({colors::TEXT_MUTED})
                    ]
                })
                .id();
            for &(cat, label) in RAW_TEXTURE_CATEGORIES {
                let active = state.raw_texture_category == cat;
                let bg = if active {
                    colors::TAB_ACTIVE_BG
                } else {
                    colors::GRAPH_PORT_BG.with_alpha(0.6)
                };
                let border = if active {
                    colors::TAB_ACTIVE_BORDER
                } else {
                    colors::PANEL_BORDER
                };
                let fg = if active {
                    colors::TEXT_PRIMARY
                } else {
                    colors::TEXT_MUTED
                };
                let chip = commands
                    .spawn_scene(bsn! {
                        Node {
                            padding: UiRect::axes(px(5), px(1)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(4)),
                        }
                        BackgroundColor({bg})
                        BorderColor::all(border)
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        Children [
                            Text({label.to_string()})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(9.5),
                            }
                            TextColor({fg})
                            Pickable::IGNORE
                        ]
                    })
                    .insert(RawTextureCategoryChip(cat))
                    .observe(on_raw_texture_category_clicked)
                    .id();
                commands.entity(cat_strip).add_child(chip);
            }
            commands.entity(body_entity).add_child(cat_strip);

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
                            @PetalsButton {
                                @caption: bsn! { @petals_caption({toggle_label}) },
                                @variant: PetalsButtonVariant::Plain,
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
        AssetTab::Voices => {
            for entry in &catalog.voices {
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
                    Icon::Mic,
                    Color::srgb(0.95, 0.58, 0.72),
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
                if rendered >= MAX_VISIBLE_ROWS {
                    truncated_total += 1;
                    continue;
                }
                let lower = mov.source_path.to_ascii_lowercase();
                let is_alpha_matte = lower.ends_with(".webma") || lower.ends_with(".mkva");
                let (tag, action) = if is_alpha_matte {
                    let layout = find_movie_alpha_layout(&project.root, &mov.id)
                        .unwrap_or_else(|| "vertical".to_string());
                    (
                        format!("{} · alpha: {layout} (click to toggle)", mov.source_path),
                        Some(AssetPreviewAction::ToggleMovieLayout {
                            movie_id: mov.id.clone(),
                            layout,
                        }),
                    )
                } else if lower.ends_with(".mp4")
                    || lower.ends_with(".mov")
                    || lower.ends_with(".m4v")
                {
                    (
                        format!("{} · HW preview (AV1 on Build)", mov.source_path),
                        None,
                    )
                } else {
                    (mov.source_path.clone(), None)
                };
                let row = spawn_asset_row(
                    &mut commands,
                    Icon::Film,
                    Color::srgb(0.84, 0.56, 0.98),
                    mov.id.clone(),
                    tag,
                    action,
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
                if rendered >= MAX_VISIBLE_ROWS {
                    truncated_total += 1;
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
        AssetTab::Data => {
            let loc_path = project.root.join("localization.csv");
            if loc_path.is_file()
                && (query.is_empty() || "localization.csv".contains(&query))
            {
                let subtitle = summarize_csv_file(&loc_path);
                let row = spawn_asset_row(
                    &mut commands,
                    Icon::Languages,
                    Color::srgb(0.45, 0.84, 0.60),
                    "localization.csv".to_string(),
                    subtitle,
                    None,
                );
                commands.entity(body_entity).add_child(row);
                rendered += 1;
            }

            if let Some(icon_rel) = project
                .settings_icon
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                && (query.is_empty()
                    || "icon".contains(&query)
                    || icon_rel.to_ascii_lowercase().contains(&query))
            {
                let exists = project.root.join(icon_rel).is_file();
                let subtitle = if exists {
                    format!("Project icon · {icon_rel}")
                } else {
                    format!("Missing icon file: {icon_rel}")
                };
                let row = spawn_asset_row(
                    &mut commands,
                    Icon::Star,
                    Color::srgb(0.95, 0.78, 0.34),
                    icon_rel.to_string(),
                    subtitle,
                    None,
                );
                commands.entity(body_entity).add_child(row);
                rendered += 1;
            }

            // Quick action row inside Data tab for importing Localization / Icon directly.
            let actions_row = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        flex_wrap: FlexWrap::Wrap,
                        column_gap: px(4),
                        row_gap: px(4),
                        margin: UiRect::top(px(4)),
                    }
                    Children [
                        @PetalsButton {
                            @caption: bsn! { @petals_caption("+ Localization") },
                            @variant: PetalsButtonVariant::Normal,
                        }
                        on(on_import_localization_clicked)
                        --
                        @PetalsButton {
                            @caption: bsn! { @petals_caption("+ Icon") },
                            @variant: PetalsButtonVariant::Normal,
                        }
                        on(on_import_icon_clicked)
                    ]
                })
                .id();
            commands.entity(body_entity).add_child(actions_row);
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

fn summarize_csv_file(path: &Path) -> String {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return "Localization CSV".to_string();
    };
    let mut lines = raw.lines().filter(|l| !l.trim().is_empty());
    let Some(header) = lines.next() else {
        return "Empty CSV".to_string();
    };
    let cols = header.split(',').count();
    let rows = lines.count();
    format!("{rows} row(s) · {cols} column(s)")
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
        Some(AssetPreviewAction::ToggleMovieLayout { layout, .. }) => {
            if layout.eq_ignore_ascii_case("horizontal") {
                "Alpha: H"
            } else {
                "Alpha: V"
            }
        }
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
