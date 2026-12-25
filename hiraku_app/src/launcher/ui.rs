//! Bevy UI view and interaction handlers for the Hiraku launcher.
use std::{collections::HashMap, sync::Arc, time::Duration};

use bevy::{
    camera::visibility::RenderLayers,
    input::{
        mouse::{MouseScrollUnit, MouseWheel},
        touch::TouchPhase,
    },
    picking::pointer::{PointerButton, PointerId},
    prelude::*,
    text::{FontSource, FontWeight},
    window::{PrimaryWindow, RequestRedraw, WindowEvent},
};

use crate::{
    logging::{
        LogFileContent, LogFileEntry, MAX_LOG_PREVIEW_BYTES, clear_old_log_files_in,
        current_log_file, delete_log_file, list_log_files_in, logs_dir, read_log_file_preview,
    },
    platform::redraw::HostWaker,
};

use super::{
    LaunchTarget, LauncherBridge, PendingLaunch, PickerIntent, SafeAreaInsets,
    icons::{LauncherIcons, decode_game_icon},
    library::{
        ImportProgress, LibraryEntry, delete_library_entry, format_byte_size, library_dir,
        scan_library,
    },
};

const LAUNCHER_LAYER: usize = 30;

const CARD_WIDTH: f32 = 184.0;
const CARD_HEIGHT: f32 = 236.0;
const CARD_PADDING: f32 = 12.0;
const CARD_RADIUS: f32 = 14.0;
const ICON_BOX_SIZE: f32 = 160.0;
const LONG_PRESS_DURATION: Duration = Duration::from_millis(420);
const DRAG_CANCEL_THRESHOLD_PX: f32 = 12.0;

// Theme palette
const BG_ROOT: Color = Color::srgb(0.071, 0.078, 0.102);
const BG_HEADER: Color = Color::srgb(0.094, 0.106, 0.137);
const BG_CARD: Color = Color::srgb(0.110, 0.125, 0.165);
const BG_CARD_HOVER: Color = Color::srgb(0.145, 0.165, 0.220);
const BG_CARD_PRESSED: Color = Color::srgb(0.175, 0.200, 0.265);
const BG_ICON_FRAME: Color = Color::srgb(0.078, 0.090, 0.122);
const BG_BUTTON: Color = Color::srgb(0.137, 0.157, 0.212);
const BG_BUTTON_HOVER: Color = Color::srgb(0.184, 0.212, 0.286);
const BG_BUTTON_PRIMARY: Color = Color::srgb(0.184, 0.435, 0.929);
const BG_BUTTON_PRIMARY_HOVER: Color = Color::srgb(0.247, 0.494, 0.969);
const BG_BUTTON_DANGER: Color = Color::srgb(0.765, 0.235, 0.255);
const BG_BUTTON_DANGER_HOVER: Color = Color::srgb(0.860, 0.285, 0.305);
const BG_BUTTON_DANGER_CONFIRM: Color = Color::srgb(0.890, 0.180, 0.200);
const BG_MODAL: Color = Color::srgb(0.114, 0.129, 0.173);
const BG_BACKDROP: Color = Color::srgba(0.0, 0.0, 0.0, 0.58);
const BG_DROP_OVERLAY: Color = Color::srgba(0.11, 0.24, 0.52, 0.45);
const BG_ERROR: Color = Color::srgba(0.55, 0.13, 0.16, 0.95);
const BORDER_SUBTLE: Color = Color::srgb(0.169, 0.192, 0.255);
const BORDER_HOVER: Color = Color::srgb(0.302, 0.365, 0.510);
const BORDER_ACCENT: Color = Color::srgb(0.33, 0.57, 1.0);
const TEXT_PRIMARY: Color = Color::srgb(0.945, 0.957, 0.980);
const TEXT_MUTED: Color = Color::srgb(0.600, 0.647, 0.745);
const ICON_PLACEHOLDER_TINT: Color = Color::srgb(0.365, 0.412, 0.510);

#[derive(Component)]
pub(crate) struct LauncherCamera;

#[derive(Component)]
pub(crate) struct LauncherRoot;

#[derive(Component)]
pub(super) struct LauncherContentHost;

#[derive(Component)]
pub(super) struct LauncherScrollArea;

#[derive(Component)]
pub(super) struct LogViewerScrollArea;

#[derive(Component)]
struct LogsButtonNode;

#[derive(Component)]
struct LogViewerModalNode;

#[derive(Component)]
struct GameCardNode {
    entry_id: String,
}

#[derive(Component)]
struct ActionButtonStyle {
    normal: Color,
    hovered: Color,
}

#[derive(Component)]
pub(super) struct ProgressFillNode;

#[derive(Component)]
pub(super) struct ProgressTextNode;

const BG_POPUP_ITEM_HOVER: Color = Color::srgb(0.184, 0.212, 0.286);
const BG_POPUP_DANGER_HOVER: Color = Color::srgba(0.82, 0.22, 0.25, 0.24);
const TEXT_DANGER: Color = Color::srgb(0.97, 0.45, 0.47);
const TEXT_WARN: Color = Color::srgb(0.96, 0.78, 0.36);
const BG_BADGE_ACCENT: Color = Color::srgba(0.184, 0.435, 0.929, 0.24);
const BG_LOG_SURFACE: Color = Color::srgb(0.063, 0.071, 0.094);
const POPUP_MENU_WIDTH: f32 = 216.0;
const POPUP_MENU_ESTIMATED_HEIGHT: f32 = 132.0;
const POPUP_EDGE_MARGIN: f32 = 8.0;

#[derive(Clone, Copy, Debug)]
pub(crate) enum ContextMenuStyle {
    Popup { anchor: Vec2 },
    TouchSheet,
}

#[derive(Clone, Debug)]
pub(crate) struct ActiveContextMenu {
    pub(crate) entry_id: String,
    pub(crate) confirming_delete: bool,
    pub(crate) style: ContextMenuStyle,
}

#[derive(Clone, Debug)]
struct LongPressTracker {
    entry_id: String,
    pointer: PointerId,
    start_pos: Vec2,
    elapsed: Duration,
    triggered: bool,
}

#[derive(Default)]
pub(crate) struct TouchScrollState {
    active_id: Option<u64>,
    last_y: f32,
    dragging: bool,
    suppress_touch_id: Option<u64>,
}

#[derive(Clone, Debug)]
pub(crate) struct OpenedLogFile {
    pub(crate) entry: LogFileEntry,
    pub(crate) content: Result<LogFileContent, String>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct LogViewerState {
    pub(crate) files: Vec<LogFileEntry>,
    pub(crate) opened: Option<OpenedLogFile>,
    pub(crate) status_note: Option<String>,
}

impl LogViewerState {
    pub(crate) fn open_default() -> Self {
        let current = current_log_file();
        let files = list_log_files_in(&logs_dir(), current.as_deref());
        Self {
            files,
            opened: None,
            status_note: None,
        }
    }

    pub(crate) fn refresh_list(&mut self) {
        let current = current_log_file();
        self.files = list_log_files_in(&logs_dir(), current.as_deref());
    }

    pub(crate) fn open_file(&mut self, entry: LogFileEntry) {
        let content = read_log_file_preview(&entry.path, MAX_LOG_PREVIEW_BYTES);
        self.opened = Some(OpenedLogFile { entry, content });
        self.status_note = None;
    }

    pub(crate) fn refresh_opened(&mut self) {
        self.refresh_list();
        if let Some(opened) = &mut self.opened {
            if let Some(updated) = self.files.iter().find(|f| f.path == opened.entry.path) {
                opened.entry = updated.clone();
            }
            opened.content = read_log_file_preview(&opened.entry.path, MAX_LOG_PREVIEW_BYTES);
        }
    }
}

#[derive(Resource, Default)]
pub(crate) struct LauncherState {
    pub(crate) entries: Vec<LibraryEntry>,
    pub(crate) icon_handles: HashMap<String, Handle<Image>>,
    pub(crate) active_menu: Option<ActiveContextMenu>,
    pub(crate) log_viewer: Option<LogViewerState>,
    pub(crate) importing: Option<Arc<ImportProgress>>,
    pub(crate) progress_tick: u64,
    pub(crate) error_message: Option<String>,
    pub(crate) drag_hovering: bool,
    pub(crate) dirty: bool,
    long_press: Option<LongPressTracker>,
    suppress_next_click_for: Option<String>,
    touch_scroll: TouchScrollState,
    applied_insets: SafeAreaInsets,
}

impl LauncherState {
    pub(crate) fn reset_transient(&mut self) {
        self.active_menu = None;
        self.log_viewer = None;
        self.error_message = None;
        self.drag_hovering = false;
        self.long_press = None;
        self.suppress_next_click_for = None;
        self.touch_scroll = TouchScrollState::default();
        self.dirty = false;
    }

    pub(crate) fn reload_library(&mut self, images: &mut Assets<Image>) {
        self.entries = scan_library(&library_dir());
        self.icon_handles.clear();
        for entry in &self.entries {
            if let Some(bytes) = &entry.icon_bytes
                && let Some(handle) = decode_game_icon(images, bytes)
            {
                self.icon_handles.insert(entry.entry_id.clone(), handle);
            }
        }
        if let Some(menu) = &self.active_menu
            && !self.entries.iter().any(|e| e.entry_id == menu.entry_id)
        {
            self.active_menu = None;
        }
        self.dirty = true;
    }

    fn entry_by_id(&self, entry_id: &str) -> Option<&LibraryEntry> {
        self.entries.iter().find(|entry| entry.entry_id == entry_id)
    }
}

/// Keeps the iOS-only bundled CJK fallback font alive in `Assets<Font>` so
/// Bevy's `FontCx` retains `"Noto Sans SC"` even across game launches.
#[derive(Resource, Default)]
pub(crate) struct LauncherBundledFont(#[allow(dead_code)] Option<Handle<Font>>);

#[cfg(target_os = "ios")]
const IOS_BUNDLED_FONT_FILE: &str = "NotoSansSC-VariableFont_wght.ttf";

#[cfg(target_os = "ios")]
fn ensure_ios_bundled_font(fonts: &mut Assets<Font>, bundled: &mut LauncherBundledFont) {
    if bundled.0.is_some() {
        return;
    }
    let Some(bundle_dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(std::path::Path::to_path_buf))
    else {
        warn!("Could not resolve iOS app bundle directory for fallback font");
        return;
    };
    let font_path = bundle_dir.join(IOS_BUNDLED_FONT_FILE);
    match std::fs::read(&font_path) {
        Ok(bytes) => {
            let handle = fonts.add(Font::from_bytes(bytes));
            info!(
                "Loaded iOS launcher fallback font from {}",
                font_path.display()
            );
            bundled.0 = Some(handle);
        }
        Err(err) => {
            warn!(
                "Failed to read iOS bundled launcher font {}: {err}",
                font_path.display()
            );
        }
    }
}

fn ui_font(size: f32, weight: FontWeight) -> TextFont {
    #[cfg(target_os = "ios")]
    let font = FontSource::families("system-ui, 'Noto Sans SC', sans-serif");
    #[cfg(not(target_os = "ios"))]
    let font = FontSource::system_ui();
    TextFont {
        font,
        font_size: FontSize::Px(size),
        weight,
        ..default()
    }
}

pub(crate) fn setup_launcher(world: &mut World) {
    // Ensure re-entry never duplicates the launcher camera or root UI tree.
    let stale: Vec<Entity> = world
        .query_filtered::<Entity, Or<(With<LauncherRoot>, With<LauncherCamera>)>>()
        .iter(world)
        .collect();
    for entity in stale {
        if let Ok(entity_mut) = world.get_entity_mut(entity) {
            entity_mut.despawn();
        }
    }

    #[cfg(target_os = "ios")]
    if world.contains_resource::<LauncherBundledFont>() {
        world.resource_scope(|world, mut bundled_font: Mut<LauncherBundledFont>| {
            if let Some(mut fonts) = world.get_resource_mut::<Assets<Font>>() {
                ensure_ios_bundled_font(&mut fonts, &mut bundled_font);
            }
        });
    }

    let icons = if let Some(existing) = world.get_resource::<LauncherIcons>() {
        existing.clone()
    } else if let Some(mut images) = world.get_resource_mut::<Assets<Image>>() {
        let loaded = LauncherIcons::load(&mut images);
        world.insert_resource(loaded.clone());
        loaded
    } else {
        return;
    };

    let insets = world
        .get_resource::<SafeAreaInsets>()
        .copied()
        .unwrap_or_default();

    if world.contains_resource::<LauncherState>() {
        world.resource_scope(|world, mut state: Mut<LauncherState>| {
            if let Some(mut images) = world.get_resource_mut::<Assets<Image>>() {
                state.reload_library(&mut images);
            }
            state.applied_insets = insets;
            state.dirty = false;
        });
    }

    let content_size = content_viewport_size_from_world(world, insets);

    if world.contains_resource::<LauncherState>() {
        world.resource_scope(|world, state: Mut<LauncherState>| {
            let mut commands = world.commands();
            spawn_launcher_shell(&mut commands, &state, &icons, insets, content_size);
        });
        world.flush();
    }
}

fn spawn_launcher_shell(
    commands: &mut Commands,
    state: &LauncherState,
    icons: &LauncherIcons,
    insets: SafeAreaInsets,
    content_size: Vec2,
) {
    let layer = RenderLayers::layer(LAUNCHER_LAYER);
    commands.spawn((
        LauncherCamera,
        IsDefaultUiCamera,
        Camera2d,
        Camera {
            order: 10,
            clear_color: ClearColorConfig::Custom(BG_ROOT),
            ..default()
        },
        layer,
    ));

    let root = commands
        .spawn((
            LauncherRoot,
            Node {
                width: percent(100.0),
                height: percent(100.0),
                flex_direction: FlexDirection::Column,
                padding: insets_rect(insets),
                ..default()
            },
            BackgroundColor(BG_ROOT),
        ))
        .id();

    let host = commands
        .spawn((
            LauncherContentHost,
            Node {
                width: percent(100.0),
                height: percent(100.0),
                min_height: px(0.0),
                flex_direction: FlexDirection::Column,
                overflow: Overflow::clip(),
                ..default()
            },
        ))
        .id();
    commands.entity(root).add_child(host);

    build_launcher_content(commands, host, state, icons, insets, content_size);
}

fn content_viewport_size_from_world(world: &mut World, insets: SafeAreaInsets) -> Vec2 {
    let win = world
        .query_filtered::<&Window, With<PrimaryWindow>>()
        .iter(world)
        .next()
        .map(|w| Vec2::new(w.width(), w.height()))
        .unwrap_or(Vec2::new(1280.0, 720.0));
    Vec2::new(
        (win.x - insets.left.max(0.0) - insets.right.max(0.0)).max(1.0),
        (win.y - insets.top.max(0.0) - insets.bottom.max(0.0)).max(1.0),
    )
}

fn content_viewport_size(
    windows: &Query<&Window, With<PrimaryWindow>>,
    insets: SafeAreaInsets,
) -> Vec2 {
    let win = windows
        .iter()
        .next()
        .map(|w| Vec2::new(w.width(), w.height()))
        .unwrap_or(Vec2::new(1280.0, 720.0));
    Vec2::new(
        (win.x - insets.left.max(0.0) - insets.right.max(0.0)).max(1.0),
        (win.y - insets.top.max(0.0) - insets.bottom.max(0.0)).max(1.0),
    )
}

pub(crate) fn teardown_launcher(world: &mut World) {
    let entities: Vec<Entity> = world
        .query_filtered::<Entity, Or<(With<LauncherRoot>, With<LauncherCamera>)>>()
        .iter(world)
        .collect();
    for entity in entities {
        if let Ok(entity_mut) = world.get_entity_mut(entity) {
            entity_mut.despawn();
        }
    }
    if let Some(mut state) = world.get_resource_mut::<LauncherState>() {
        state.reset_transient();
    }
}

fn insets_rect(insets: SafeAreaInsets) -> UiRect {
    UiRect {
        top: px(insets.top.max(0.0)),
        right: px(insets.right.max(0.0)),
        bottom: px(insets.bottom.max(0.0)),
        left: px(insets.left.max(0.0)),
    }
}

pub(crate) fn sync_safe_area_padding(
    insets: Res<SafeAreaInsets>,
    mut state: ResMut<LauncherState>,
    mut roots: Query<&mut Node, With<LauncherRoot>>,
) {
    if state.applied_insets == *insets {
        return;
    }
    state.applied_insets = *insets;
    for mut node in &mut roots {
        node.padding = insets_rect(*insets);
    }
}

pub(crate) fn rebuild_launcher_view_if_dirty(
    mut commands: Commands,
    mut state: ResMut<LauncherState>,
    icons: Option<Res<LauncherIcons>>,
    insets: Res<SafeAreaInsets>,
    windows: Query<&Window, With<PrimaryWindow>>,
    hosts: Query<(Entity, Option<&Children>), With<LauncherContentHost>>,
    mut progress_fill: Query<&mut Node, With<ProgressFillNode>>,
    mut progress_text: Query<&mut Text, With<ProgressTextNode>>,
) {
    let Some(icons) = icons else {
        return;
    };

    if state.dirty {
        state.dirty = false;
        let Ok((host, children)) = hosts.single() else {
            return;
        };
        if let Some(children) = children {
            for child in children.iter() {
                commands.entity(child).despawn();
            }
        }
        let content_size = content_viewport_size(&windows, *insets);
        build_launcher_content(&mut commands, host, &state, &icons, *insets, content_size);
        return;
    }

    // Update live import progress bar without rebuilding the entire UI tree every frame.
    if let Some(progress) = &state.importing {
        let pct = (progress.fraction() * 100.0).clamp(0.0, 100.0);
        for mut node in &mut progress_fill {
            node.width = percent(pct);
        }
        let label = format!(
            "{} / {} ({:.0}%)",
            format_byte_size(progress.copied()),
            format_byte_size(progress.total()),
            pct
        );
        for mut text in &mut progress_text {
            if text.0 != label {
                text.0 = label.clone();
            }
        }
    }
}

fn build_launcher_content(
    commands: &mut Commands,
    host: Entity,
    state: &LauncherState,
    icons: &LauncherIcons,
    insets: SafeAreaInsets,
    content_size: Vec2,
) {
    if state.entries.is_empty() {
        // Empty library: omit the top header bar and place a unified Open | Import
        // control dead-center in the launcher viewport.
        let empty = commands
            .spawn(Node {
                width: percent(100.0),
                flex_grow: 1.0,
                padding: UiRect::all(px(24.0)),
                flex_direction: FlexDirection::Column,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                ..default()
            })
            .id();
        let centered_actions = spawn_centered_picker_bar(commands, icons);
        commands.entity(empty).add_child(centered_actions);
        commands.entity(host).add_child(empty);
    } else {
        // 1. Header bar: top-right "Open" and "Import" buttons with Lucide icons
        let header = commands
            .spawn((
                Node {
                    width: percent(100.0),
                    min_height: px(64.0),
                    padding: UiRect::axes(px(24.0), px(12.0)),
                    flex_direction: FlexDirection::Row,
                    justify_content: JustifyContent::FlexEnd,
                    align_items: AlignItems::Center,
                    border: UiRect::bottom(px(1.0)),
                    flex_shrink: 0.0,
                    ..default()
                },
                BackgroundColor(BG_HEADER),
                BorderColor::all(BORDER_SUBTLE),
            ))
            .id();

        let actions_row = commands
            .spawn(Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(10.0),
                ..default()
            })
            .id();

        let open_btn = spawn_header_button(
            commands,
            icons.external_link.clone(),
            "Open",
            BG_BUTTON,
            BG_BUTTON_HOVER,
            BORDER_SUBTLE,
            PickerIntent::Open,
        );
        let import_btn = spawn_header_button(
            commands,
            icons.circle_plus.clone(),
            "Import",
            BG_BUTTON_PRIMARY,
            BG_BUTTON_PRIMARY_HOVER,
            BG_BUTTON_PRIMARY,
            PickerIntent::Import,
        );
        commands
            .entity(actions_row)
            .add_children(&[open_btn, import_btn]);
        commands.entity(header).add_child(actions_row);
        commands.entity(host).add_child(header);

        // 2. Main scrollable game grid
        let scroll_area = commands
            .spawn((
                LauncherScrollArea,
                ScrollPosition::default(),
                Node {
                    width: percent(100.0),
                    flex_grow: 1.0,
                    flex_basis: px(0.0),
                    min_height: px(0.0),
                    flex_direction: FlexDirection::Column,
                    overflow: Overflow::scroll_y(),
                    ..default()
                },
            ))
            .id();

        let grid = commands
            .spawn(Node {
                width: percent(100.0),
                padding: UiRect {
                    left: px(24.0),
                    right: px(24.0),
                    top: px(24.0),
                    bottom: px(76.0),
                },
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                flex_shrink: 0.0,
                align_content: AlignContent::FlexStart,
                row_gap: px(18.0),
                column_gap: px(18.0),
                ..default()
            })
            .id();

        for entry in &state.entries {
            let icon = state.icon_handles.get(&entry.entry_id).cloned();
            let card = spawn_game_card(commands, entry, icon, icons.image_placeholder.clone());
            commands.entity(grid).add_child(card);
        }
        commands.entity(scroll_area).add_child(grid);
        commands.entity(host).add_child(scroll_area);
    }

    // 3. Floating bottom-right "Logs" entry button (accessible on desktop and mobile)
    let logs_btn = spawn_logs_button(commands);
    commands.entity(host).add_child(logs_btn);

    // 4. Error banner (dismissible, sits cleanly above the bottom-right Logs button)
    if let Some(error) = &state.error_message {
        let banner = commands
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(24.0),
                    right: px(24.0),
                    bottom: px(72.0),
                    padding: UiRect::axes(px(16.0), px(12.0)),
                    border_radius: BorderRadius::all(px(10.0)),
                    flex_direction: FlexDirection::Row,
                    justify_content: JustifyContent::SpaceBetween,
                    align_items: AlignItems::Center,
                    column_gap: px(12.0),
                    ..default()
                },
                BackgroundColor(BG_ERROR),
            ))
            .observe(|mut click: On<PointerClick>, mut state: ResMut<LauncherState>| {
                if click.button == PointerButton::Primary {
                    click.propagate(false);
                    state.error_message = None;
                    state.dirty = true;
                }
            })
            .id();
        let msg = commands
            .spawn((
                Text::new(error.clone()),
                ui_font(13.5, FontWeight::NORMAL),
                TextColor(TEXT_PRIMARY),
                Pickable::IGNORE,
            ))
            .id();
        let dismiss = commands
            .spawn((
                Text::new("Dismiss"),
                ui_font(13.0, FontWeight::SEMIBOLD),
                TextColor(TEXT_PRIMARY),
                Pickable::IGNORE,
            ))
            .id();
        commands.entity(banner).add_children(&[msg, dismiss]);
        commands.entity(host).add_child(banner);
    }

    // 4. Desktop drag-and-drop overlay
    if state.drag_hovering {
        let overlay = commands
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0.0),
                    right: px(0.0),
                    top: px(0.0),
                    bottom: px(0.0),
                    padding: UiRect::all(px(24.0)),
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    ..default()
                },
                BackgroundColor(BG_DROP_OVERLAY),
                Pickable::IGNORE,
            ))
            .id();
        let frame = commands
            .spawn((
                Node {
                    padding: UiRect::axes(px(32.0), px(24.0)),
                    border: UiRect::all(px(2.0)),
                    border_radius: BorderRadius::all(px(16.0)),
                    ..default()
                },
                BackgroundColor(BG_MODAL),
                BorderColor::all(BORDER_ACCENT),
                Pickable::IGNORE,
            ))
            .id();
        let label = commands
            .spawn((
                Text::new("Drop .hdp file to open"),
                ui_font(18.0, FontWeight::SEMIBOLD),
                TextColor(TEXT_PRIMARY),
                Pickable::IGNORE,
            ))
            .id();
        commands.entity(frame).add_child(label);
        commands.entity(overlay).add_child(frame);
        commands.entity(host).add_child(overlay);
    }

    // 5. Secondary menu: desktop popup at cursor for mouse right-click,
    //    or touch-friendly modal action sheet for touch long-press.
    if let Some(menu) = &state.active_menu
        && let Some(entry) = state.entry_by_id(&menu.entry_id)
    {
        let overlay = match menu.style {
            ContextMenuStyle::Popup { anchor } => {
                let local_anchor = Vec2::new(
                    anchor.x - insets.left.max(0.0),
                    anchor.y - insets.top.max(0.0),
                );
                spawn_popup_context_menu(
                    commands,
                    entry,
                    local_anchor,
                    content_size,
                    menu.confirming_delete,
                    icons,
                )
            }
            ContextMenuStyle::TouchSheet => {
                let icon = state.icon_handles.get(&entry.entry_id).cloned();
                spawn_context_menu_modal(commands, entry, icon, menu.confirming_delete, icons)
            }
        };
        commands.entity(host).add_child(overlay);
    }

    // 6. Active import progress modal
    if let Some(progress) = &state.importing {
        let modal = spawn_import_modal(commands, progress);
        commands.entity(host).add_child(modal);
    }

    // 7. Log files list & content viewer modal
    if let Some(viewer) = &state.log_viewer {
        let modal = spawn_log_viewer_modal(commands, viewer);
        commands.entity(host).add_child(modal);
    }
}

fn spawn_logs_button(commands: &mut Commands) -> Entity {
    let button = commands
        .spawn((
            LogsButtonNode,
            Node {
                position_type: PositionType::Absolute,
                right: px(20.0),
                bottom: px(20.0),
                height: px(40.0),
                min_width: px(74.0),
                padding: UiRect::axes(px(16.0), px(8.0)),
                border: UiRect::all(px(1.0)),
                border_radius: BorderRadius::all(px(10.0)),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                ..default()
            },
            BackgroundColor(BG_BUTTON),
            BorderColor::all(BORDER_SUBTLE),
            ActionButtonStyle {
                normal: BG_BUTTON,
                hovered: BG_BUTTON_HOVER,
            },
        ))
        .observe(on_button_over)
        .observe(on_button_out)
        .observe(
            |mut click: On<PointerClick>,
             mut state: ResMut<LauncherState>,
             mut redraw: MessageWriter<RequestRedraw>| {
                if click.button != PointerButton::Primary || state.importing.is_some() {
                    return;
                }
                click.propagate(false);
                state.active_menu = None;
                state.log_viewer = Some(LogViewerState::open_default());
                state.dirty = true;
                redraw.write(RequestRedraw);
            },
        )
        .id();

    let label = commands
        .spawn((
            Text::new("Logs"),
            ui_font(14.0, FontWeight::MEDIUM),
            TextColor(TEXT_PRIMARY),
            Pickable::IGNORE,
        ))
        .id();
    commands.entity(button).add_child(label);
    button
}

fn spawn_modal_action_button(
    commands: &mut Commands,
    label: &str,
    bg: Color,
    bg_hover: Color,
    border: Color,
    text_color: Color,
) -> Entity {
    let btn = commands
        .spawn((
            Node {
                height: px(34.0),
                padding: UiRect::axes(px(12.0), px(6.0)),
                border: UiRect::all(px(1.0)),
                border_radius: BorderRadius::all(px(8.0)),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                flex_shrink: 0.0,
                ..default()
            },
            BackgroundColor(bg),
            BorderColor::all(border),
            ActionButtonStyle {
                normal: bg,
                hovered: bg_hover,
            },
        ))
        .observe(on_button_over)
        .observe(on_button_out)
        .id();
    let txt = commands
        .spawn((
            Text::new(label.to_string()),
            ui_font(13.0, FontWeight::MEDIUM),
            TextColor(text_color),
            Pickable::IGNORE,
        ))
        .id();
    commands.entity(btn).add_child(txt);
    btn
}

fn spawn_log_viewer_modal(commands: &mut Commands, viewer: &LogViewerState) -> Entity {
    let backdrop = commands
        .spawn((
            LogViewerModalNode,
            Node {
                position_type: PositionType::Absolute,
                left: px(0.0),
                right: px(0.0),
                top: px(0.0),
                bottom: px(0.0),
                padding: UiRect::all(px(16.0)),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                ..default()
            },
            BackgroundColor(BG_BACKDROP),
        ))
        .observe(
            |mut click: On<PointerClick>,
             mut state: ResMut<LauncherState>,
             mut redraw: MessageWriter<RequestRedraw>| {
                if click.button == PointerButton::Primary {
                    click.propagate(false);
                    state.log_viewer = None;
                    state.dirty = true;
                    redraw.write(RequestRedraw);
                }
            },
        )
        .id();

    let card = commands
        .spawn((
            Node {
                width: percent(94.0),
                max_width: px(840.0),
                height: percent(86.0),
                max_height: px(740.0),
                border: UiRect::all(px(1.0)),
                border_radius: BorderRadius::all(px(14.0)),
                flex_direction: FlexDirection::Column,
                overflow: Overflow::clip(),
                ..default()
            },
            BackgroundColor(BG_MODAL),
            BorderColor::all(BORDER_SUBTLE),
        ))
        .observe(|mut click: On<PointerClick>| {
            // Prevent clicks inside the modal card from dismissing the backdrop.
            click.propagate(false);
        })
        .id();

    // Header bar
    let header = commands
        .spawn((
            Node {
                width: percent(100.0),
                min_height: px(54.0),
                padding: UiRect::axes(px(16.0), px(10.0)),
                border: UiRect::bottom(px(1.0)),
                flex_direction: FlexDirection::Row,
                justify_content: JustifyContent::SpaceBetween,
                align_items: AlignItems::Center,
                column_gap: px(10.0),
                flex_shrink: 0.0,
                ..default()
            },
            BackgroundColor(BG_HEADER),
            BorderColor::all(BORDER_SUBTLE),
        ))
        .id();

    let left_group = commands
        .spawn(Node {
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            column_gap: px(10.0),
            flex_shrink: 1.0,
            min_width: px(0.0),
            overflow: Overflow::clip(),
            ..default()
        })
        .id();

    if let Some(opened) = &viewer.opened {
        let back_btn = spawn_modal_action_button(
            commands,
            "Back",
            BG_BUTTON,
            BG_BUTTON_HOVER,
            BORDER_SUBTLE,
            TEXT_PRIMARY,
        );
        commands.entity(back_btn).observe(
            |mut click: On<PointerClick>,
             mut state: ResMut<LauncherState>,
             mut redraw: MessageWriter<RequestRedraw>| {
                if click.button != PointerButton::Primary {
                    return;
                }
                click.propagate(false);
                if let Some(viewer) = state.log_viewer.as_mut() {
                    viewer.opened = None;
                    viewer.refresh_list();
                    state.dirty = true;
                    redraw.write(RequestRedraw);
                }
            },
        );
        let title = commands
            .spawn((
                Text::new(opened.entry.file_name.clone()),
                ui_font(15.0, FontWeight::SEMIBOLD),
                TextColor(TEXT_PRIMARY),
                Pickable::IGNORE,
            ))
            .id();
        commands
            .entity(left_group)
            .add_children(&[back_btn, title]);
    } else {
        let title = commands
            .spawn((
                Text::new(format!("Logs ({})", viewer.files.len())),
                ui_font(16.0, FontWeight::SEMIBOLD),
                TextColor(TEXT_PRIMARY),
                Pickable::IGNORE,
            ))
            .id();
        commands.entity(left_group).add_child(title);
    }

    let right_group = commands
        .spawn(Node {
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            column_gap: px(8.0),
            flex_shrink: 0.0,
            ..default()
        })
        .id();

    let refresh_btn = spawn_modal_action_button(
        commands,
        "Refresh",
        BG_BUTTON,
        BG_BUTTON_HOVER,
        BORDER_SUBTLE,
        TEXT_PRIMARY,
    );
    commands.entity(refresh_btn).observe(
        |mut click: On<PointerClick>,
         mut state: ResMut<LauncherState>,
         mut redraw: MessageWriter<RequestRedraw>| {
            if click.button != PointerButton::Primary {
                return;
            }
            click.propagate(false);
            if let Some(viewer) = state.log_viewer.as_mut() {
                if viewer.opened.is_some() {
                    viewer.refresh_opened();
                } else {
                    viewer.refresh_list();
                }
                viewer.status_note = None;
                state.dirty = true;
                redraw.write(RequestRedraw);
            }
        },
    );
    commands.entity(right_group).add_child(refresh_btn);

    if let Some(opened) = &viewer.opened {
        if !opened.entry.is_current {
            let delete_path = opened.entry.path.clone();
            let delete_btn = spawn_modal_action_button(
                commands,
                "Delete",
                BG_BUTTON_DANGER,
                BG_BUTTON_DANGER_HOVER,
                BG_BUTTON_DANGER,
                TEXT_PRIMARY,
            );
            commands.entity(delete_btn).observe(
                move |mut click: On<PointerClick>,
                      mut state: ResMut<LauncherState>,
                      mut redraw: MessageWriter<RequestRedraw>| {
                    if click.button != PointerButton::Primary {
                        return;
                    }
                    click.propagate(false);
                    let current = current_log_file();
                    match delete_log_file(&delete_path, current.as_deref()) {
                        Ok(()) => {
                            if let Some(viewer) = state.log_viewer.as_mut() {
                                viewer.opened = None;
                                viewer.refresh_list();
                                viewer.status_note = Some("Log file deleted".to_string());
                            }
                        }
                        Err(err) => {
                            if let Some(viewer) = state.log_viewer.as_mut() {
                                viewer.status_note = Some(err);
                            }
                        }
                    }
                    state.dirty = true;
                    redraw.write(RequestRedraw);
                },
            );
            commands.entity(right_group).add_child(delete_btn);
        }
    } else if viewer.files.iter().any(|f| !f.is_current) {
        let clear_btn = spawn_modal_action_button(
            commands,
            "Clear Old",
            BG_BUTTON,
            BG_POPUP_DANGER_HOVER,
            BORDER_SUBTLE,
            TEXT_DANGER,
        );
        commands.entity(clear_btn).observe(
            |mut click: On<PointerClick>,
             mut state: ResMut<LauncherState>,
             mut redraw: MessageWriter<RequestRedraw>| {
                if click.button != PointerButton::Primary {
                    return;
                }
                click.propagate(false);
                let current = current_log_file();
                let removed = clear_old_log_files_in(&logs_dir(), current.as_deref());
                if let Some(viewer) = state.log_viewer.as_mut() {
                    viewer.refresh_list();
                    viewer.status_note = Some(format!("Cleared {removed} old log file(s)"));
                }
                state.dirty = true;
                redraw.write(RequestRedraw);
            },
        );
        commands.entity(right_group).add_child(clear_btn);
    }

    let close_btn = spawn_modal_action_button(
        commands,
        "Close",
        BG_BUTTON,
        BG_BUTTON_HOVER,
        BORDER_SUBTLE,
        TEXT_PRIMARY,
    );
    commands.entity(close_btn).observe(
        |mut click: On<PointerClick>,
         mut state: ResMut<LauncherState>,
         mut redraw: MessageWriter<RequestRedraw>| {
            if click.button != PointerButton::Primary {
                return;
            }
            click.propagate(false);
            state.log_viewer = None;
            state.dirty = true;
            redraw.write(RequestRedraw);
        },
    );
    commands.entity(right_group).add_child(close_btn);

    commands
        .entity(header)
        .add_children(&[left_group, right_group]);
    commands.entity(card).add_child(header);

    // Optional status note / path subheader
    let subheader_text = if let Some(note) = &viewer.status_note {
        note.clone()
    } else if let Some(opened) = &viewer.opened {
        match &opened.content {
            Ok(content) if content.truncated_head_bytes > 0 => format!(
                "{}  •  Showing latest {} (earlier {} omitted)",
                format_byte_size(content.total_bytes),
                format_byte_size(content.total_bytes - content.truncated_head_bytes),
                format_byte_size(content.truncated_head_bytes),
            ),
            Ok(content) => format!(
                "{}  •  {}",
                format_byte_size(content.total_bytes),
                opened.entry.path.display()
            ),
            Err(_) => opened.entry.path.display().to_string(),
        }
    } else {
        logs_dir().display().to_string()
    };
    let subheader = commands
        .spawn((
            Node {
                width: percent(100.0),
                padding: UiRect::axes(px(16.0), px(7.0)),
                border: UiRect::bottom(px(1.0)),
                flex_shrink: 0.0,
                ..default()
            },
            BackgroundColor(BG_LOG_SURFACE),
            BorderColor::all(BORDER_SUBTLE),
        ))
        .id();
    let subheader_label = commands
        .spawn((
            Text::new(subheader_text),
            ui_font(11.5, FontWeight::NORMAL),
            TextColor(TEXT_MUTED),
            Pickable::IGNORE,
        ))
        .id();
    commands.entity(subheader).add_child(subheader_label);
    commands.entity(card).add_child(subheader);

    // Scrollable body (wheel + touch drag supported)
    let scroll_area = commands
        .spawn((
            LogViewerScrollArea,
            ScrollPosition::default(),
            Node {
                width: percent(100.0),
                flex_grow: 1.0,
                flex_basis: px(0.0),
                min_height: px(0.0),
                flex_direction: FlexDirection::Column,
                overflow: Overflow::scroll_y(),
                ..default()
            },
            BackgroundColor(BG_LOG_SURFACE),
        ))
        .id();

    let body = commands
        .spawn(Node {
            width: percent(100.0),
            padding: UiRect::all(px(14.0)),
            flex_direction: FlexDirection::Column,
            flex_shrink: 0.0,
            row_gap: px(8.0),
            ..default()
        })
        .id();

    if let Some(opened) = &viewer.opened {
        match &opened.content {
            Ok(content) if content.text.trim().is_empty() => {
                let empty = commands
                    .spawn((
                        Text::new("(Log file is currently empty)"),
                        ui_font(13.0, FontWeight::NORMAL),
                        TextColor(TEXT_MUTED),
                    ))
                    .id();
                commands.entity(body).add_child(empty);
            }
            Ok(content) => {
                for (chunk, color) in group_log_lines_for_display(&content.text) {
                    let block = commands
                        .spawn((
                            Text::new(chunk),
                            ui_font(12.0, FontWeight::NORMAL),
                            TextColor(color),
                            Pickable::IGNORE,
                        ))
                        .id();
                    commands.entity(body).add_child(block);
                }
            }
            Err(err) => {
                let err_node = commands
                    .spawn((
                        Text::new(err.clone()),
                        ui_font(13.0, FontWeight::NORMAL),
                        TextColor(TEXT_DANGER),
                    ))
                    .id();
                commands.entity(body).add_child(err_node);
            }
        }
    } else if viewer.files.is_empty() {
        let empty = commands
            .spawn((
                Text::new("No log files recorded yet."),
                ui_font(14.0, FontWeight::NORMAL),
                TextColor(TEXT_MUTED),
            ))
            .id();
        commands.entity(body).add_child(empty);
    } else {
        for entry in &viewer.files {
            let row = spawn_log_file_row(commands, entry);
            commands.entity(body).add_child(row);
        }
    }

    commands.entity(scroll_area).add_child(body);
    commands.entity(card).add_child(scroll_area);
    commands.entity(backdrop).add_child(card);
    backdrop
}

fn spawn_log_file_row(commands: &mut Commands, entry: &LogFileEntry) -> Entity {
    let clicked_entry = entry.clone();
    let row = commands
        .spawn((
            Node {
                width: percent(100.0),
                min_height: px(50.0),
                padding: UiRect::axes(px(14.0), px(10.0)),
                border: UiRect::all(px(1.0)),
                border_radius: BorderRadius::all(px(10.0)),
                flex_direction: FlexDirection::Row,
                justify_content: JustifyContent::SpaceBetween,
                align_items: AlignItems::Center,
                column_gap: px(10.0),
                ..default()
            },
            BackgroundColor(BG_CARD),
            BorderColor::all(if entry.is_current {
                BORDER_ACCENT
            } else {
                BORDER_SUBTLE
            }),
            ActionButtonStyle {
                normal: BG_CARD,
                hovered: BG_CARD_HOVER,
            },
        ))
        .observe(on_button_over)
        .observe(on_button_out)
        .observe(
            move |mut click: On<PointerClick>,
                  mut state: ResMut<LauncherState>,
                  mut redraw: MessageWriter<RequestRedraw>| {
                if click.button != PointerButton::Primary || state.touch_scroll.dragging {
                    return;
                }
                click.propagate(false);
                if let Some(viewer) = state.log_viewer.as_mut() {
                    viewer.open_file(clicked_entry.clone());
                    state.dirty = true;
                    redraw.write(RequestRedraw);
                }
            },
        )
        .id();

    let left = commands
        .spawn((
            Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(8.0),
                flex_shrink: 1.0,
                min_width: px(0.0),
                ..default()
            },
            Pickable::IGNORE,
        ))
        .id();

    let name = commands
        .spawn((
            Text::new(entry.file_name.clone()),
            ui_font(13.5, FontWeight::MEDIUM),
            TextColor(TEXT_PRIMARY),
            Pickable::IGNORE,
        ))
        .id();
    commands.entity(left).add_child(name);

    if entry.is_current {
        let badge = commands
            .spawn((
                Node {
                    padding: UiRect::axes(px(8.0), px(2.0)),
                    border_radius: BorderRadius::all(px(6.0)),
                    flex_shrink: 0.0,
                    ..default()
                },
                BackgroundColor(BG_BADGE_ACCENT),
                Pickable::IGNORE,
            ))
            .id();
        let badge_txt = commands
            .spawn((
                Text::new("Current"),
                ui_font(11.0, FontWeight::SEMIBOLD),
                TextColor(BORDER_ACCENT),
                Pickable::IGNORE,
            ))
            .id();
        commands.entity(badge).add_child(badge_txt);
        commands.entity(left).add_child(badge);
    }

    let size_text = commands
        .spawn((
            Text::new(format_byte_size(entry.size_bytes)),
            ui_font(12.5, FontWeight::NORMAL),
            TextColor(TEXT_MUTED),
            Pickable::IGNORE,
        ))
        .id();

    commands.entity(row).add_children(&[left, size_text]);
    row
}

fn log_line_color(line: &str) -> Color {
    if line.contains(" ERROR ") || line.contains(" PANIC ") {
        TEXT_DANGER
    } else if line.contains(" WARN ") {
        TEXT_WARN
    } else if line.contains(" DEBUG ") || line.contains(" TRACE ") || line.starts_with("=== ") {
        TEXT_MUTED
    } else {
        TEXT_PRIMARY
    }
}

/// Groups consecutive lines sharing the same severity color into bounded chunks
/// so large logs stay fast to lay out on mobile devices.
fn group_log_lines_for_display(text: &str) -> Vec<(String, Color)> {
    const MAX_LINES_PER_CHUNK: usize = 32;
    let mut chunks: Vec<(String, Color)> = Vec::new();
    let mut buf = String::new();
    let mut current_color: Option<Color> = None;
    let mut line_count = 0usize;

    for line in text.lines() {
        let color = log_line_color(line);
        if current_color.is_some_and(|c| c != color) || line_count >= MAX_LINES_PER_CHUNK {
            if let Some(c) = current_color.take() {
                chunks.push((std::mem::take(&mut buf), c));
            }
            line_count = 0;
        }
        if !buf.is_empty() {
            buf.push('\n');
        }
        buf.push_str(line);
        current_color = Some(color);
        line_count += 1;
    }
    if let Some(c) = current_color {
        chunks.push((buf, c));
    }
    chunks
}

fn spawn_centered_picker_bar(commands: &mut Commands, icons: &LauncherIcons) -> Entity {
    let group = commands
        .spawn((
            Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Stretch,
                border: UiRect::all(px(1.0)),
                border_radius: BorderRadius::all(px(14.0)),
                overflow: Overflow::clip(),
                ..default()
            },
            BackgroundColor(BG_CARD),
            BorderColor::all(BORDER_SUBTLE),
        ))
        .id();

    let open_btn = spawn_picker_button(
        commands,
        Node {
            min_width: px(144.0),
            height: px(54.0),
            padding: UiRect::axes(px(24.0), px(12.0)),
            border_radius: BorderRadius::left(px(13.0)),
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
            column_gap: px(9.0),
            ..default()
        },
        icons.external_link.clone(),
        19.0,
        "Open",
        16.0,
        BG_BUTTON,
        BG_BUTTON_HOVER,
        Color::NONE,
        PickerIntent::Open,
    );

    let divider = commands
        .spawn((
            Node {
                width: px(1.0),
                height: px(54.0),
                flex_shrink: 0.0,
                ..default()
            },
            BackgroundColor(BORDER_SUBTLE),
            Pickable::IGNORE,
        ))
        .id();

    let import_btn = spawn_picker_button(
        commands,
        Node {
            min_width: px(144.0),
            height: px(54.0),
            padding: UiRect::axes(px(24.0), px(12.0)),
            border_radius: BorderRadius::right(px(13.0)),
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
            column_gap: px(9.0),
            ..default()
        },
        icons.circle_plus.clone(),
        19.0,
        "Import",
        16.0,
        BG_BUTTON_PRIMARY,
        BG_BUTTON_PRIMARY_HOVER,
        Color::NONE,
        PickerIntent::Import,
    );

    commands
        .entity(group)
        .add_children(&[open_btn, divider, import_btn]);
    group
}

fn spawn_header_button(
    commands: &mut Commands,
    icon: Handle<Image>,
    label: &str,
    bg: Color,
    bg_hover: Color,
    border: Color,
    intent: PickerIntent,
) -> Entity {
    spawn_picker_button(
        commands,
        Node {
            height: px(40.0),
            padding: UiRect::axes(px(15.0), px(8.0)),
            border: UiRect::all(px(1.0)),
            border_radius: BorderRadius::all(px(10.0)),
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
            column_gap: px(8.0),
            ..default()
        },
        icon,
        17.0,
        label,
        14.5,
        bg,
        bg_hover,
        border,
        intent,
    )
}

#[allow(clippy::too_many_arguments)]
fn spawn_picker_button(
    commands: &mut Commands,
    node: Node,
    icon: Handle<Image>,
    icon_size: f32,
    label: &str,
    font_size: f32,
    bg: Color,
    bg_hover: Color,
    border: Color,
    intent: PickerIntent,
) -> Entity {
    let button = commands
        .spawn((
            node,
            BackgroundColor(bg),
            BorderColor::all(border),
            ActionButtonStyle {
                normal: bg,
                hovered: bg_hover,
            },
        ))
        .observe(on_button_over)
        .observe(on_button_out)
        .observe(
            move |mut click: On<PointerClick>,
                  bridge: Res<LauncherBridge>,
                  waker: Option<Res<HostWaker>>,
                  mut state: ResMut<LauncherState>,
                  mut redraw: MessageWriter<RequestRedraw>| {
                if click.button != PointerButton::Primary || state.importing.is_some() {
                    return;
                }
                click.propagate(false);
                state.active_menu = None;
                let wake = waker.as_ref().map(|w| w.0.clone());
                if let Err(error) = bridge.request_pick(intent, wake) {
                    state.error_message = Some(error);
                    state.dirty = true;
                }
                redraw.write(RequestRedraw);
            },
        )
        .id();

    let icon_node = commands
        .spawn((
            Node {
                width: px(icon_size),
                height: px(icon_size),
                flex_shrink: 0.0,
                ..default()
            },
            ImageNode::new(icon).with_color(TEXT_PRIMARY),
            Pickable::IGNORE,
        ))
        .id();
    let text_node = commands
        .spawn((
            Text::new(label),
            ui_font(font_size, FontWeight::MEDIUM),
            TextColor(TEXT_PRIMARY),
            Pickable::IGNORE,
        ))
        .id();
    commands
        .entity(button)
        .add_children(&[icon_node, text_node]);
    button
}

fn spawn_game_card(
    commands: &mut Commands,
    entry: &LibraryEntry,
    icon: Option<Handle<Image>>,
    placeholder_icon: Handle<Image>,
) -> Entity {
    let entry_id = entry.entry_id.clone();

    // Fixed-size rounded-rectangle card containing a VStack:
    // top = sharp-cornered rectangular icon frame, bottom = game title.
    let card = commands
        .spawn((
            GameCardNode {
                entry_id: entry_id.clone(),
            },
            Node {
                width: px(CARD_WIDTH),
                height: px(CARD_HEIGHT),
                padding: UiRect::all(px(CARD_PADDING)),
                border: UiRect::all(px(1.0)),
                border_radius: BorderRadius::all(px(CARD_RADIUS)),
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Center,
                row_gap: px(10.0),
                flex_shrink: 0.0,
                ..default()
            },
            BackgroundColor(BG_CARD),
            BorderColor::all(BORDER_SUBTLE),
        ))
        .observe(
            |over: On<PointerOver>,
             mut cards: Query<(&mut BackgroundColor, &mut BorderColor), With<GameCardNode>>| {
                if let Ok((mut bg, mut border)) = cards.get_mut(over.event_target()) {
                    bg.0 = BG_CARD_HOVER;
                    *border = BorderColor::all(BORDER_HOVER);
                }
            },
        )
        .observe(
            |out: On<PointerOut>,
             mut cards: Query<(&mut BackgroundColor, &mut BorderColor), With<GameCardNode>>| {
                if let Ok((mut bg, mut border)) = cards.get_mut(out.event_target()) {
                    bg.0 = BG_CARD;
                    *border = BorderColor::all(BORDER_SUBTLE);
                }
            },
        )
        .observe(
            |mut press: On<PointerPress>,
             mut cards: Query<(&GameCardNode, &mut BackgroundColor)>,
             mut state: ResMut<LauncherState>,
             mut redraw: MessageWriter<RequestRedraw>| {
                let Ok((card, mut bg)) = cards.get_mut(press.event_target()) else {
                    return;
                };
                if state.importing.is_some() || state.active_menu.is_some() {
                    return;
                }
                if press.button == PointerButton::Secondary {
                    press.propagate(false);
                    state.long_press = None;
                    state.active_menu = Some(ActiveContextMenu {
                        entry_id: card.entry_id.clone(),
                        confirming_delete: false,
                        style: ContextMenuStyle::Popup {
                            anchor: press.pointer.location().position,
                        },
                    });
                    state.dirty = true;
                    redraw.write(RequestRedraw);
                    return;
                }
                if press.button == PointerButton::Primary {
                    bg.0 = BG_CARD_PRESSED;
                    if matches!(press.pointer.id, PointerId::Touch(_)) {
                        state.long_press = Some(LongPressTracker {
                            entry_id: card.entry_id.clone(),
                            pointer: press.pointer.id,
                            start_pos: press.pointer.location().position,
                            elapsed: Duration::ZERO,
                            triggered: false,
                        });
                    }
                    redraw.write(RequestRedraw);
                }
            },
        )
        .observe(
            |mv: On<PointerMove>, mut state: ResMut<LauncherState>| {
                if let Some(tracker) = &state.long_press
                    && tracker.pointer == mv.pointer.id
                    && mv.pointer.location().position.distance(tracker.start_pos)
                        > DRAG_CANCEL_THRESHOLD_PX
                {
                    state.long_press = None;
                }
            },
        )
        .observe(
            |release: On<PointerRelease>,
             mut cards: Query<&mut BackgroundColor, With<GameCardNode>>,
             mut state: ResMut<LauncherState>| {
                if let Ok(mut bg) = cards.get_mut(release.event_target()) {
                    bg.0 = BG_CARD;
                }
                if let Some(tracker) = &state.long_press
                    && tracker.pointer == release.pointer.id
                {
                    state.long_press = None;
                }
            },
        )
        .observe(
            |cancel: On<PointerCancel>,
             mut cards: Query<&mut BackgroundColor, With<GameCardNode>>,
             mut state: ResMut<LauncherState>| {
                if let Ok(mut bg) = cards.get_mut(cancel.event_target()) {
                    bg.0 = BG_CARD;
                }
                if let Some(tracker) = &state.long_press
                    && tracker.pointer == cancel.pointer.id
                {
                    state.long_press = None;
                }
            },
        )
        .observe(
            |mut click: On<PointerClick>,
             cards: Query<&GameCardNode>,
             mut state: ResMut<LauncherState>,
             mut pending: ResMut<PendingLaunch>,
             mut redraw: MessageWriter<RequestRedraw>| {
                if click.button != PointerButton::Primary {
                    return;
                }
                let Ok(card) = cards.get(click.event_target()) else {
                    return;
                };
                if state.importing.is_some() || state.active_menu.is_some() {
                    return;
                }
                if state.touch_scroll.dragging {
                    click.propagate(false);
                    return;
                }
                if let PointerId::Touch(id) = click.pointer.id
                    && state.touch_scroll.suppress_touch_id == Some(id)
                {
                    state.touch_scroll.suppress_touch_id = None;
                    click.propagate(false);
                    return;
                }
                if state.suppress_next_click_for.as_deref() == Some(card.entry_id.as_str()) {
                    state.suppress_next_click_for = None;
                    click.propagate(false);
                    return;
                }
                click.propagate(false);
                if let Some(entry) = state.entry_by_id(&card.entry_id).cloned() {
                    pending.0 = Some(LaunchTarget::LibraryEntry(entry));
                    redraw.write(RequestRedraw);
                }
            },
        )
        .id();

    // Sharp-cornered rectangular icon frame (BorderRadius::ZERO)
    let icon_frame = commands
        .spawn((
            Node {
                width: px(ICON_BOX_SIZE),
                height: px(ICON_BOX_SIZE),
                border_radius: BorderRadius::ZERO,
                overflow: Overflow::clip(),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                flex_shrink: 0.0,
                ..default()
            },
            BackgroundColor(BG_ICON_FRAME),
            Pickable::IGNORE,
        ))
        .id();

    let icon_child = if let Some(game_icon) = icon {
        commands
            .spawn((
                Node {
                    width: percent(100.0),
                    height: percent(100.0),
                    ..default()
                },
                ImageNode::new(game_icon),
                Pickable::IGNORE,
            ))
            .id()
    } else {
        commands
            .spawn((
                Node {
                    width: px(48.0),
                    height: px(48.0),
                    ..default()
                },
                ImageNode::new(placeholder_icon).with_color(ICON_PLACEHOLDER_TINT),
                Pickable::IGNORE,
            ))
            .id()
    };
    commands.entity(icon_frame).add_child(icon_child);

    // Bottom game name label
    let title_box = commands
        .spawn((
            Node {
                width: percent(100.0),
                flex_grow: 1.0,
                overflow: Overflow::clip(),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                ..default()
            },
            Pickable::IGNORE,
        ))
        .id();
    let title_text = commands
        .spawn((
            Node {
                max_width: percent(100.0),
                ..default()
            },
            Text::new(entry.display_name.clone()),
            ui_font(14.0, FontWeight::MEDIUM),
            TextColor(TEXT_PRIMARY),
            TextLayout::new(Justify::Center, LineBreak::WordOrCharacter),
            Pickable::IGNORE,
        ))
        .id();
    commands.entity(title_box).add_child(title_text);

    commands
        .entity(card)
        .add_children(&[icon_frame, title_box]);
    card
}

fn clamp_popup_origin(anchor: Vec2, viewport: Vec2) -> Vec2 {
    let max_x = (viewport.x - POPUP_MENU_WIDTH - POPUP_EDGE_MARGIN).max(POPUP_EDGE_MARGIN);
    let max_y = (viewport.y - POPUP_MENU_ESTIMATED_HEIGHT - POPUP_EDGE_MARGIN).max(POPUP_EDGE_MARGIN);
    Vec2::new(
        anchor.x.clamp(POPUP_EDGE_MARGIN, max_x),
        anchor.y.clamp(POPUP_EDGE_MARGIN, max_y),
    )
}

fn spawn_popup_context_menu(
    commands: &mut Commands,
    entry: &LibraryEntry,
    anchor: Vec2,
    viewport: Vec2,
    confirming_delete: bool,
    icons: &LauncherIcons,
) -> Entity {
    let origin = clamp_popup_origin(anchor, viewport);

    // Transparent dismiss layer so mouse right-click feels like a native desktop popup menu.
    let backdrop = commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                left: px(0.0),
                right: px(0.0),
                top: px(0.0),
                bottom: px(0.0),
                ..default()
            },
            BackgroundColor(Color::NONE),
        ))
        .observe(
            |mut press: On<PointerPress>,
             mut state: ResMut<LauncherState>,
             mut redraw: MessageWriter<RequestRedraw>| {
                if matches!(press.button, PointerButton::Primary | PointerButton::Secondary) {
                    press.propagate(false);
                    state.active_menu = None;
                    state.dirty = true;
                    redraw.write(RequestRedraw);
                }
            },
        )
        .id();

    let popup = commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                left: px(origin.x),
                top: px(origin.y),
                width: px(POPUP_MENU_WIDTH),
                padding: UiRect::all(px(6.0)),
                border: UiRect::all(px(1.0)),
                border_radius: BorderRadius::all(px(10.0)),
                flex_direction: FlexDirection::Column,
                row_gap: px(2.0),
                ..default()
            },
            BackgroundColor(BG_MODAL),
            BorderColor::all(BORDER_HOVER),
        ))
        .observe(|mut press: On<PointerPress>| {
            press.propagate(false);
        })
        .observe(|mut click: On<PointerClick>| {
            click.propagate(false);
        })
        .id();

    let header = commands
        .spawn((
            Node {
                width: percent(100.0),
                padding: UiRect::axes(px(10.0), px(6.0)),
                flex_direction: FlexDirection::Column,
                row_gap: px(2.0),
                overflow: Overflow::clip(),
                ..default()
            },
            Pickable::IGNORE,
        ))
        .id();
    let title = commands
        .spawn((
            Text::new(entry.display_name.clone()),
            ui_font(12.5, FontWeight::SEMIBOLD),
            TextColor(TEXT_PRIMARY),
            Pickable::IGNORE,
        ))
        .id();
    let meta = commands
        .spawn((
            Text::new(format_byte_size(entry.total_bytes)),
            ui_font(11.5, FontWeight::NORMAL),
            TextColor(TEXT_MUTED),
            Pickable::IGNORE,
        ))
        .id();
    commands.entity(header).add_children(&[title, meta]);

    let divider = commands
        .spawn((
            Node {
                width: percent(100.0),
                height: px(1.0),
                margin: UiRect::vertical(px(3.0)),
                ..default()
            },
            BackgroundColor(BORDER_SUBTLE),
            Pickable::IGNORE,
        ))
        .id();

    let launch_id = entry.entry_id.clone();
    let launch_item = spawn_popup_menu_item(
        commands,
        icons.play.clone(),
        "Launch",
        TEXT_PRIMARY,
        Color::NONE,
        BG_POPUP_ITEM_HOVER,
    );
    commands.entity(launch_item).observe(
        move |mut click: On<PointerClick>,
              mut state: ResMut<LauncherState>,
              mut pending: ResMut<PendingLaunch>,
              mut redraw: MessageWriter<RequestRedraw>| {
            if click.button != PointerButton::Primary {
                return;
            }
            click.propagate(false);
            state.active_menu = None;
            state.dirty = true;
            if let Some(entry) = state.entry_by_id(&launch_id).cloned() {
                pending.0 = Some(LaunchTarget::LibraryEntry(entry));
            }
            redraw.write(RequestRedraw);
        },
    );

    let delete_id = entry.entry_id.clone();
    let (del_label, del_fg, del_bg, del_hover) = if confirming_delete {
        (
            "Confirm Delete",
            TEXT_PRIMARY,
            BG_BUTTON_DANGER_CONFIRM,
            BG_BUTTON_DANGER_HOVER,
        )
    } else {
        ("Delete", TEXT_DANGER, Color::NONE, BG_POPUP_DANGER_HOVER)
    };
    let delete_item = spawn_popup_menu_item(
        commands,
        icons.trash.clone(),
        del_label,
        del_fg,
        del_bg,
        del_hover,
    );
    commands.entity(delete_item).observe(
        move |mut click: On<PointerClick>,
              mut state: ResMut<LauncherState>,
              mut images: ResMut<Assets<Image>>,
              mut redraw: MessageWriter<RequestRedraw>| {
            if click.button != PointerButton::Primary {
                return;
            }
            click.propagate(false);
            if !confirming_delete {
                if let Some(menu) = &mut state.active_menu {
                    menu.confirming_delete = true;
                }
                state.dirty = true;
                redraw.write(RequestRedraw);
                return;
            }
            state.active_menu = None;
            match delete_library_entry(&library_dir(), &delete_id) {
                Ok(()) => {
                    state.error_message = None;
                    state.reload_library(&mut images);
                }
                Err(error) => {
                    state.error_message = Some(error);
                    state.dirty = true;
                }
            }
            redraw.write(RequestRedraw);
        },
    );

    commands
        .entity(popup)
        .add_children(&[header, divider, launch_item, delete_item]);
    commands.entity(backdrop).add_child(popup);
    backdrop
}

fn spawn_popup_menu_item(
    commands: &mut Commands,
    icon: Handle<Image>,
    label: &str,
    fg: Color,
    bg: Color,
    bg_hover: Color,
) -> Entity {
    let row = commands
        .spawn((
            Node {
                width: percent(100.0),
                height: px(34.0),
                padding: UiRect::axes(px(10.0), px(6.0)),
                border_radius: BorderRadius::all(px(6.0)),
                flex_direction: FlexDirection::Row,
                justify_content: JustifyContent::FlexStart,
                align_items: AlignItems::Center,
                column_gap: px(9.0),
                ..default()
            },
            BackgroundColor(bg),
            ActionButtonStyle {
                normal: bg,
                hovered: bg_hover,
            },
        ))
        .observe(on_button_over)
        .observe(on_button_out)
        .id();

    let icon_node = commands
        .spawn((
            Node {
                width: px(15.0),
                height: px(15.0),
                flex_shrink: 0.0,
                ..default()
            },
            ImageNode::new(icon).with_color(fg),
            Pickable::IGNORE,
        ))
        .id();
    let label_node = commands
        .spawn((
            Text::new(label),
            ui_font(13.5, FontWeight::MEDIUM),
            TextColor(fg),
            Pickable::IGNORE,
        ))
        .id();
    commands.entity(row).add_children(&[icon_node, label_node]);
    row
}

fn spawn_context_menu_modal(
    commands: &mut Commands,
    entry: &LibraryEntry,
    icon: Option<Handle<Image>>,
    confirming_delete: bool,
    icons: &LauncherIcons,
) -> Entity {
    let backdrop = commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                left: px(0.0),
                right: px(0.0),
                top: px(0.0),
                bottom: px(0.0),
                padding: UiRect::all(px(20.0)),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                ..default()
            },
            BackgroundColor(BG_BACKDROP),
        ))
        .observe(
            |mut click: On<PointerClick>,
             mut state: ResMut<LauncherState>,
             mut redraw: MessageWriter<RequestRedraw>| {
                if click.button == PointerButton::Primary {
                    click.propagate(false);
                    state.active_menu = None;
                    state.dirty = true;
                    redraw.write(RequestRedraw);
                }
            },
        )
        .id();

    let sheet = commands
        .spawn((
            Node {
                width: px(328.0),
                max_width: percent(92.0),
                padding: UiRect::all(px(18.0)),
                border: UiRect::all(px(1.0)),
                border_radius: BorderRadius::all(px(16.0)),
                flex_direction: FlexDirection::Column,
                row_gap: px(10.0),
                ..default()
            },
            BackgroundColor(BG_MODAL),
            BorderColor::all(BORDER_SUBTLE),
        ))
        .observe(|mut click: On<PointerClick>| {
            // Prevent clicks inside the sheet from dismissing via backdrop.
            click.propagate(false);
        })
        .id();

    // Header row with sharp-cornered thumbnail + title + file metadata
    let header_row = commands
        .spawn((
            Node {
                width: percent(100.0),
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(12.0),
                margin: UiRect::bottom(px(4.0)),
                ..default()
            },
            Pickable::IGNORE,
        ))
        .id();

    let thumb_frame = commands
        .spawn((
            Node {
                width: px(48.0),
                height: px(48.0),
                border_radius: BorderRadius::ZERO,
                overflow: Overflow::clip(),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                flex_shrink: 0.0,
                ..default()
            },
            BackgroundColor(BG_ICON_FRAME),
            Pickable::IGNORE,
        ))
        .id();
    let thumb_img = if let Some(game_icon) = icon {
        commands
            .spawn((
                Node {
                    width: percent(100.0),
                    height: percent(100.0),
                    ..default()
                },
                ImageNode::new(game_icon),
                Pickable::IGNORE,
            ))
            .id()
    } else {
        commands
            .spawn((
                Node {
                    width: px(24.0),
                    height: px(24.0),
                    ..default()
                },
                ImageNode::new(icons.image_placeholder.clone()).with_color(ICON_PLACEHOLDER_TINT),
                Pickable::IGNORE,
            ))
            .id()
    };
    commands.entity(thumb_frame).add_child(thumb_img);

    let info_col = commands
        .spawn((
            Node {
                flex_grow: 1.0,
                min_width: px(0.0),
                flex_direction: FlexDirection::Column,
                row_gap: px(3.0),
                ..default()
            },
            Pickable::IGNORE,
        ))
        .id();
    let name_node = commands
        .spawn((
            Text::new(entry.display_name.clone()),
            ui_font(16.0, FontWeight::SEMIBOLD),
            TextColor(TEXT_PRIMARY),
            Pickable::IGNORE,
        ))
        .id();
    let vol_text = if entry.volume_count > 1 {
        format!("{} volumes", entry.volume_count)
    } else {
        "1 volume".to_string()
    };
    let meta_node = commands
        .spawn((
            Text::new(format!(
                "{} · {} · {}",
                format_byte_size(entry.total_bytes),
                vol_text,
                entry.file_name
            )),
            ui_font(12.5, FontWeight::NORMAL),
            TextColor(TEXT_MUTED),
            Pickable::IGNORE,
        ))
        .id();
    commands
        .entity(info_col)
        .add_children(&[name_node, meta_node]);
    commands
        .entity(header_row)
        .add_children(&[thumb_frame, info_col]);

    let divider = commands
        .spawn((
            Node {
                width: percent(100.0),
                height: px(1.0),
                margin: UiRect::vertical(px(2.0)),
                ..default()
            },
            BackgroundColor(BORDER_SUBTLE),
            Pickable::IGNORE,
        ))
        .id();

    let launch_id = entry.entry_id.clone();
    let launch_btn = spawn_menu_action_button(
        commands,
        Some(icons.play.clone()),
        "Launch",
        BG_BUTTON_PRIMARY,
        BG_BUTTON_PRIMARY_HOVER,
    );
    commands.entity(launch_btn).observe(
        move |mut click: On<PointerClick>,
              mut state: ResMut<LauncherState>,
              mut pending: ResMut<PendingLaunch>,
              mut redraw: MessageWriter<RequestRedraw>| {
            if click.button != PointerButton::Primary {
                return;
            }
            click.propagate(false);
            state.active_menu = None;
            state.dirty = true;
            if let Some(entry) = state.entry_by_id(&launch_id).cloned() {
                pending.0 = Some(LaunchTarget::LibraryEntry(entry));
            }
            redraw.write(RequestRedraw);
        },
    );

    let delete_id = entry.entry_id.clone();
    let (del_label, del_bg, del_hover) = if confirming_delete {
        (
            "Confirm Delete",
            BG_BUTTON_DANGER_CONFIRM,
            BG_BUTTON_DANGER_HOVER,
        )
    } else {
        ("Delete", BG_BUTTON_DANGER, BG_BUTTON_DANGER_HOVER)
    };
    let delete_btn = spawn_menu_action_button(
        commands,
        Some(icons.trash.clone()),
        del_label,
        del_bg,
        del_hover,
    );
    commands.entity(delete_btn).observe(
        move |mut click: On<PointerClick>,
              mut state: ResMut<LauncherState>,
              mut images: ResMut<Assets<Image>>,
              mut redraw: MessageWriter<RequestRedraw>| {
            if click.button != PointerButton::Primary {
                return;
            }
            click.propagate(false);
            if !confirming_delete {
                if let Some(menu) = &mut state.active_menu {
                    menu.confirming_delete = true;
                }
                state.dirty = true;
                redraw.write(RequestRedraw);
                return;
            }
            state.active_menu = None;
            match delete_library_entry(&library_dir(), &delete_id) {
                Ok(()) => {
                    state.error_message = None;
                    state.reload_library(&mut images);
                }
                Err(error) => {
                    state.error_message = Some(error);
                    state.dirty = true;
                }
            }
            redraw.write(RequestRedraw);
        },
    );

    let cancel_btn = spawn_menu_action_button(
        commands,
        None,
        "Cancel",
        BG_BUTTON,
        BG_BUTTON_HOVER,
    );
    commands.entity(cancel_btn).observe(
        |mut click: On<PointerClick>,
         mut state: ResMut<LauncherState>,
         mut redraw: MessageWriter<RequestRedraw>| {
            if click.button != PointerButton::Primary {
                return;
            }
            click.propagate(false);
            state.active_menu = None;
            state.dirty = true;
            redraw.write(RequestRedraw);
        },
    );

    commands.entity(sheet).add_children(&[
        header_row,
        divider,
        launch_btn,
        delete_btn,
        cancel_btn,
    ]);
    commands.entity(backdrop).add_child(sheet);
    backdrop
}

fn spawn_menu_action_button(
    commands: &mut Commands,
    icon: Option<Handle<Image>>,
    label: &str,
    bg: Color,
    bg_hover: Color,
) -> Entity {
    let button = commands
        .spawn((
            Node {
                width: percent(100.0),
                height: px(46.0),
                padding: UiRect::axes(px(16.0), px(10.0)),
                border_radius: BorderRadius::all(px(10.0)),
                flex_direction: FlexDirection::Row,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                column_gap: px(9.0),
                ..default()
            },
            BackgroundColor(bg),
            ActionButtonStyle {
                normal: bg,
                hovered: bg_hover,
            },
        ))
        .observe(on_button_over)
        .observe(on_button_out)
        .id();

    if let Some(icon) = icon {
        let icon_node = commands
            .spawn((
                Node {
                    width: px(17.0),
                    height: px(17.0),
                    flex_shrink: 0.0,
                    ..default()
                },
                ImageNode::new(icon).with_color(TEXT_PRIMARY),
                Pickable::IGNORE,
            ))
            .id();
        commands.entity(button).add_child(icon_node);
    }
    let text_node = commands
        .spawn((
            Text::new(label),
            ui_font(15.0, FontWeight::MEDIUM),
            TextColor(TEXT_PRIMARY),
            Pickable::IGNORE,
        ))
        .id();
    commands.entity(button).add_child(text_node);
    button
}

fn spawn_import_modal(commands: &mut Commands, progress: &ImportProgress) -> Entity {
    let pct = (progress.fraction() * 100.0).clamp(0.0, 100.0);
    let backdrop = commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                left: px(0.0),
                right: px(0.0),
                top: px(0.0),
                bottom: px(0.0),
                padding: UiRect::all(px(20.0)),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                ..default()
            },
            BackgroundColor(BG_BACKDROP),
        ))
        .id();

    let card = commands
        .spawn((
            Node {
                width: px(360.0),
                max_width: percent(92.0),
                padding: UiRect::all(px(22.0)),
                border: UiRect::all(px(1.0)),
                border_radius: BorderRadius::all(px(16.0)),
                flex_direction: FlexDirection::Column,
                row_gap: px(12.0),
                ..default()
            },
            BackgroundColor(BG_MODAL),
            BorderColor::all(BORDER_SUBTLE),
        ))
        .id();

    let title = commands
        .spawn((
            Text::new(format!("Importing {}", progress.display_name)),
            ui_font(16.0, FontWeight::SEMIBOLD),
            TextColor(TEXT_PRIMARY),
            Pickable::IGNORE,
        ))
        .id();

    let track = commands
        .spawn((
            Node {
                width: percent(100.0),
                height: px(8.0),
                border_radius: BorderRadius::all(px(4.0)),
                overflow: Overflow::clip(),
                ..default()
            },
            BackgroundColor(BG_ICON_FRAME),
            Pickable::IGNORE,
        ))
        .id();
    let fill = commands
        .spawn((
            ProgressFillNode,
            Node {
                width: percent(pct),
                height: percent(100.0),
                border_radius: BorderRadius::all(px(4.0)),
                ..default()
            },
            BackgroundColor(BG_BUTTON_PRIMARY),
            Pickable::IGNORE,
        ))
        .id();
    commands.entity(track).add_child(fill);

    let details = commands
        .spawn((
            ProgressTextNode,
            Text::new(format!(
                "{} / {} ({:.0}%)",
                format_byte_size(progress.copied()),
                format_byte_size(progress.total()),
                pct
            )),
            ui_font(13.0, FontWeight::NORMAL),
            TextColor(TEXT_MUTED),
            Pickable::IGNORE,
        ))
        .id();

    commands.entity(card).add_children(&[title, track, details]);
    commands.entity(backdrop).add_child(card);
    backdrop
}

fn on_button_over(
    over: On<PointerOver>,
    mut buttons: Query<(&ActionButtonStyle, &mut BackgroundColor)>,
) {
    if let Ok((style, mut bg)) = buttons.get_mut(over.event_target()) {
        bg.0 = style.hovered;
    }
}

fn on_button_out(
    out: On<PointerOut>,
    mut buttons: Query<(&ActionButtonStyle, &mut BackgroundColor)>,
) {
    if let Ok((style, mut bg)) = buttons.get_mut(out.event_target()) {
        bg.0 = style.normal;
    }
}

pub(crate) fn update_long_press(
    time: Res<Time>,
    mut state: ResMut<LauncherState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Some(tracker) = &mut state.long_press else {
        return;
    };
    if tracker.triggered {
        return;
    }
    tracker.elapsed += time.delta();
    redraw.write(RequestRedraw);
    if tracker.elapsed >= LONG_PRESS_DURATION {
        let entry_id = tracker.entry_id.clone();
        tracker.triggered = true;
        state.suppress_next_click_for = Some(entry_id.clone());
        state.active_menu = Some(ActiveContextMenu {
            entry_id,
            confirming_delete: false,
            style: ContextMenuStyle::TouchSheet,
        });
        state.long_press = None;
        state.dirty = true;
    }
}

pub(crate) fn handle_scroll_wheel(
    mut wheels: MessageReader<MouseWheel>,
    state: Res<LauncherState>,
    mut launcher_scrollables: Query<
        (&ComputedNode, &mut ScrollPosition),
        (With<LauncherScrollArea>, Without<LogViewerScrollArea>),
    >,
    mut log_scrollables: Query<
        (&ComputedNode, &mut ScrollPosition),
        (With<LogViewerScrollArea>, Without<LauncherScrollArea>),
    >,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if state.active_menu.is_some() || state.importing.is_some() {
        wheels.clear();
        return;
    }
    let mut delta_y = 0.0f32;
    for wheel in wheels.read() {
        let step = match wheel.unit {
            MouseScrollUnit::Line => wheel.y * 36.0,
            MouseScrollUnit::Pixel => wheel.y,
        };
        delta_y += step;
    }
    if delta_y.abs() < f32::EPSILON {
        return;
    }
    if state.log_viewer.is_some() {
        for (computed, mut position) in &mut log_scrollables {
            let max_y = (computed.content_size().y - computed.size().y).max(0.0)
                * computed.inverse_scale_factor();
            position.y = (position.y - delta_y).clamp(0.0, max_y);
            redraw.write(RequestRedraw);
        }
    } else {
        for (computed, mut position) in &mut launcher_scrollables {
            let max_y = (computed.content_size().y - computed.size().y).max(0.0)
                * computed.inverse_scale_factor();
            position.y = (position.y - delta_y).clamp(0.0, max_y);
            redraw.write(RequestRedraw);
        }
    }
}

pub(crate) fn handle_touch_scroll(
    mut events: MessageReader<WindowEvent>,
    mut state: ResMut<LauncherState>,
    mut launcher_scrollables: Query<
        (&ComputedNode, &mut ScrollPosition),
        (With<LauncherScrollArea>, Without<LogViewerScrollArea>),
    >,
    mut log_scrollables: Query<
        (&ComputedNode, &mut ScrollPosition),
        (With<LogViewerScrollArea>, Without<LauncherScrollArea>),
    >,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    for event in events.read() {
        let WindowEvent::TouchInput(touch) = event else {
            continue;
        };
        if state.active_menu.is_some() || state.importing.is_some() {
            state.touch_scroll.active_id = None;
            state.touch_scroll.dragging = false;
            continue;
        }
        match touch.phase {
            TouchPhase::Started => {
                if state.touch_scroll.active_id.is_none() {
                    state.touch_scroll.active_id = Some(touch.id);
                    state.touch_scroll.last_y = touch.position.y;
                    state.touch_scroll.dragging = false;
                    state.touch_scroll.suppress_touch_id = None;
                }
            }
            TouchPhase::Moved => {
                if state.touch_scroll.active_id == Some(touch.id) {
                    let dy = touch.position.y - state.touch_scroll.last_y;
                    if !state.touch_scroll.dragging && dy.abs() > DRAG_CANCEL_THRESHOLD_PX {
                        state.touch_scroll.dragging = true;
                        state.long_press = None;
                    }
                    if state.touch_scroll.dragging {
                        state.touch_scroll.last_y = touch.position.y;
                        if state.log_viewer.is_some() {
                            for (computed, mut position) in &mut log_scrollables {
                                let max_y = (computed.content_size().y - computed.size().y)
                                    .max(0.0)
                                    * computed.inverse_scale_factor();
                                position.y = (position.y - dy).clamp(0.0, max_y);
                                redraw.write(RequestRedraw);
                            }
                        } else {
                            for (computed, mut position) in &mut launcher_scrollables {
                                let max_y = (computed.content_size().y - computed.size().y)
                                    .max(0.0)
                                    * computed.inverse_scale_factor();
                                position.y = (position.y - dy).clamp(0.0, max_y);
                                redraw.write(RequestRedraw);
                            }
                        }
                    }
                }
            }
            TouchPhase::Ended | TouchPhase::Canceled => {
                if state.touch_scroll.active_id == Some(touch.id) {
                    if state.touch_scroll.dragging {
                        state.touch_scroll.suppress_touch_id = Some(touch.id);
                    }
                    state.touch_scroll.active_id = None;
                    state.touch_scroll.dragging = false;
                }
            }
        }
    }
}

pub(crate) fn handle_escape_key(
    keys: Res<ButtonInput<KeyCode>>,
    mut state: ResMut<LauncherState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if !keys.just_pressed(KeyCode::Escape) {
        return;
    }
    if let Some(viewer) = state.log_viewer.as_mut() {
        if viewer.opened.is_some() {
            viewer.opened = None;
            viewer.refresh_list();
        } else {
            state.log_viewer = None;
        }
        state.dirty = true;
        redraw.write(RequestRedraw);
    } else if state.active_menu.is_some() {
        state.active_menu = None;
        state.dirty = true;
        redraw.write(RequestRedraw);
    } else if state.error_message.is_some() {
        state.error_message = None;
        state.dirty = true;
        redraw.write(RequestRedraw);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn test_icons() -> LauncherIcons {
        LauncherIcons {
            external_link: Handle::default(),
            circle_plus: Handle::default(),
            play: Handle::default(),
            trash: Handle::default(),
            image_placeholder: Handle::default(),
        }
    }

    fn sample_entry() -> LibraryEntry {
        LibraryEntry {
            entry_id: "sample".into(),
            file_name: "sample.hdp".into(),
            display_name: "Sample Game".into(),
            storage_namespace: "sample".into(),
            hdp_path: PathBuf::from("/tmp/sample.hdp"),
            total_bytes: 1024,
            volume_count: 1,
            icon_bytes: None,
        }
    }

    #[test]
    fn empty_library_shows_centered_open_import_without_hint_or_header() {
        let mut world = World::new();
        let host = world.spawn((LauncherContentHost, Node::default())).id();
        let state = LauncherState::default();
        let icons = test_icons();
        {
            let mut commands = world.commands();
            build_launcher_content(
                &mut commands,
                host,
                &state,
                &icons,
                SafeAreaInsets::default(),
                Vec2::new(1280.0, 720.0),
            );
        }
        world.flush();

        let texts: Vec<String> = world
            .query::<&Text>()
            .iter(&world)
            .map(|t| t.0.clone())
            .collect();
        assert_eq!(
            texts,
            vec!["Open".to_string(), "Import".to_string(), "Logs".to_string()]
        );
        assert_eq!(
            world
                .query_filtered::<Entity, With<LauncherScrollArea>>()
                .iter(&world)
                .count(),
            0
        );
        // Host has the centered container + bottom-right floating Logs button (no header bar).
        let host_children = world.get::<Children>(host).expect("host children");
        assert_eq!(host_children.len(), 2);
        let centered_node = world
            .get::<Node>(host_children[0])
            .expect("centered container node");
        assert_eq!(centered_node.justify_content, JustifyContent::Center);
        assert_eq!(centered_node.align_items, AlignItems::Center);
        let logs_node = world
            .query_filtered::<&Node, With<LogsButtonNode>>()
            .single(&world)
            .expect("bottom-right logs button");
        assert_eq!(logs_node.position_type, PositionType::Absolute);
        assert_eq!(logs_node.right, px(20.0));
        assert_eq!(logs_node.bottom, px(20.0));
    }

    #[test]
    fn non_empty_library_preserves_header_and_game_grid() {
        let mut world = World::new();
        let host = world.spawn((LauncherContentHost, Node::default())).id();
        let state = LauncherState {
            entries: vec![sample_entry()],
            ..Default::default()
        };
        let icons = test_icons();
        {
            let mut commands = world.commands();
            build_launcher_content(
                &mut commands,
                host,
                &state,
                &icons,
                SafeAreaInsets::default(),
                Vec2::new(1280.0, 720.0),
            );
        }
        world.flush();

        let texts: Vec<String> = world
            .query::<&Text>()
            .iter(&world)
            .map(|t| t.0.clone())
            .collect();
        assert!(texts.iter().any(|t| t == "Open"));
        assert!(texts.iter().any(|t| t == "Import"));
        assert!(texts.iter().any(|t| t == "Sample Game"));
        assert!(texts.iter().any(|t| t == "Logs"));
        // Host has header bar + scrollable game grid + bottom-right floating Logs button.
        let host_children = world.get::<Children>(host).expect("host children");
        assert_eq!(host_children.len(), 3);
        assert_eq!(
            world
                .query_filtered::<Entity, With<LauncherScrollArea>>()
                .iter(&world)
                .count(),
            1
        );
        assert_eq!(
            world
                .query_filtered::<Entity, With<GameCardNode>>()
                .iter(&world)
                .count(),
            1
        );
    }

    #[test]
    fn log_viewer_modal_lists_files_and_displays_opened_file_content() {
        let mut world = World::new();
        let host = world.spawn((LauncherContentHost, Node::default())).id();
        let sample_log = LogFileEntry {
            path: PathBuf::from("/tmp/hiraku-20261208-120000-42.log"),
            file_name: "hiraku-20261208-120000-42.log".to_string(),
            size_bytes: 512,
            modified_secs: 1_700_000_000,
            is_current: true,
        };
        let state = LauncherState {
            log_viewer: Some(LogViewerState {
                files: vec![sample_log.clone()],
                opened: None,
                status_note: None,
            }),
            ..Default::default()
        };
        let icons = test_icons();
        {
            let mut commands = world.commands();
            build_launcher_content(
                &mut commands,
                host,
                &state,
                &icons,
                SafeAreaInsets::default(),
                Vec2::new(390.0, 844.0),
            );
        }
        world.flush();

        let list_texts: Vec<String> = world
            .query::<&Text>()
            .iter(&world)
            .map(|t| t.0.clone())
            .collect();
        assert!(list_texts.iter().any(|t| t == "Logs (1)"));
        assert!(list_texts.iter().any(|t| t == "hiraku-20261208-120000-42.log"));
        assert!(list_texts.iter().any(|t| t == "Current"));

        // Now render opened file content view.
        let mut world2 = World::new();
        let host2 = world2.spawn((LauncherContentHost, Node::default())).id();
        let opened_state = LauncherState {
            log_viewer: Some(LogViewerState {
                files: vec![sample_log.clone()],
                opened: Some(OpenedLogFile {
                    entry: sample_log,
                    content: Ok(LogFileContent {
                        text: "2026-12-08 INFO boot\n2026-12-08 ERROR something failed".into(),
                        total_bytes: 58,
                        truncated_head_bytes: 0,
                    }),
                }),
                status_note: None,
            }),
            ..Default::default()
        };
        {
            let mut commands = world2.commands();
            build_launcher_content(
                &mut commands,
                host2,
                &opened_state,
                &icons,
                SafeAreaInsets::default(),
                Vec2::new(390.0, 844.0),
            );
        }
        world2.flush();

        let opened_texts: Vec<String> = world2
            .query::<&Text>()
            .iter(&world2)
            .map(|t| t.0.clone())
            .collect();
        assert!(opened_texts.iter().any(|t| t == "Back"));
        assert!(opened_texts.iter().any(|t| t.contains("INFO boot")));
        assert!(opened_texts.iter().any(|t| t.contains("ERROR something failed")));
    }

    #[test]
    fn library_scroll_area_computes_overflow_and_scrolls_with_wheel_and_touch() {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            bevy::transform::TransformPlugin,
            bevy::asset::AssetPlugin::default(),
            bevy::window::WindowPlugin::default(),
            bevy::input::InputPlugin,
            bevy::picking::DefaultPickingPlugins,
            bevy::image::ImagePlugin::default(),
            bevy::text::TextPlugin,
            bevy::ui::UiPlugin,
        ));
        app.init_asset::<TextureAtlasLayout>();
        app.add_message::<RequestRedraw>();

        let mut entries = Vec::new();
        for i in 0..10 {
            let mut e = sample_entry();
            e.entry_id = format!("game_{i}");
            e.display_name = format!("Game {i}");
            entries.push(e);
        }
        app.insert_resource(LauncherState {
            entries,
            ..Default::default()
        });
        app.add_systems(Update, (handle_scroll_wheel, handle_touch_scroll));

        // Landscape phone viewport (844x390 logical pixels)
        let window_entity = app
            .world_mut()
            .query_filtered::<Entity, With<PrimaryWindow>>()
            .single(app.world())
            .expect("primary window");
        {
            let mut win = app.world_mut().get_mut::<Window>(window_entity).unwrap();
            win.resolution.set(844.0, 390.0);
        }
        app.world_mut().spawn((
            LauncherCamera,
            IsDefaultUiCamera,
            Camera2d,
            Camera {
                computed: bevy::camera::ComputedCameraValues {
                    target_info: Some(bevy::camera::RenderTargetInfo {
                        physical_size: UVec2::new(844, 390),
                        scale_factor: 1.0,
                    }),
                    ..default()
                },
                ..default()
            },
        ));

        let root = app
            .world_mut()
            .spawn((
                LauncherRoot,
                Node {
                    width: percent(100.0),
                    height: percent(100.0),
                    flex_direction: FlexDirection::Column,
                    ..default()
                },
            ))
            .id();
        let host = app
            .world_mut()
            .spawn((
                LauncherContentHost,
                Node {
                    width: percent(100.0),
                    height: percent(100.0),
                    min_height: px(0.0),
                    flex_direction: FlexDirection::Column,
                    overflow: Overflow::clip(),
                    ..default()
                },
            ))
            .id();
        app.world_mut().entity_mut(root).add_child(host);

        let icons = test_icons();
        let state_snapshot = LauncherState {
            entries: app.world().resource::<LauncherState>().entries.clone(),
            ..Default::default()
        };
        {
            let mut commands = app.world_mut().commands();
            build_launcher_content(
                &mut commands,
                host,
                &state_snapshot,
                &icons,
                SafeAreaInsets::default(),
                Vec2::new(844.0, 390.0),
            );
        }
        app.update();
        app.update();

        let (computed, pos) = app
            .world_mut()
            .query_filtered::<(&ComputedNode, &ScrollPosition), With<LauncherScrollArea>>()
            .single(app.world())
            .expect("scroll area");
        assert!(
            computed.size().y <= 340.0,
            "scroll area height should stay bounded inside 390px viewport minus header, got {}",
            computed.size().y
        );
        assert!(
            computed.content_size().y > computed.size().y + 50.0,
            "10 cards must overflow scroll area: content_size={:?}, size={:?}",
            computed.content_size(),
            computed.size()
        );
        assert_eq!(pos.y, 0.0);

        // Wheel scroll down
        app.world_mut().write_message(MouseWheel {
            unit: MouseScrollUnit::Pixel,
            x: 0.0,
            y: -80.0,
            window: window_entity,
            phase: TouchPhase::Moved,
        });
        app.update();
        let wheel_y = app
            .world_mut()
            .query_filtered::<&ScrollPosition, With<LauncherScrollArea>>()
            .single(app.world())
            .unwrap()
            .y;
        assert!(wheel_y > 0.0, "expected wheel scroll to advance ScrollPosition.y, got {wheel_y}");

        // Touch drag upward (scroll further down) and release
        for (phase, y) in [
            (TouchPhase::Started, 300.0),
            (TouchPhase::Moved, 260.0),
            (TouchPhase::Moved, 200.0),
            (TouchPhase::Ended, 200.0),
        ] {
            app.world_mut().write_message(WindowEvent::TouchInput(
                bevy::input::touch::TouchInput {
                    phase,
                    position: Vec2::new(400.0, y),
                    window: window_entity,
                    force: None,
                    id: 42,
                },
            ));
            app.update();
        }
        let touch_y = app
            .world_mut()
            .query_filtered::<&ScrollPosition, With<LauncherScrollArea>>()
            .single(app.world())
            .unwrap()
            .y;
        assert!(
            touch_y > wheel_y,
            "expected touch drag to scroll further down: wheel_y={wheel_y}, touch_y={touch_y}"
        );
        assert_eq!(
            app.world().resource::<LauncherState>().touch_scroll.suppress_touch_id,
            Some(42),
            "releasing a touch scroll drag must suppress only that drag touch's synthetic tap click"
        );
    }

    #[test]
    fn ios_bundled_noto_sans_sc_loads_and_registers_family() {
        let font_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("assets/fonts/NotoSansSC-VariableFont_wght.ttf");
        let bytes = std::fs::read(&font_path)
            .unwrap_or_else(|e| panic!("expected bundled font at {}: {e}", font_path.display()));
        let font = Font::from_bytes(bytes);

        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            bevy::asset::AssetPlugin::default(),
            bevy::text::TextPlugin,
        ));
        let handle = app.world_mut().resource_mut::<Assets<Font>>().add(font);
        app.insert_resource(LauncherBundledFont(Some(handle)));
        app.update();

        let mut font_cx = app.world_mut().resource_mut::<bevy::text::FontCx>();
        assert!(
            font_cx.collection.family_id("Noto Sans SC").is_some(),
            "NotoSansSC-VariableFont_wght.ttf must register under family 'Noto Sans SC'"
        );
    }
}
