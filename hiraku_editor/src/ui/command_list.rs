//! Left column: Multi-tab Script Editor with Visual Command List.
//!
//! Built with Bevy 0.20 `bsn!` and official `bevy_feathers` controls.

use std::collections::BTreeSet;

use bevy::{
    feathers::{
        constants::{fonts, size},
        controls::{
            ButtonVariant, FeathersTextInput, FeathersTextInputContainer, FeathersToolButton,
        },
        font_styles::InheritableFont,
    },
    input::mouse::{MouseScrollUnit, MouseWheel},
    input_focus::{FocusCause, InputFocus},
    picking::{cursor::EntityCursor, hover::HoverMap},
    prelude::*,
    text::{EditableText, FontSourceTemplate, TextEdit, TextEditChange},
    ui_widgets::Activate,
    window::{PrimaryWindow, RequestRedraw, SystemCursorIcon},
};

use hiraku_engine::runtime_control::RuntimeControlStatus;

use crate::icons::{self, Icon};
use crate::layout::{Tooltip, WorkbenchWorkspaceTab};
use crate::model::{
    AsyncExecMode, CommandFields, CommandItem, CommandKind, EditorProject, NewCommandPreset,
    ScriptBlockSpan, TaskBindingAnalysis, command_list::CommandCategory,
    command_subtree_end, extract_script_block_spans, graph::display_script_name,
    movable_sibling_indices, task_color,
};
use crate::theme::{colors, command_accent};
use crate::ui::quick_jump::{CreateModalState, suggest_next_script_path};
use crate::ui::toolbar::PreviewLaunchRequest;

#[derive(Component, Default, Clone, Copy)]
pub struct CommandListPanelRoot;

#[derive(Component, Default, Clone, Copy)]
pub struct ScriptTabBarScrollArea;

#[derive(Component, Default, Clone, Copy)]
pub struct ScriptTabBarContainer;

#[derive(Component, Default, Clone, Copy)]
pub struct CommandListScrollViewport;

#[derive(Component, Default, Clone, Copy)]
pub struct CommandListScrollArea;

#[derive(Component, Default, Clone, Copy)]
pub struct CommandListBody;

#[derive(Component, Default, Clone, Copy)]
struct CommandDropIndicator;

#[derive(Component, Default, Clone, Copy)]
struct CommandDragGhost;

#[derive(Component, Default, Clone, Copy)]
struct CommandDragGhostDot;

#[derive(Component, Default, Clone, Copy)]
struct CommandDragGhostText;

#[derive(Component, Default, Clone, Copy)]
struct CommandSeamAddOverlay;

#[derive(Component, Default, Clone, Copy)]
struct CommandSeamAddLine;

#[derive(Component, Default, Clone, Copy)]
struct CommandSeamAddButton;

#[derive(Component, Default, Clone, Copy)]
struct CommandSeamAddIcon;

#[derive(Component, Default, Clone, Copy)]
struct CommandContextMenuOverlay;

#[derive(Component, Default, Clone, Copy)]
struct CommandPickerFilterInput;

#[derive(Component, Default, Clone, Copy)]
struct CommandPickerCategoryBar;

#[derive(Component, Clone, Copy, Default)]
struct CommandPickerCategoryBtn {
    category: Option<CommandCategory>,
}

#[derive(Component, Default, Clone, Copy)]
struct CommandPickerScrollArea;

#[derive(Component, Default, Clone, Copy)]
struct CommandPickerListContainer;

#[derive(Component, Clone)]
enum CommandContextMenuItem {
    PlayFromHere { cmd_id: usize },
    OpenInsertAfter { cmd_id: usize },
    OpenInsertInside { cmd_id: usize },
    AddElseBranch { cmd_id: usize },
    InsertAfterPreset { cmd_id: usize, preset: NewCommandPreset },
    InsertInsidePreset { cmd_id: usize, preset: NewCommandPreset },
    AppendPreset { preset: NewCommandPreset },
    Duplicate { cmd_id: usize },
    MoveUp { cmd_id: usize },
    MoveDown { cmd_id: usize },
    SplitDeferredAwait { cmd_id: usize },
    JumpToCommand { target_cmd_id: usize },
    Delete { cmd_id: usize },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CommandMenuMode {
    Actions,
    InsertAfter,
    InsertInside,
    Append,
}

#[derive(Clone, Debug)]
struct OpenCommandContextMenu {
    cmd_id: usize,
    anchor_local: Vec2,
    mode: CommandMenuMode,
    category: Option<CommandCategory>,
    filter: String,
    dirty: bool,
    list_dirty: bool,
    pending_focus: bool,
    just_opened: bool,
}

impl OpenCommandContextMenu {
    fn new(cmd_id: usize, anchor_local: Vec2, mode: CommandMenuMode) -> Self {
        Self {
            cmd_id,
            anchor_local,
            mode,
            category: None,
            filter: String::new(),
            dirty: true,
            list_dirty: true,
            pending_focus: mode != CommandMenuMode::Actions,
            just_opened: true,
        }
    }
}

#[derive(Resource, Default)]
struct CommandContextMenuState {
    open: Option<OpenCommandContextMenu>,
    last_bottom_append_click: Option<f64>,
}

#[derive(Resource, Default)]
struct CommandSeamAddState {
    /// Currently hovered command row: `(entity, cmd_id, hover_start_secs)`.
    hovered_row: Option<(Entity, usize, f64)>,
    seam_hovered: bool,
    active_target: Option<(Entity, usize)>,
    alpha: f32,
}

#[derive(Component, Default, Clone, Copy)]
struct BottomAppendBar;

#[derive(Component, Clone, Default)]
struct ScriptTabButton {
    path: String,
}

#[derive(Component, Clone, Default)]
struct CloseTabButton {
    path: String,
}

#[derive(Component, Clone, Copy, Default)]
struct CommandRowButton {
    row_position: usize,
    command_index: usize,
    selected: bool,
    playing: bool,
    is_invalid_await: bool,
}

#[derive(Component, Clone, Copy, Default)]
struct CommandRowLineLabel {
    command_index: usize,
    line: usize,
}

#[derive(Component, Clone, Copy, Default)]
struct CommandRowSummaryLabel {
    command_index: usize,
}

#[derive(Component, Clone, Copy)]
struct CommandRowIndentGuide {
    command_index: usize,
    level: usize,
    owner_kind: CommandKind,
}

impl Default for CommandRowIndentGuide {
    fn default() -> Self {
        Self {
            command_index: 0,
            level: 0,
            owner_kind: CommandKind::ControlFlow,
        }
    }
}

#[derive(Component, Clone, Copy, Default)]
struct CommandBlockFoldToggle {
    command_id: usize,
}

#[derive(Component, Clone, Copy, Default)]
struct DeclarationsDrawerToggle;

#[derive(Component, Clone, Default)]
struct BlockDividerRow {
    block_id: String,
    first_cmd_idx: usize,
    start_line: usize,
    end_line: usize,
}

#[derive(Component, Clone, Copy, Default)]
struct TaskBadgeJumpButton {
    target_cmd_id: usize,
}

#[derive(Component, Clone, Default)]
struct SearchResultRow {
    path: String,
    command_index: Option<usize>,
    line: Option<usize>,
}

const CMD_ROW_HEIGHT: f32 = 26.0;
const CMD_ROW_GAP: f32 = 2.0;
const CMD_ROW_PITCH: f32 = CMD_ROW_HEIGHT + CMD_ROW_GAP;
/// Scripts with `<= VIRTUALIZE_THRESHOLD` rows render all rows once so scrolling never
/// despawns/respawns entities; larger scripts (e.g. 2,000+ lines) switch to windowed rendering.
const VIRTUALIZE_THRESHOLD: usize = 400;
const VIRTUAL_OVERSCAN_ROWS: usize = 28;
const VIRTUAL_BUCKET_ROWS: usize = 16;

#[derive(Resource, Default)]
struct CommandListSyncState {
    last_revision: u64,
    last_content_revision: u64,
    last_playing_cmd: Option<usize>,
    last_window_bucket: usize,
    last_active_tab: Option<String>,
    last_row_click: Option<(usize, f64)>,
    last_cull_scroll_y: f32,
    last_cull_viewport_h: f32,
    last_cull_row_count: usize,
    pending_tab_scroll_frames: u8,
    declarations_expanded: bool,
    last_declarations_expanded: bool,
    last_effective_decl_expanded: bool,
    collapsed_blocks: BTreeSet<usize>,
    fold_revision: u64,
    last_fold_revision: u64,
    last_expand_all_ifs: bool,
    last_selected_graph_node: Option<String>,
    cached_metrics_valid: bool,
    cached_metrics_revision: u64,
    cached_metrics_decl_expanded: bool,
    cached_metrics_fold_revision: u64,
    cached_metrics_expand_ifs: bool,
    cached_metrics: (usize, f32, f32),
    cached_blocks_valid: bool,
    cached_blocks_revision: u64,
    cached_blocks_expand_ifs: bool,
    cached_blocks_tab: Option<String>,
    cached_blocks: Vec<ScriptBlockSpan>,
}

#[derive(Clone, Debug)]
struct ActiveCommandDrag {
    source_tab: String,
    source_cmd_id: usize,
    source_subtree_end: usize,
    source_indent: usize,
    from_sibling_pos: usize,
    slot_boundaries: Vec<usize>,
    press_cursor_logical: Vec2,
    is_dragging: bool,
    target_slot: Option<usize>,
    summary: String,
    accent: Color,
}

#[derive(Resource, Default)]
struct CommandDragState {
    active: Option<ActiveCommandDrag>,
}

pub struct CommandListPlugin;

impl Plugin for CommandListPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<CommandListSyncState>()
            .init_resource::<CommandDragState>()
            .init_resource::<CommandSeamAddState>()
            .init_resource::<CommandContextMenuState>()
            .add_systems(
                Update,
                (
                    handle_tab_bar_scroll,
                    handle_command_list_scroll,
                    handle_command_picker_scroll,
                    update_command_list_drag,
                    rebuild_command_list_on_change,
                    sync_active_tab_scroll,
                    cull_offscreen_command_rows,
                    update_command_seam_add_overlay,
                    dismiss_command_context_menu,
                    sync_command_context_menu_ui,
                    sync_command_picker_list_ui,
                    animate_playing_command_pulse,
                )
                    .chain(),
            );
    }
}

pub fn command_list_panel_scene() -> impl Scene {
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
        CommandListPanelRoot
        BackgroundColor({colors::PANEL_BG})
        BorderColor::all(colors::PANEL_BORDER)
        Children [
            // Top tab strip + mode toggle
            Node {
                width: percent(100),
                height: px(34),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                padding: UiRect::axes(px(6), px(4)),
                column_gap: px(4),
                border: UiRect::bottom(px(1)),
            }
            BackgroundColor({colors::PANEL_HEADER_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                // Clipped horizontal scroll viewport for open script tabs (never expands left pane width)
                Node {
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_width: px(0),
                    height: percent(100),
                    overflow: Overflow::clip(),
                }
                Children [
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(0),
                        right: px(0),
                        top: px(0),
                        bottom: px(0),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        overflow: Overflow {
                            x: OverflowAxis::Scroll,
                            y: OverflowAxis::Clip,
                        },
                    }
                    ScriptTabBarScrollArea
                    ScrollPosition::default()
                    Pickable::default()
                    Children [
                        Node {
                            height: percent(100),
                            flex_shrink: 0.0,
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: px(4),
                        }
                        ScriptTabBarContainer
                    ]
                ]
                --
                @FeathersToolButton {
                    @caption: bsn! { @{icons::button_icon(Icon::Plus, 14.0)} },
                    @variant: ButtonVariant::Plain,
                }
                Tooltip("New Script")
                on(on_new_script_clicked)
            ]
            --
            // Scrollable Command List body + drag-and-drop overlay viewport
            Node {
                width: percent(100),
                flex_grow: 1.0,
                flex_basis: px(0),
                min_width: px(0),
                min_height: px(0),
                overflow: Overflow::clip(),
            }
            CommandListScrollViewport
            Children [
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    right: px(0),
                    top: px(0),
                    bottom: px(0),
                    min_width: px(0),
                    min_height: px(0),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    overflow: Overflow {
                        x: OverflowAxis::Clip,
                        y: OverflowAxis::Scroll,
                    },
                    padding: UiRect::all(px(6)),
                }
                CommandListScrollArea
                ScrollPosition::default()
                Pickable::default()
                Children [
                    Node {
                        width: percent(100),
                        min_width: px(0),
                        flex_shrink: 0.0,
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        row_gap: px(2),
                    }
                    CommandListBody
                ]
                --
                // Live horizontal drop insertion indicator line (visible during row drag)
                Node {
                    position_type: PositionType::Absolute,
                    left: px(6),
                    right: px(6),
                    top: px(0),
                    height: px(2.5),
                    display: Display::None,
                    align_items: AlignItems::Center,
                    border_radius: BorderRadius::all(px(2)),
                }
                ZIndex(20)
                CommandDropIndicator
                BackgroundColor({colors::ROW_SELECTED_BORDER})
                Pickable::IGNORE
                Children [
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(-3.5),
                        top: px(-2.25),
                        width: px(7),
                        height: px(7),
                        border_radius: BorderRadius::all(px(99)),
                    }
                    BackgroundColor({colors::ROW_SELECTED_BORDER})
                    Pickable::IGNORE
                ]
                --
                // Floating ghost pill following the cursor while dragging a command row
                Node {
                    position_type: PositionType::Absolute,
                    left: px(10),
                    right: px(10),
                    top: px(0),
                    height: px(CMD_ROW_HEIGHT),
                    display: Display::None,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(7),
                    padding: UiRect::axes(px(8), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(5)),
                    overflow: Overflow::clip(),
                }
                ZIndex(25)
                CommandDragGhost
                BackgroundColor({Color::srgba(0.14, 0.16, 0.20, 0.94)})
                BorderColor::all(colors::ROW_SELECTED_BORDER)
                Pickable::IGNORE
                Children [
                    Node {
                        width: px(8),
                        height: px(8),
                        flex_shrink: 0.0,
                        border_radius: BorderRadius::all(px(99)),
                    }
                    CommandDragGhostDot
                    BackgroundColor({colors::ROW_SELECTED_BORDER})
                    Pickable::IGNORE
                    --
                    Text("")
                    CommandDragGhostText
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(11.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    TextLayout { linebreak: LineBreak::NoWrap }
                    Pickable::IGNORE
                ]
                --
                // Scheme A: Floating bottom-seam `+` insertion bar (zero layout shift, smooth fade-in)
                Node {
                    position_type: PositionType::Absolute,
                    left: px(6),
                    right: px(6),
                    top: px(0),
                    height: px(16),
                    display: Display::None,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::Center,
                }
                ZIndex(22)
                CommandSeamAddOverlay
                Pickable::IGNORE
                Children [
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(0),
                        right: px(0),
                        top: px(7.25),
                        height: px(1.5),
                        border_radius: BorderRadius::all(px(1)),
                    }
                    CommandSeamAddLine
                    BackgroundColor({colors::ROW_SELECTED_BORDER.with_alpha(0.0)})
                    Pickable::IGNORE
                    --
                    Node {
                        width: px(26),
                        height: px(16),
                        display: Display::Flex,
                        justify_content: JustifyContent::Center,
                        align_items: AlignItems::Center,
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(99)),
                    }
                    CommandSeamAddButton
                    BackgroundColor({Color::srgba(0.14, 0.16, 0.21, 0.0)})
                    BorderColor::all(colors::ROW_SELECTED_BORDER.with_alpha(0.0))
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_seam_add_over)
                    on(on_seam_add_out)
                    on(on_seam_add_press)
                    Children [
                        Text({Icon::Plus.unicode()})
                        CommandSeamAddIcon
                        icons::LucideIconGlyph
                        TextFont {
                            font: FontSourceTemplate::Handle(icons::LUCIDE_FONT),
                            font_size: FontSize::Px(10.5),
                        }
                        TextColor({colors::TEXT_PRIMARY.with_alpha(0.0)})
                        Pickable::IGNORE
                    ]
                ]
            ]
            --
            // Floating right-click Command context menu & categorized preset picker
            Node {
                position_type: PositionType::Absolute,
                left: px(0),
                top: px(0),
                min_width: px(168),
                max_width: px(320),
                display: Display::None,
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(6)),
                row_gap: px(4),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(7)),
            }
            ZIndex(90)
            CommandContextMenuOverlay
            BackgroundColor({Color::srgb(0.105, 0.112, 0.128)})
            BorderColor::all(Color::srgb(0.24, 0.26, 0.31))
            Pickable::default()
            on(on_command_ctx_menu_backdrop_press)
        ]
    }
}

fn on_new_script_clicked(
    _: On<Activate>,
    project: Res<EditorProject>,
    mut create_modal: ResMut<CreateModalState>,
) {
    let target_folder = project
        .active_tab
        .as_deref()
        .and_then(crate::model::graph::nested_story_folder);
    let suggested = suggest_next_script_path(&project, target_folder.as_deref());
    create_modal.open_for_script(suggested, None);
}

fn on_tab_press(
    mut press: On<PointerPress>,
    tabs: Query<&ScriptTabButton>,
    mut project: ResMut<EditorProject>,
) {
    if let Ok(tab) = tabs.get(press.event_target()) {
        match press.button {
            PointerButton::Primary => {
                project.open_script(&tab.path);
                press.propagate(false);
            }
            PointerButton::Middle => {
                if project.open_tabs.len() > 1 {
                    project.close_tab(&tab.path);
                    press.propagate(false);
                }
            }
            _ => {}
        }
    }
}

fn on_tab_close_press(
    mut press: On<PointerPress>,
    closes: Query<&CloseTabButton>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(btn) = closes.get(press.event_target()) {
        project.close_tab(&btn.path);
        press.propagate(false);
    }
}

#[derive(Clone, Debug)]
enum VisibleRow {
    DeclarationsHeader { count: usize, expanded: bool },
    BlockHeader { block_idx: usize, first_cmd_idx: usize },
    Command(usize),
}

fn ensure_cached_blocks<'a>(
    project: &EditorProject,
    sync: &'a mut CommandListSyncState,
) -> &'a [ScriptBlockSpan] {
    if sync.cached_blocks_valid
        && sync.cached_blocks_revision == project.content_revision
        && sync.cached_blocks_expand_ifs == project.expand_all_if_blocks
        && sync.cached_blocks_tab == project.active_tab
    {
        return &sync.cached_blocks;
    }
    sync.cached_blocks = match project.active_doc() {
        Some(doc) if !doc.is_ui_script => extract_script_block_spans(
            &doc.path,
            &doc.source,
            project.expand_all_if_blocks,
            &project.script_may_return,
        ),
        _ => Vec::new(),
    };
    sync.cached_blocks_valid = true;
    sync.cached_blocks_revision = project.content_revision;
    sync.cached_blocks_expand_ifs = project.expand_all_if_blocks;
    sync.cached_blocks_tab = project.active_tab.clone();
    &sync.cached_blocks
}

fn innermost_block_idx(blocks: &[ScriptBlockSpan], line: usize) -> Option<usize> {
    blocks
        .iter()
        .enumerate()
        .filter(|(_, b)| line >= b.start_line && line <= b.end_line)
        .min_by_key(|(_, b)| b.end_line.saturating_sub(b.start_line))
        .map(|(i, _)| i)
}

fn leading_declaration_range(commands: &[CommandItem]) -> Option<(usize, usize, usize)> {
    let mut start = None;
    let mut i = 0;
    while i < commands.len() {
        let item = &commands[i];
        if item.indent == 0 && item.kind == CommandKind::Comment {
            i += 1;
            continue;
        }
        if item.indent == 0 && item.kind == CommandKind::Declaration {
            start = Some(i);
        }
        break;
    }
    let decl_start = start?;
    let mut end = decl_start;
    let mut count = 0usize;
    while end < commands.len() {
        let item = &commands[end];
        if item.indent == 0 && item.kind == CommandKind::Declaration {
            count += 1;
            end = command_subtree_end(commands, end);
        } else {
            break;
        }
    }
    (count > 0).then_some((decl_start, end, count))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CommandGroupFrame {
    /// First visible row index (inclusive) covered by this top-level card.
    start_row: usize,
    /// Last visible row index (inclusive) covered by this top-level card.
    end_row: usize,
    /// True when `start_row` is a `VisibleRow::BlockHeader` row (uses top breathing inset).
    has_header_row: bool,
    /// Optional Node Graph block ID (`ScriptBlockSpan::block_id`) associated with this card.
    block_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BranchSeparatorLine {
    /// Visible row index of the `else if` / `else` command header.
    row_pos: usize,
    /// Indentation level of the `if / else if / else` chain.
    indent: usize,
}

#[derive(Clone, Debug, Default)]
struct CommandListGroupLayout {
    /// Depth-0 top-level enclosing cards only (zero Russian-doll nested boxes).
    top_frames: Vec<CommandGroupFrame>,
    /// Subtle horizontal branch hairlines above `else if` / `else` rows at any nesting level.
    branch_separators: Vec<BranchSeparatorLine>,
    /// Optional Node Graph `blocks` index for structured block opener commands.
    graph_badge_for_cmd: Vec<Option<usize>>,
    /// Per-command hidden child count when that command is a collapsed structured block opener.
    collapsed_child_counts: Vec<Option<usize>>,
}

/// Returns `true` when `commands[idx]` opens a structured block group (`if`, `while`, `choice`,
/// non-empty `option`, `par`, `seq`, scoped block, or multi-line declaration) that owns indented
/// child statements. `else if` and `else` return `false` because they attach to their leading `if`.
fn is_structured_group_start(commands: &[CommandItem], idx: usize) -> bool {
    let Some(item) = commands.get(idx) else {
        return false;
    };
    let has_children = commands
        .get(idx + 1)
        .is_some_and(|next| next.indent > item.indent);
    if !has_children {
        return false;
    }
    match &item.fields {
        CommandFields::If { is_else_if, .. } => !*is_else_if,
        CommandFields::Else => false,
        CommandFields::While { .. }
        | CommandFields::Choice { .. }
        | CommandFields::ChoiceOption { .. }
        | CommandFields::AsyncBlock { .. }
        | CommandFields::ScopedBlock { .. } => true,
        _ => item.kind == CommandKind::Declaration,
    }
}

fn is_if_chain_continuation(item: &CommandItem) -> bool {
    matches!(
        item.fields,
        CommandFields::If {
            is_else_if: true,
            ..
        } | CommandFields::Else
    )
}

/// Computes `(end_cmd_idx_exclusive, branch_cmd_indices)` for a structured group starting at
/// `start_idx`. For an `if` statement, `command_subtree_end` already spans the full AST `if /
/// else if / else` chain; we also collect the direct `else if` / `else` branch rows at
/// `base_indent` so the group frame renders subtle branch separators between them.
fn structured_group_cmd_range(commands: &[CommandItem], start_idx: usize) -> (usize, Vec<usize>) {
    let base_indent = commands[start_idx].indent;
    let mut end = command_subtree_end(commands, start_idx);
    let mut branches = Vec::new();
    if matches!(
        commands[start_idx].fields,
        CommandFields::If {
            is_else_if: false,
            ..
        }
    ) {
        // Collect any direct `else if` / `else` continuations already inside `start_idx`'s AST span.
        for c in (start_idx + 1)..end {
            if commands[c].indent == base_indent && is_if_chain_continuation(&commands[c]) {
                branches.push(c);
            }
        }
        // Also extend past any immediately following continuation if spans were separated.
        while end < commands.len()
            && commands[end].indent == base_indent
            && is_if_chain_continuation(&commands[end])
        {
            branches.push(end);
            end = command_subtree_end(commands, end);
        }
    }
    (end, branches)
}

/// Returns the `blocks` index if a top-level straight-line `BlockHeader` should be emitted before
/// `commands[idx]`. Nested commands (`indent > 0`) and structured block openers (`if`, `while`,
/// `choice`, `par`, `seq`, etc.) are grouped directly by nested `CommandGroupFrame`s instead of
/// fragmented CFG `Block #N` headers.
fn top_level_block_header_for_cmd(
    commands: &[CommandItem],
    idx: usize,
    blocks: &[ScriptBlockSpan],
    decl_range: Option<(usize, usize, usize)>,
    emitted_blocks: &mut [bool],
) -> Option<usize> {
    if blocks.len() < 2 {
        return None;
    }
    let item = &commands[idx];
    if item.indent > 0 || is_structured_group_start(commands, idx) || is_if_chain_continuation(item)
    {
        return None;
    }
    if decl_range.is_some_and(|(s, e, _)| idx >= s && idx < e) {
        return None;
    }
    let b_idx = innermost_block_idx(blocks, item.line)?;
    if emitted_blocks[b_idx] {
        return None;
    }
    emitted_blocks[b_idx] = true;
    Some(b_idx)
}

/// Returns `Some(end_cmd_exclusive)` if `commands[idx]` is a collapsed structured block whose
/// body should be hidden (auto-expanded whenever `selected_cmd` targets a command inside it).
fn collapsed_structured_block_end(
    commands: &[CommandItem],
    idx: usize,
    collapsed_blocks: &BTreeSet<usize>,
    selected_cmd: Option<usize>,
) -> Option<usize> {
    if !is_structured_group_start(commands, idx)
        || !collapsed_blocks.contains(&commands[idx].id)
    {
        return None;
    }
    let (end_cmd, _) = structured_group_cmd_range(commands, idx);
    if end_cmd <= idx + 1 {
        return None;
    }
    if let Some(sel) = selected_cmd
        && commands[(idx + 1)..end_cmd].iter().any(|c| c.id == sel)
    {
        return None;
    }
    Some(end_cmd)
}

fn build_visible_rows(
    commands: &[CommandItem],
    analysis: &TaskBindingAnalysis,
    blocks: &[ScriptBlockSpan],
    declarations_expanded: bool,
    collapsed_blocks: &BTreeSet<usize>,
    selected_cmd: Option<usize>,
) -> Vec<VisibleRow> {
    let decl_range = leading_declaration_range(commands);
    let effective_expanded = declarations_expanded
        || decl_range.is_some_and(|(s, e, _)| {
            selected_cmd.is_some_and(|sel| sel >= s && sel < e)
        });
    let mut emitted_blocks = vec![false; blocks.len()];
    let mut out = Vec::with_capacity(commands.len() + blocks.len() + 1);
    let mut idx = 0usize;
    while idx < commands.len() {
        if let Some((decl_start, decl_end, count)) = decl_range
            && idx == decl_start
        {
            out.push(VisibleRow::DeclarationsHeader {
                count,
                expanded: effective_expanded,
            });
            if !effective_expanded {
                idx = decl_end;
                continue;
            }
        }
        if !analysis.folded_consumer_cmds.contains_key(&idx) {
            if let Some(b_idx) = top_level_block_header_for_cmd(
                commands,
                idx,
                blocks,
                decl_range,
                &mut emitted_blocks,
            ) {
                out.push(VisibleRow::BlockHeader {
                    block_idx: b_idx,
                    first_cmd_idx: idx,
                });
            }
            out.push(VisibleRow::Command(idx));
            if let Some(end_cmd) =
                collapsed_structured_block_end(commands, idx, collapsed_blocks, selected_cmd)
            {
                idx = end_cmd;
                continue;
            }
        }
        idx += 1;
    }
    out
}

/// Computes top-level enclosing cards (depth 0 only), subtle internal `else if` / `else` branch
/// hairlines at any nesting depth, inline Node Graph badges, and collapsed child counts.
///
/// Nested scopes (`indent >= 1`) rely on clean continuous vertical block rails + folding chevrons
/// instead of stacked 4-sided boxes, keeping narrow sidebars uncluttered.
fn build_command_group_layout(
    commands: &[CommandItem],
    visible_rows: &[VisibleRow],
    blocks: &[ScriptBlockSpan],
    collapsed_blocks: &BTreeSet<usize>,
    selected_cmd: Option<usize>,
) -> CommandListGroupLayout {
    let mut cmd_to_row: Vec<Option<usize>> = vec![None; commands.len()];
    for (r_pos, row) in visible_rows.iter().enumerate() {
        if let VisibleRow::Command(cmd_idx) = *row
            && cmd_idx < cmd_to_row.len()
        {
            cmd_to_row[cmd_idx] = Some(r_pos);
        }
    }

    let mut top_frames: Vec<CommandGroupFrame> = Vec::new();
    let mut top_level_ranges: Vec<(usize, usize)> = Vec::new();

    // 1. Top-level straight-line CFG block cards (only those that emitted a `BlockHeader`).
    if blocks.len() >= 2 {
        for (r_pos, row) in visible_rows.iter().enumerate() {
            let VisibleRow::BlockHeader { block_idx, .. } = *row else {
                continue;
            };
            let Some(span) = blocks.get(block_idx) else {
                continue;
            };
            let mut end_row = r_pos;
            for next_r in (r_pos + 1)..visible_rows.len() {
                match visible_rows[next_r] {
                    VisibleRow::Command(cmd_idx) if commands[cmd_idx].line <= span.end_line => {
                        end_row = next_r;
                    }
                    _ => break,
                }
            }
            top_level_ranges.push((r_pos, end_row));
            top_frames.push(CommandGroupFrame {
                start_row: r_pos,
                end_row,
                has_header_row: true,
                block_id: Some(span.block_id.clone()),
            });
        }
    }

    // 2. Structured blocks:
    //    - Top-level (`indent == 0`, not inside a top-level CFG beat card) gets ONE enclosing card.
    //    - Nested (`indent > 0`) gets NO 4-sided box (clean single vertical rail instead), while
    //      retaining branch hairlines, fold state, and clickable Node Graph badges.
    let mut branch_separators: Vec<BranchSeparatorLine> = Vec::new();
    let mut graph_badge_for_cmd: Vec<Option<usize>> = vec![None; commands.len()];
    let mut collapsed_child_counts: Vec<Option<usize>> = vec![None; commands.len()];

    for cmd_idx in 0..commands.len() {
        let Some(start_row) = cmd_to_row[cmd_idx] else {
            continue;
        };
        if !is_structured_group_start(commands, cmd_idx) {
            continue;
        }
        let (end_cmd, branch_cmds) = structured_group_cmd_range(commands, cmd_idx);

        let matched_block_idx = if blocks.len() >= 2 {
            innermost_block_idx(blocks, commands[cmd_idx].line)
                .filter(|&b| blocks[b].start_line == commands[cmd_idx].line)
        } else {
            None
        };
        if let Some(b_idx) = matched_block_idx {
            graph_badge_for_cmd[cmd_idx] = Some(b_idx);
        }

        if let Some(collapsed_end) =
            collapsed_structured_block_end(commands, cmd_idx, collapsed_blocks, selected_cmd)
        {
            collapsed_child_counts[cmd_idx] = Some(collapsed_end.saturating_sub(cmd_idx + 1));
            if commands[cmd_idx].indent == 0
                && !top_level_ranges
                    .iter()
                    .any(|&(s, e)| start_row >= s && start_row <= e)
            {
                top_frames.push(CommandGroupFrame {
                    start_row,
                    end_row: start_row,
                    has_header_row: false,
                    block_id: matched_block_idx.map(|b| blocks[b].block_id.clone()),
                });
            }
            continue;
        }

        for b_cmd in branch_cmds {
            if let Some(b_row) = cmd_to_row[b_cmd] {
                branch_separators.push(BranchSeparatorLine {
                    row_pos: b_row,
                    indent: commands[cmd_idx].indent,
                });
            }
        }

        if commands[cmd_idx].indent == 0 {
            let mut end_row = start_row;
            for c in (cmd_idx + 1)..end_cmd {
                if let Some(r) = cmd_to_row[c]
                    && r > end_row
                {
                    end_row = r;
                }
            }
            if end_row > start_row
                && !top_level_ranges
                    .iter()
                    .any(|&(s, e)| start_row >= s && end_row <= e)
            {
                top_frames.push(CommandGroupFrame {
                    start_row,
                    end_row,
                    has_header_row: false,
                    block_id: matched_block_idx.map(|b| blocks[b].block_id.clone()),
                });
            }
        }
    }

    top_frames.sort_by_key(|f| f.start_row);
    CommandListGroupLayout {
        top_frames,
        branch_separators,
        graph_badge_for_cmd,
        collapsed_child_counts,
    }
}

fn indent_rail_style(owner_kind: CommandKind, is_active_branch: bool) -> (Color, f32) {
    if is_active_branch {
        (colors::ROW_SELECTED_BORDER, 2.0)
    } else if owner_kind == CommandKind::Sequence {
        (colors::CMD_SEQUENCE.with_alpha(0.65), 2.0)
    } else if matches!(
        owner_kind,
        CommandKind::ControlFlow | CommandKind::Choice | CommandKind::ChoiceOption
    ) {
        (command_accent(owner_kind).with_alpha(0.38), 1.5)
    } else {
        (colors::INDENT_GUIDE, 1.0)
    }
}

fn on_block_divider_press(
    mut press: On<PointerPress>,
    q_div: Query<&BlockDividerRow>,
    runtime_status: Option<Res<RuntimeControlStatus>>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(div) = q_div.get(press.event_target()) {
        let active_path = project.active_tab.clone();
        let playing_line = active_path.as_deref().and_then(|script_path| {
            runtime_status.as_deref().and_then(|s| {
                (s.current_script.as_deref() == Some(script_path))
                    .then_some(s.current_line)
                    .flatten()
                    .filter(|&l| l >= div.start_line && l <= div.end_line)
            })
        });
        if let (Some(script_path), Some(line)) = (active_path.as_deref(), playing_line) {
            project.jump_to_playing_line(script_path, line);
        } else {
            project.select_command(Some(div.first_cmd_idx));
        }
        project.select_graph_node(Some(div.block_id.clone()));
        press.propagate(false);
    }
}

fn on_command_block_fold_press(
    mut press: On<PointerPress>,
    q_toggle: Query<&CommandBlockFoldToggle>,
    mut sync: ResMut<CommandListSyncState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(toggle) = q_toggle.get(press.event_target()) {
        if !sync.collapsed_blocks.remove(&toggle.command_id) {
            sync.collapsed_blocks.insert(toggle.command_id);
        }
        sync.fold_revision = sync.fold_revision.wrapping_add(1);
        sync.cached_metrics_valid = false;
        redraw.write(RequestRedraw);
        press.propagate(false);
    }
}

fn on_declarations_drawer_toggle(
    mut press: On<PointerPress>,
    mut sync: ResMut<CommandListSyncState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    sync.declarations_expanded = !sync.declarations_expanded;
    redraw.write(RequestRedraw);
    press.propagate(false);
}

fn on_task_badge_jump_press(
    mut press: On<PointerPress>,
    badges: Query<&TaskBadgeJumpButton>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(badge) = badges.get(press.event_target()) {
        project.select_command(Some(badge.target_cmd_id));
        project.pending_scroll_to_command = Some(badge.target_cmd_id);
        press.propagate(false);
    }
}

#[allow(clippy::too_many_arguments)]
fn on_command_row_press(
    mut press: On<PointerPress>,
    rows: Query<&CommandRowButton>,
    windows: Query<&Window, With<PrimaryWindow>>,
    q_panel: Query<(&ComputedNode, &UiGlobalTransform), With<CommandListPanelRoot>>,
    time: Res<Time>,
    mut sync: ResMut<CommandListSyncState>,
    mut drag: ResMut<CommandDragState>,
    mut seam: ResMut<CommandSeamAddState>,
    mut ctx_menu: ResMut<CommandContextMenuState>,
    mut project: ResMut<EditorProject>,
    mut preview_req: MessageWriter<PreviewLaunchRequest>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Ok(row) = rows.get(press.event_target()) else {
        return;
    };
    if press.button == PointerButton::Secondary {
        drag.active = None;
        seam.hovered_row = None;
        seam.seam_hovered = false;
        seam.alpha = 0.0;
        project.select_command(Some(row.command_index));
        let anchor_local = windows
            .single()
            .ok()
            .and_then(Window::cursor_position)
            .and_then(|cursor| {
                q_panel.single().ok().map(|(comp, tf)| {
                    let inv = comp.inverse_scale_factor();
                    let size = comp.size() * inv;
                    let top_left = tf.translation * inv - size * 0.5;
                    cursor - top_left
                })
            })
            .unwrap_or(Vec2::new(24.0, 80.0));
        ctx_menu.open = Some(OpenCommandContextMenu::new(
            row.command_index,
            anchor_local,
            CommandMenuMode::Actions,
        ));
        redraw.write(RequestRedraw);
        press.propagate(false);
        return;
    }
    if press.button != PointerButton::Primary {
        return;
    }
    ctx_menu.open = None;
    {
        let now = time.elapsed_secs_f64();
        let is_double_click = sync
            .last_row_click
            .is_some_and(|(prev_idx, prev_t)| prev_idx == row.command_index && (now - prev_t) < 0.36);

        project.select_command(Some(row.command_index));
        if is_double_click {
            sync.last_row_click = None;
            drag.active = None;
            if let Some(path) = project.active_tab.clone()
                && let Some(doc) = project.documents.get(&path)
                && !doc.is_ui_script
                && !crate::model::graph::is_library_module(&doc.source)
            {
                let target_line = doc.commands.get(row.command_index).map(|c| c.line);
                preview_req.write(PreviewLaunchRequest {
                    script_path: Some(path),
                    target_line,
                });
            }
        } else {
            sync.last_row_click = Some((row.command_index, now));
            if project.search_query.trim().is_empty()
                && let Some(cursor_pos) = windows.single().ok().and_then(Window::cursor_position)
                && let Some(doc) = project.active_doc()
                && doc.parse_error.is_none()
                && let Some((siblings, from_pos)) =
                    movable_sibling_indices(&doc.source, &doc.commands, row.command_index)
            {
                let blocks = ensure_cached_blocks(&project, &mut sync).to_vec();
                let doc = project.active_doc().unwrap();
                let analysis = &doc.task_analysis;
                let visible_rows = build_visible_rows(
                    &doc.commands,
                    analysis,
                    &blocks,
                    sync.declarations_expanded,
                    &sync.collapsed_blocks,
                    project.selected_command,
                );
                // Single O(N) two-pointer sweep: both `siblings` and `visible_rows` are monotonic.
                let mut slot_boundaries = Vec::with_capacity(siblings.len() + 1);
                let mut vis_cursor = 0usize;
                let mut advance_to = |cmd_idx: usize| -> usize {
                    while vis_cursor < visible_rows.len() {
                        if let VisibleRow::Command(c) = visible_rows[vis_cursor]
                            && c >= cmd_idx
                        {
                            return vis_cursor;
                        }
                        vis_cursor += 1;
                    }
                    visible_rows.len()
                };
                for &s in &siblings {
                    slot_boundaries.push(advance_to(s));
                }
                if let Some(&last_sib) = siblings.last() {
                    let end_cmd = command_subtree_end(&doc.commands, last_sib);
                    slot_boundaries.push(advance_to(end_cmd));
                }
                let item = &doc.commands[row.command_index];
                drag.active = Some(ActiveCommandDrag {
                    source_tab: project.active_tab.clone().unwrap_or_default(),
                    source_cmd_id: row.command_index,
                    source_subtree_end: command_subtree_end(&doc.commands, row.command_index),
                    source_indent: item.indent,
                    from_sibling_pos: from_pos,
                    slot_boundaries,
                    press_cursor_logical: cursor_pos,
                    is_dragging: false,
                    target_slot: None,
                    summary: item.summary.clone(),
                    accent: command_accent(item.kind),
                });
            } else {
                drag.active = None;
            }
        }
        press.propagate(false);
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn update_command_list_drag(
    time: Res<Time>,
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut project: ResMut<EditorProject>,
    mut sync: ResMut<CommandListSyncState>,
    mut drag: ResMut<CommandDragState>,
    q_viewport: Query<(&UiGlobalTransform, &ComputedNode), With<CommandListScrollViewport>>,
    mut q_scroll: Query<&mut ScrollPosition, With<CommandListScrollArea>>,
    mut q_indicator: Query<
        &mut Node,
        (
            With<CommandDropIndicator>,
            Without<CommandDragGhost>,
            Without<CommandRowButton>,
        ),
    >,
    mut q_ghost: Query<
        (&mut Node, &mut BorderColor),
        (
            With<CommandDragGhost>,
            Without<CommandDropIndicator>,
            Without<CommandRowButton>,
        ),
    >,
    mut q_ghost_dot: Query<
        &mut BackgroundColor,
        (
            With<CommandDragGhostDot>,
            Without<CommandRowButton>,
            Without<CommandDragGhost>,
        ),
    >,
    mut q_ghost_text: Query<&mut Text, With<CommandDragGhostText>>,
    mut q_rows: Query<
        (&CommandRowButton, &mut BackgroundColor, &mut BorderColor),
        (Without<CommandDragGhost>, Without<CommandDragGhostDot>),
    >,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let restore_rows =
        |q_rows: &mut Query<
            (&CommandRowButton, &mut BackgroundColor, &mut BorderColor),
            (Without<CommandDragGhost>, Without<CommandDragGhostDot>),
        >| {
            for (row, mut bg, mut border) in q_rows.iter_mut() {
                bg.0 = if row.selected {
                    colors::ROW_SELECTED_BG
                } else if row.playing {
                    colors::ROW_PLAYING_BG
                } else {
                    Color::NONE
                };
                *border = BorderColor::all(if row.playing {
                    colors::ROW_PLAYING_BORDER
                } else if row.selected {
                    colors::ROW_SELECTED_BORDER
                } else {
                    Color::NONE
                });
            }
        };

    let hide_overlays =
        |q_indicator: &mut Query<
            &mut Node,
            (
                With<CommandDropIndicator>,
                Without<CommandDragGhost>,
                Without<CommandRowButton>,
            ),
        >,
         q_ghost: &mut Query<
            (&mut Node, &mut BorderColor),
            (
                With<CommandDragGhost>,
                Without<CommandDropIndicator>,
                Without<CommandRowButton>,
            ),
        >| {
            if let Ok(mut ind) = q_indicator.single_mut()
                && ind.display != Display::None
            {
                ind.display = Display::None;
            }
            if let Ok((mut ghost, _)) = q_ghost.single_mut()
                && ghost.display != Display::None
            {
                ghost.display = Display::None;
            }
        };

    let Some(active) = drag.active.as_mut() else {
        hide_overlays(&mut q_indicator, &mut q_ghost);
        return;
    };

    let cancelled = keys.just_pressed(KeyCode::Escape)
        || mouse.just_pressed(MouseButton::Right)
        || !project.search_query.trim().is_empty()
        || project.active_tab.as_deref() != Some(active.source_tab.as_str());
    if cancelled {
        let was_dragging = active.is_dragging;
        drag.active = None;
        hide_overlays(&mut q_indicator, &mut q_ghost);
        if was_dragging {
            restore_rows(&mut q_rows);
            redraw.write(RequestRedraw);
        }
        return;
    }

    let cursor_pos = windows.single().ok().and_then(Window::cursor_position);

    if !active.is_dragging {
        if !mouse.pressed(MouseButton::Left) {
            drag.active = None;
            return;
        }
        let Some(cursor) = cursor_pos else {
            return;
        };
        if (cursor - active.press_cursor_logical).length() < 5.0 {
            return;
        }
        active.is_dragging = true;
        sync.last_row_click = None;
        if let Ok(mut text) = q_ghost_text.single_mut() {
            text.0 = truncate_display(&active.summary, 42);
        }
        if let Ok(mut dot_bg) = q_ghost_dot.single_mut() {
            dot_bg.0 = active.accent;
        }
        if let Ok((_, mut ghost_border)) = q_ghost.single_mut() {
            *ghost_border = BorderColor::all(active.accent.with_alpha(0.75));
        }
        for (row, mut bg, mut border) in &mut q_rows {
            if row.command_index >= active.source_cmd_id
                && row.command_index < active.source_subtree_end
            {
                bg.0 = Color::srgba(0.18, 0.22, 0.28, 0.35);
                *border = BorderColor::all(colors::PANEL_BORDER.with_alpha(0.6));
            }
        }
    }

    if let (Some(cursor), Ok((vp_tf, vp_computed)), Ok(mut scroll_pos)) =
        (cursor_pos, q_viewport.single(), q_scroll.single_mut())
    {
        let inv = vp_computed.inverse_scale_factor();
        let vp_size = vp_computed.size() * inv;
        let vp_top_left = vp_tf.translation * inv - vp_size * 0.5;
        let cursor_local_y = cursor.y - vp_top_left.y;

        // Smooth edge auto-scroll when dragging near the top or bottom of the list viewport.
        let edge_zone = 28.0f32;
        let (total_rows, pitch, extra_h) = cached_active_list_metrics(&project, &mut sync);
        let max_scroll = compute_max_scroll_y(total_rows, pitch, (vp_size.y - 12.0).max(120.0), extra_h);
        if cursor_local_y < edge_zone && scroll_pos.y > 0.0 {
            let factor = ((edge_zone - cursor_local_y.max(0.0)) / edge_zone).clamp(0.15, 1.0);
            scroll_pos.y = (scroll_pos.y - factor * 340.0 * time.delta_secs()).max(0.0);
        } else if cursor_local_y > vp_size.y - edge_zone && scroll_pos.y < max_scroll {
            let factor = ((cursor_local_y.min(vp_size.y) - (vp_size.y - edge_zone)) / edge_zone)
                .clamp(0.15, 1.0);
            scroll_pos.y = (scroll_pos.y + factor * 340.0 * time.delta_secs()).min(max_scroll);
        }

        if let Ok((mut ghost_node, _)) = q_ghost.single_mut() {
            ghost_node.display = Display::Flex;
            let max_top = (vp_size.y - CMD_ROW_HEIGHT - 2.0).max(2.0);
            ghost_node.top = px((cursor_local_y - CMD_ROW_HEIGHT * 0.5).clamp(2.0, max_top));
        }

        let content_y = (cursor_local_y - 6.0) + scroll_pos.y;
        let cursor_row_f = content_y / CMD_ROW_PITCH;
        if let Some((best_slot, &boundary_row)) =
            active.slot_boundaries.iter().enumerate().min_by(|(_, a), (_, b)| {
                let da = (**a as f32 - cursor_row_f).abs();
                let db = (**b as f32 - cursor_row_f).abs();
                da.total_cmp(&db)
            })
        {
            let is_noop =
                best_slot == active.from_sibling_pos || best_slot == active.from_sibling_pos + 1;
            active.target_slot = (!is_noop).then_some(best_slot);

            if let Ok(mut ind) = q_indicator.single_mut() {
                if !is_noop {
                    let line_y = 6.0 + (boundary_row as f32) * CMD_ROW_PITCH - scroll_pos.y - 2.0;
                    if line_y >= -4.0 && line_y <= vp_size.y + 4.0 {
                        ind.display = Display::Flex;
                        ind.left = px(6.0 + (active.source_indent as f32) * 16.0);
                        ind.top = px(line_y);
                    } else {
                        ind.display = Display::None;
                    }
                } else {
                    ind.display = Display::None;
                }
            }
        }
    }

    redraw.write(RequestRedraw);

    if !mouse.pressed(MouseButton::Left) {
        let finished = drag.active.take();
        hide_overlays(&mut q_indicator, &mut q_ghost);
        let committed = finished.and_then(|d| {
            d.target_slot
                .map(|slot| project.reorder_command_to_slot(d.source_cmd_id, slot))
        });
        if !committed.unwrap_or(false) {
            restore_rows(&mut q_rows);
        }
        redraw.write(RequestRedraw);
    }
}

fn on_bottom_append_over(
    over: On<PointerOver>,
    mut q: Query<(&mut BackgroundColor, &mut BorderColor)>,
) {
    if let Ok((mut bg, mut border)) = q.get_mut(over.event_target()) {
        bg.0 = colors::ROW_HOVER;
        *border = BorderColor::all(colors::ROW_SELECTED_BORDER);
    }
}

fn on_bottom_append_out(
    out: On<PointerOut>,
    mut q: Query<(&mut BackgroundColor, &mut BorderColor)>,
) {
    if let Ok((mut bg, mut border)) = q.get_mut(out.event_target()) {
        bg.0 = Color::NONE;
        *border = BorderColor::all(colors::PANEL_BORDER);
    }
}

/// Gently pulses the warm amber outline on the currently playing Command List row
/// and keeps smooth animations ticking while the editor window is focused.
fn animate_playing_command_pulse(
    time: Res<Time>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut rows: Query<(&CommandRowButton, &mut BorderColor)>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut last_tick: Local<f32>,
) {
    let focused = windows.single().is_ok_and(|w| w.focused);
    if !focused {
        return;
    }
    let now = time.elapsed_secs();
    if (now - *last_tick) < (1.0 / 30.0) {
        return;
    }
    let pulse = 0.72 + 0.28 * (now * 3.0).sin();
    let mut has_playing = false;
    for (row, mut border) in &mut rows {
        if row.playing {
            has_playing = true;
            let c = colors::ROW_PLAYING_BORDER.to_srgba();
            *border = BorderColor::all(Color::srgba(
                (c.red * (0.85 + 0.20 * pulse)).min(1.0),
                (c.green * (0.85 + 0.20 * pulse)).min(1.0),
                (c.blue * (0.85 + 0.20 * pulse)).min(1.0),
                0.76 + 0.24 * pulse,
            ));
        }
    }
    if has_playing {
        *last_tick = now;
        redraw.write(RequestRedraw);
    }
}

fn on_search_hit_press(
    mut press: On<PointerPress>,
    hits: Query<&SearchResultRow>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(hit) = hits.get(press.event_target()) {
        if let Some(idx) = hit.command_index {
            project.open_script(&hit.path);
            project.select_command(Some(idx));
        } else {
            project.focus_playing(&hit.path, hit.line);
        }
        press.propagate(false);
    }
}

#[allow(clippy::too_many_arguments)]
fn on_bottom_append_press(
    mut press: On<PointerPress>,
    time: Res<Time>,
    q_panel: Query<(&ComputedNode, &UiGlobalTransform), (With<CommandListPanelRoot>, Without<BottomAppendBar>)>,
    q_bar: Query<(&ComputedNode, &UiGlobalTransform), (With<BottomAppendBar>, Without<CommandListPanelRoot>)>,
    mut ctx_menu: ResMut<CommandContextMenuState>,
    mut project: ResMut<EditorProject>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    press.propagate(false);
    const DOUBLE_CLICK_SECS: f64 = 0.38;
    let now = time.elapsed_secs_f64();

    if ctx_menu
        .last_bottom_append_click
        .is_some_and(|prev| now - prev <= DOUBLE_CLICK_SECS)
    {
        ctx_menu.last_bottom_append_click = None;
        ctx_menu.open = None;
        project.append_command(NewCommandPreset::Dialogue);
        redraw.write(RequestRedraw);
        return;
    }

    if ctx_menu
        .open
        .as_ref()
        .is_some_and(|m| m.mode == CommandMenuMode::Append)
    {
        ctx_menu.open = None;
        ctx_menu.last_bottom_append_click = None;
        redraw.write(RequestRedraw);
        return;
    }
    ctx_menu.last_bottom_append_click = Some(now);

    let est_w = 304.0;
    let est_h = 340.0;
    let anchor_local = q_panel
        .single()
        .ok()
        .and_then(|(p_comp, p_tf)| {
            let p_inv = p_comp.inverse_scale_factor();
            let p_size = p_comp.size() * p_inv;
            let p_tl = p_tf.translation * p_inv - p_size * 0.5;
            q_bar.get(press.event_target()).ok().map(|(b_comp, b_tf)| {
                let b_inv = b_comp.inverse_scale_factor();
                let b_size = b_comp.size() * b_inv;
                let b_center = b_tf.translation * b_inv;
                let bar_top_local = (b_center.y - b_size.y * 0.5) - p_tl.y;
                let bar_bot_local = (b_center.y + b_size.y * 0.5) - p_tl.y;
                let x = ((b_center.x - p_tl.x) - est_w * 0.5)
                    .clamp(6.0, (p_size.x - est_w - 6.0).max(6.0));
                // Place cleanly above the bottom `+` bar when room allows, or below it on short
                // scripts, so the `+` bar itself stays uncovered for a quick double-click.
                let y = if bar_top_local >= est_h + 12.0 {
                    bar_top_local - est_h - 6.0
                } else {
                    bar_bot_local + 6.0
                };
                Vec2::new(x, y)
            })
        })
        .unwrap_or(Vec2::new(16.0, 80.0));

    ctx_menu.open = Some(OpenCommandContextMenu::new(
        0,
        anchor_local,
        CommandMenuMode::Append,
    ));
    redraw.write(RequestRedraw);
}

fn on_command_row_over(
    over: On<PointerOver>,
    time: Res<Time>,
    drag: Res<CommandDragState>,
    mut seam: ResMut<CommandSeamAddState>,
    mut rows: Query<(&CommandRowButton, &mut BackgroundColor)>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if drag.active.as_ref().is_some_and(|d| d.is_dragging) {
        return;
    }
    let entity = over.event_target();
    if let Ok((row, mut bg)) = rows.get_mut(entity) {
        if !row.selected && !row.playing {
            bg.0 = colors::ROW_HOVER;
        }
        seam.hovered_row = Some((entity, row.command_index, time.elapsed_secs_f64()));
        redraw.write(RequestRedraw);
    }
}

fn on_command_row_out(
    out: On<PointerOut>,
    drag: Res<CommandDragState>,
    mut seam: ResMut<CommandSeamAddState>,
    mut rows: Query<(&CommandRowButton, &mut BackgroundColor)>,
) {
    if drag.active.as_ref().is_some_and(|d| d.is_dragging) {
        return;
    }
    if let Ok((row, mut bg)) = rows.get_mut(out.event_target()) {
        if !row.selected && !row.playing {
            bg.0 = Color::NONE;
        }
        if seam
            .hovered_row
            .is_some_and(|(_, cmd_id, _)| cmd_id == row.command_index)
        {
            seam.hovered_row = None;
        }
    }
}

fn on_seam_add_over(
    _: On<PointerOver>,
    mut seam: ResMut<CommandSeamAddState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    seam.seam_hovered = true;
    redraw.write(RequestRedraw);
}

fn on_seam_add_out(
    _: On<PointerOut>,
    mut seam: ResMut<CommandSeamAddState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    seam.seam_hovered = false;
    redraw.write(RequestRedraw);
}

fn on_seam_add_press(
    mut press: On<PointerPress>,
    windows: Query<&Window, With<PrimaryWindow>>,
    q_panel: Query<(&ComputedNode, &UiGlobalTransform), With<CommandListPanelRoot>>,
    mut seam: ResMut<CommandSeamAddState>,
    mut ctx_menu: ResMut<CommandContextMenuState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Some((_, cmd_id)) = seam.active_target {
        let anchor_local = windows
            .single()
            .ok()
            .and_then(Window::cursor_position)
            .and_then(|cursor| {
                q_panel.single().ok().map(|(comp, tf)| {
                    let inv = comp.inverse_scale_factor();
                    let size = comp.size() * inv;
                    let top_left = tf.translation * inv - size * 0.5;
                    Vec2::new((cursor.x - top_left.x - 100.0).max(8.0), cursor.y - top_left.y + 8.0)
                })
            })
            .unwrap_or(Vec2::new(24.0, 120.0));
        ctx_menu.open = Some(OpenCommandContextMenu::new(
            cmd_id,
            anchor_local,
            CommandMenuMode::InsertAfter,
        ));
        ctx_menu.last_bottom_append_click = None;
        seam.seam_hovered = false;
        seam.hovered_row = None;
        seam.alpha = 0.0;
        redraw.write(RequestRedraw);
        press.propagate(false);
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn update_command_seam_add_overlay(
    time: Res<Time>,
    project: Res<EditorProject>,
    drag: Res<CommandDragState>,
    ctx_menu: Res<CommandContextMenuState>,
    mut seam: ResMut<CommandSeamAddState>,
    windows: Query<&Window, With<PrimaryWindow>>,
    q_vp: Query<
        (&ComputedNode, &UiGlobalTransform),
        (With<CommandListScrollViewport>, Without<CommandRowButton>),
    >,
    q_rows: Query<
        (Entity, &CommandRowButton, &ComputedNode, &UiGlobalTransform),
        Without<CommandListScrollViewport>,
    >,
    mut q_overlay: Query<&mut Node, With<CommandSeamAddOverlay>>,
    mut q_line: Query<
        &mut BackgroundColor,
        (With<CommandSeamAddLine>, Without<CommandSeamAddButton>),
    >,
    mut q_btn: Query<
        (&mut BackgroundColor, &mut BorderColor),
        (With<CommandSeamAddButton>, Without<CommandSeamAddLine>),
    >,
    mut q_icon: Query<&mut TextColor, With<CommandSeamAddIcon>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Ok(mut overlay_node) = q_overlay.single_mut() else {
        return;
    };
    let can_show = project.search_query.trim().is_empty()
        && drag.active.is_none()
        && ctx_menu.open.is_none();

    let last_cmd_id = project.active_doc().and_then(|doc| {
        doc.commands
            .iter()
            .rev()
            .find(|c| !doc.task_analysis.folded_consumer_cmds.contains_key(&c.id))
            .map(|c| c.id)
    });

    let Ok((vp_comp, vp_tf)) = q_vp.single() else {
        overlay_node.display = Display::None;
        return;
    };
    let vp_inv = vp_comp.inverse_scale_factor();
    let vp_size = vp_comp.size() * vp_inv;
    let vp_top_left_y = vp_tf.translation.y * vp_inv - vp_size.y * 0.5;
    let vp_h = vp_size.y;

    let resolve_row_bottom = |ent: Entity, cmd_id: usize| -> Option<(Entity, f32)> {
        let hit = q_rows
            .get(ent)
            .ok()
            .filter(|(_, r, _, _)| r.command_index == cmd_id)
            .or_else(|| q_rows.iter().find(|(_, r, _, _)| r.command_index == cmd_id));
        hit.and_then(|(found_ent, _, r_comp, r_tf)| {
            let r_inv = r_comp.inverse_scale_factor();
            let r_size = r_comp.size() * r_inv;
            if r_size.y <= 0.5 {
                return None;
            }
            let r_bottom_screen_y = r_tf.translation.y * r_inv + r_size.y * 0.5;
            Some((found_ent, r_bottom_screen_y - vp_top_left_y))
        })
    };

    let now = time.elapsed_secs_f64();
    let cursor_local_y = windows
        .single()
        .ok()
        .and_then(Window::cursor_position)
        .map(|cursor| cursor.y - vp_top_left_y);

    let mut target_alpha = 0.0f32;
    if can_show {
        if seam.seam_hovered && seam.active_target.is_some() {
            target_alpha = 1.0;
        } else if let Some((row_ent, cmd_id, enter_t)) = seam.hovered_row {
            // Never trigger on the very last visible command (keeps bottom always-on `+` bar).
            let is_last = last_cmd_id == Some(cmd_id);
            if !is_last {
                let dwell = now - enter_t;
                let resolved = resolve_row_bottom(row_ent, cmd_id);
                let near_bottom_seam = resolved
                    .zip(cursor_local_y)
                    .is_some_and(|((_, row_bottom_y), cy)| (row_bottom_y - cy).abs() <= 7.0);
                if dwell >= 0.35 || near_bottom_seam {
                    let target_ent = resolved.map(|(e, _)| e).unwrap_or(row_ent);
                    seam.active_target = Some((target_ent, cmd_id));
                    target_alpha = 1.0;
                } else {
                    // Keep waking gently until the 350ms dwell threshold completes.
                    redraw.write(RequestRedraw);
                }
            }
        }
    } else {
        seam.hovered_row = None;
        seam.seam_hovered = false;
    }

    let dt = time.delta_secs().clamp(0.001, 0.05);
    let rate = if target_alpha > seam.alpha { 9.5 } else { 12.0 };
    let next_alpha = if (target_alpha - seam.alpha).abs() < 0.015 {
        target_alpha
    } else {
        seam.alpha + (target_alpha - seam.alpha) * (1.0 - (-rate * dt).exp())
    };
    let alpha_changed = (next_alpha - seam.alpha).abs() > 0.001;
    seam.alpha = next_alpha;

    if seam.alpha <= 0.01 {
        if overlay_node.display != Display::None {
            overlay_node.display = Display::None;
            seam.active_target = None;
        }
        return;
    }

    let Some((target_ent, target_cmd_id)) = seam.active_target else {
        overlay_node.display = Display::None;
        return;
    };
    let Some((found_ent, row_bottom_local_y)) = resolve_row_bottom(target_ent, target_cmd_id) else {
        overlay_node.display = Display::None;
        return;
    };
    if found_ent != target_ent {
        seam.active_target = Some((found_ent, target_cmd_id));
    }
    // Center the 16px overlay squarely on the 2px gap directly below the row's true computed bottom.
    let seam_y = row_bottom_local_y + CMD_ROW_GAP * 0.5 - 8.0;
    if seam_y < -4.0 || seam_y > vp_h - 12.0 {
        overlay_node.display = Display::None;
        return;
    }

    overlay_node.display = Display::Flex;
    overlay_node.top = px(seam_y);
    let a = seam.alpha;
    let boost = if seam.seam_hovered { 1.0 } else { 0.85 };
    if let Ok(mut line_bg) = q_line.single_mut() {
        line_bg.0 = colors::ROW_SELECTED_BORDER.with_alpha(0.55 * a * boost);
    }
    if let Ok((mut btn_bg, mut btn_border)) = q_btn.single_mut() {
        btn_bg.0 = if seam.seam_hovered {
            Color::srgba(0.20, 0.28, 0.42, 0.98 * a)
        } else {
            Color::srgba(0.14, 0.16, 0.21, 0.94 * a)
        };
        *btn_border = BorderColor::all(colors::ROW_SELECTED_BORDER.with_alpha(0.85 * a * boost));
    }
    if let Ok(mut icon_col) = q_icon.single_mut() {
        icon_col.0 = colors::TEXT_PRIMARY.with_alpha(0.95 * a);
    }
    if alpha_changed {
        redraw.write(RequestRedraw);
    }
}

fn on_command_ctx_menu_backdrop_press(mut press: On<PointerPress>) {
    press.propagate(false);
}

fn on_command_ctx_menu_item_over(
    over: On<PointerOver>,
    mut q: Query<&mut BackgroundColor, With<CommandContextMenuItem>>,
) {
    if let Ok(mut bg) = q.get_mut(over.event_target()) {
        bg.0 = Color::srgba(0.26, 0.34, 0.48, 0.45);
    }
}

fn on_command_ctx_menu_item_out(
    out: On<PointerOut>,
    mut q: Query<&mut BackgroundColor, With<CommandContextMenuItem>>,
) {
    if let Ok(mut bg) = q.get_mut(out.event_target()) {
        bg.0 = Color::NONE;
    }
}

fn on_command_ctx_menu_item_press(
    mut press: On<PointerPress>,
    q_item: Query<&CommandContextMenuItem>,
    mut ctx_menu: ResMut<CommandContextMenuState>,
    mut project: ResMut<EditorProject>,
    mut preview_req: MessageWriter<PreviewLaunchRequest>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(action) = q_item.get(press.event_target()) else {
        return;
    };
    press.propagate(false);
    match action.clone() {
        CommandContextMenuItem::PlayFromHere { cmd_id } => {
            if let Some(path) = project.active_tab.clone()
                && let Some(doc) = project.documents.get(&path)
            {
                let target_line = doc.commands.get(cmd_id).map(|c| c.line);
                preview_req.write(PreviewLaunchRequest {
                    script_path: Some(path),
                    target_line,
                });
            }
            ctx_menu.open = None;
        }
        CommandContextMenuItem::OpenInsertAfter { cmd_id } => {
            if let Some(menu) = ctx_menu.open.as_mut() {
                menu.cmd_id = cmd_id;
                menu.mode = CommandMenuMode::InsertAfter;
                menu.category = None;
                menu.filter.clear();
                menu.dirty = true;
                menu.list_dirty = true;
                menu.pending_focus = true;
                menu.just_opened = true;
            }
        }
        CommandContextMenuItem::OpenInsertInside { cmd_id } => {
            if let Some(menu) = ctx_menu.open.as_mut() {
                menu.cmd_id = cmd_id;
                menu.mode = CommandMenuMode::InsertInside;
                menu.category = None;
                menu.filter.clear();
                menu.dirty = true;
                menu.list_dirty = true;
                menu.pending_focus = true;
                menu.just_opened = true;
            }
        }
        CommandContextMenuItem::AddElseBranch { cmd_id } => {
            project.selected_command = Some(cmd_id);
            project.add_else_to_selected_if();
            ctx_menu.open = None;
        }
        CommandContextMenuItem::InsertAfterPreset { cmd_id, preset } => {
            project.selected_command = Some(cmd_id);
            project.insert_command(preset);
            ctx_menu.open = None;
            ctx_menu.last_bottom_append_click = None;
        }
        CommandContextMenuItem::InsertInsidePreset { cmd_id, preset } => {
            project.selected_command = Some(cmd_id);
            project.insert_command_inside_selected_block(preset);
            ctx_menu.open = None;
            ctx_menu.last_bottom_append_click = None;
        }
        CommandContextMenuItem::AppendPreset { preset } => {
            project.append_command(preset);
            ctx_menu.open = None;
            ctx_menu.last_bottom_append_click = None;
        }
        CommandContextMenuItem::Duplicate { cmd_id } => {
            project.selected_command = Some(cmd_id);
            project.duplicate_selected_command();
            ctx_menu.open = None;
        }
        CommandContextMenuItem::MoveUp { cmd_id } => {
            project.selected_command = Some(cmd_id);
            project.move_selected_command(-1);
            ctx_menu.open = None;
        }
        CommandContextMenuItem::MoveDown { cmd_id } => {
            project.selected_command = Some(cmd_id);
            project.move_selected_command(1);
            ctx_menu.open = None;
        }
        CommandContextMenuItem::SplitDeferredAwait { cmd_id } => {
            project.selected_command = Some(cmd_id);
            project.split_selected_command_to_deferred_await();
            ctx_menu.open = None;
        }
        CommandContextMenuItem::JumpToCommand { target_cmd_id } => {
            project.select_command(Some(target_cmd_id));
            project.pending_scroll_to_command = Some(target_cmd_id);
            ctx_menu.open = None;
        }
        CommandContextMenuItem::Delete { cmd_id } => {
            project.selected_command = Some(cmd_id);
            project.delete_selected_command();
            ctx_menu.open = None;
        }
    }
    redraw.write(RequestRedraw);
}

fn spawn_cmd_ctx_row(
    commands: &mut Commands,
    parent: Entity,
    glyph: Icon,
    icon_color: Color,
    label: String,
    text_color: Color,
    action: CommandContextMenuItem,
) {
    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                height: px(25),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(7),
                padding: UiRect::axes(px(8), px(2)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({Color::NONE})
            action
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_command_ctx_menu_item_over)
            on(on_command_ctx_menu_item_out)
            on(on_command_ctx_menu_item_press)
            Children [
                @{icons::icon(glyph, 12.0, icon_color)}
                --
                Text({label})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(11.5),
                }
                TextColor({text_color})
                TextLayout { linebreak: LineBreak::NoWrap }
                Pickable::IGNORE
            ]
        })
        .id();
    commands.entity(parent).add_child(row);
}

fn spawn_cmd_ctx_divider(commands: &mut Commands, parent: Entity) {
    let div = commands
        .spawn((
            Node {
                width: percent(100),
                height: px(1),
                margin: UiRect::vertical(px(2)),
                ..default()
            },
            BackgroundColor(colors::PANEL_BORDER),
            Pickable::IGNORE,
        ))
        .id();
    commands.entity(parent).add_child(div);
}

fn sync_command_context_menu_ui(
    project: Res<EditorProject>,
    mut ctx_menu: ResMut<CommandContextMenuState>,
    q_panel: Query<&ComputedNode, With<CommandListPanelRoot>>,
    mut q_overlay: Query<(Entity, &mut Node), With<CommandContextMenuOverlay>>,
    mut commands: Commands,
) {
    let Ok((overlay_ent, mut overlay_node)) = q_overlay.single_mut() else {
        return;
    };
    let Some(menu) = ctx_menu.open.as_mut() else {
        if overlay_node.display != Display::None {
            overlay_node.display = Display::None;
            commands.entity(overlay_ent).despawn_children();
        }
        return;
    };
    if !menu.dirty {
        return;
    }
    menu.dirty = false;

    let Some(doc) = project.active_doc() else {
        ctx_menu.open = None;
        overlay_node.display = Display::None;
        return;
    };
    if menu.mode != CommandMenuMode::Append && doc.commands.get(menu.cmd_id).is_none() {
        ctx_menu.open = None;
        overlay_node.display = Display::None;
        return;
    }

    commands.entity(overlay_ent).despawn_children();
    overlay_node.display = Display::Flex;

    let panel_size = q_panel
        .single()
        .map(|c| c.size() * c.inverse_scale_factor())
        .unwrap_or(Vec2::new(340.0, 680.0));
    let est_w = match menu.mode {
        CommandMenuMode::Actions => 174.0,
        CommandMenuMode::InsertAfter
        | CommandMenuMode::InsertInside
        | CommandMenuMode::Append => 304.0,
    };
    let est_h = match menu.mode {
        CommandMenuMode::Actions => 205.0,
        CommandMenuMode::InsertAfter
        | CommandMenuMode::InsertInside
        | CommandMenuMode::Append => 340.0,
    };
    let clamped_x = menu
        .anchor_local
        .x
        .clamp(6.0, (panel_size.x - est_w - 6.0).max(6.0));
    let clamped_y = menu
        .anchor_local
        .y
        .clamp(6.0, (panel_size.y - est_h - 6.0).max(6.0));
    overlay_node.left = px(clamped_x);
    overlay_node.top = px(clamped_y);

    let cmd_id = menu.cmd_id;
    match menu.mode {
        CommandMenuMode::Actions => {
            let Some(item) = doc.commands.get(cmd_id) else {
                return;
            };
            if !doc.is_ui_script && !crate::model::graph::is_library_module(&doc.source) {
                spawn_cmd_ctx_row(
                    &mut commands,
                    overlay_ent,
                    Icon::Play,
                    colors::PLAY_GREEN,
                    "Play".into(),
                    colors::TEXT_PRIMARY,
                    CommandContextMenuItem::PlayFromHere { cmd_id },
                );
            }

            spawn_cmd_ctx_row(
                &mut commands,
                overlay_ent,
                Icon::Plus,
                colors::ROW_SELECTED_BORDER,
                "Insert Command".into(),
                colors::TEXT_PRIMARY,
                CommandContextMenuItem::OpenInsertAfter { cmd_id },
            );

            let is_container = matches!(
                item.kind,
                CommandKind::ControlFlow
                    | CommandKind::Choice
                    | CommandKind::ChoiceOption
                    | CommandKind::Parallel
                    | CommandKind::Sequence
            ) || matches!(item.fields, CommandFields::ScopedBlock { .. });
            if is_container {
                spawn_cmd_ctx_row(
                    &mut commands,
                    overlay_ent,
                    Icon::CornerDownRight,
                    colors::TEXT_MUTED,
                    "Insert Inside".into(),
                    colors::TEXT_PRIMARY,
                    CommandContextMenuItem::OpenInsertInside { cmd_id },
                );
            }
            if matches!(item.fields, CommandFields::If { has_else: false, .. }) {
                spawn_cmd_ctx_row(
                    &mut commands,
                    overlay_ent,
                    Icon::GitFork,
                    colors::ROW_SELECTED_BORDER,
                    "Add Else Branch".into(),
                    colors::TEXT_PRIMARY,
                    CommandContextMenuItem::AddElseBranch { cmd_id },
                );
            }

            spawn_cmd_ctx_divider(&mut commands, overlay_ent);
            spawn_cmd_ctx_row(
                &mut commands,
                overlay_ent,
                Icon::Copy,
                colors::TEXT_MUTED,
                "Duplicate".into(),
                colors::TEXT_PRIMARY,
                CommandContextMenuItem::Duplicate { cmd_id },
            );
            spawn_cmd_ctx_row(
                &mut commands,
                overlay_ent,
                Icon::ArrowUp,
                colors::TEXT_MUTED,
                "Move Up".into(),
                colors::TEXT_PRIMARY,
                CommandContextMenuItem::MoveUp { cmd_id },
            );
            spawn_cmd_ctx_row(
                &mut commands,
                overlay_ent,
                Icon::ArrowDown,
                colors::TEXT_MUTED,
                "Move Down".into(),
                colors::TEXT_PRIMARY,
                CommandContextMenuItem::MoveDown { cmd_id },
            );

            // Context-aware async task actions
            let can_split = match &item.fields {
                CommandFields::AsyncBlock {
                    exec_mode: AsyncExecMode::WaitHere | AsyncExecMode::Background,
                    ..
                } => true,
                CommandFields::FluentCall {
                    handle_name,
                    builder_type,
                    ..
                } if handle_name.trim().is_empty() => builder_type != "Unit",
                CommandFields::ActionCall { handle_name, .. }
                    if handle_name.trim().is_empty() =>
                {
                    true
                }
                _ => false,
            };
            if can_split {
                spawn_cmd_ctx_row(
                    &mut commands,
                    overlay_ent,
                    Icon::Hourglass,
                    colors::CMD_AWAIT,
                    "Split to Deferred Await".into(),
                    colors::TEXT_PRIMARY,
                    CommandContextMenuItem::SplitDeferredAwait { cmd_id },
                );
            }
            if let Some(info) = doc.task_analysis.info_for_cmd(cmd_id)
                && !info.is_adjacent_single_use
            {
                if info.producer_cmd_idx == cmd_id {
                    if let Some(&cons_idx) = info.consumer_cmd_indices.first() {
                        let line = info.consumer_lines.first().copied().unwrap_or(0);
                        spawn_cmd_ctx_row(
                            &mut commands,
                            overlay_ent,
                            Icon::CornerDownRight,
                            colors::CMD_AWAIT,
                            format!("Jump to Await (L{line})"),
                            colors::TEXT_PRIMARY,
                            CommandContextMenuItem::JumpToCommand {
                                target_cmd_id: cons_idx,
                            },
                        );
                    }
                } else {
                    spawn_cmd_ctx_row(
                        &mut commands,
                        overlay_ent,
                        Icon::CornerDownRight,
                        colors::CMD_AWAIT,
                        format!("Jump to Task Start (L{})", info.producer_line),
                        colors::TEXT_PRIMARY,
                        CommandContextMenuItem::JumpToCommand {
                            target_cmd_id: info.producer_cmd_idx,
                        },
                    );
                }
            }

            spawn_cmd_ctx_divider(&mut commands, overlay_ent);
            spawn_cmd_ctx_row(
                &mut commands,
                overlay_ent,
                Icon::Trash2,
                colors::ERROR_RED,
                "Delete".into(),
                colors::ERROR_RED,
                CommandContextMenuItem::Delete { cmd_id },
            );
        }
        CommandMenuMode::InsertAfter
        | CommandMenuMode::InsertInside
        | CommandMenuMode::Append => {
            let mode_title = match menu.mode {
                CommandMenuMode::InsertInside => "Insert Inside Block",
                CommandMenuMode::InsertAfter => "Insert Command After",
                CommandMenuMode::Append => "Append Command",
                CommandMenuMode::Actions => unreachable!(),
            };
            let hdr = commands
                .spawn_scene(bsn! {
                    Node {
                        width: px(290),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        padding: UiRect::horizontal(px(2)),
                    }
                    Children [
                        Text({mode_title})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: FontSize::Px(11.0),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        --
                        Text("Filter or pick category")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(9.5),
                        }
                        TextColor({colors::TEXT_MUTED})
                    ]
                })
                .id();
            commands.entity(overlay_ent).add_child(hdr);

            // Quick filter input
            let filter_bar = commands
                .spawn_scene(bsn! {
                    @FeathersTextInputContainer
                    Node {
                        width: px(290),
                        height: px(26),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(6),
                        padding: UiRect::horizontal(px(6)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(5)),
                    }
                    BorderColor::all(colors::PANEL_BORDER)
                    Children [
                        @{icons::icon(Icon::Search, 12.0, colors::TEXT_MUTED)}
                        --
                        @FeathersTextInput
                        CommandPickerFilterInput
                        InheritableFont {
                            font: fonts::REGULAR,
                            font_size: FontSize::Px(11.5),
                        }
                        on(on_command_picker_filter_changed)
                    ]
                })
                .id();
            commands.entity(overlay_ent).add_child(filter_bar);

            // Category filter tabs (All + 8 categories)
            let cat_bar = commands
                .spawn_scene(bsn! {
                    Node {
                        width: px(290),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        flex_wrap: FlexWrap::Wrap,
                        column_gap: px(3),
                        row_gap: px(3),
                    }
                    CommandPickerCategoryBar
                })
                .id();
            commands.entity(overlay_ent).add_child(cat_bar);

            // Scrollable categorized preset list container (rebuilt on filter/category change)
            let scroll = commands
                .spawn_scene(bsn! {
                    Node {
                        width: px(290),
                        max_height: px(242),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        overflow: Overflow {
                            x: OverflowAxis::Clip,
                            y: OverflowAxis::Scroll,
                        },
                    }
                    CommandPickerScrollArea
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
                        CommandPickerListContainer
                    ]
                })
                .id();
            commands.entity(overlay_ent).add_child(scroll);
            menu.list_dirty = true;
        }
    }
}

fn preset_icon(preset: NewCommandPreset) -> Icon {
    match preset {
        NewCommandPreset::Dialogue => Icon::MessageSquare,
        NewCommandPreset::ContinueDialogue => Icon::CornerDownRight,
        NewCommandPreset::Narration => Icon::Type,
        NewCommandPreset::Choice => Icon::GitBranch,
        NewCommandPreset::Comment => Icon::Hash,
        NewCommandPreset::Background => Icon::Image,
        NewCommandPreset::Cg => Icon::Star,
        NewCommandPreset::Character => Icon::User,
        NewCommandPreset::Picture => Icon::Layers,
        NewCommandPreset::TransformPicture => Icon::Maximize,
        NewCommandPreset::HidePicture | NewCommandPreset::HideCharacters => Icon::X,
        NewCommandPreset::TintPicture => Icon::Sparkles,
        NewCommandPreset::NoisePicture => Icon::Grid3x3,
        NewCommandPreset::ClipRect => Icon::Square,
        NewCommandPreset::CaptureComp => Icon::Copy,
        NewCommandPreset::RevealComp => Icon::Monitor,
        NewCommandPreset::Curtain => Icon::Square,
        NewCommandPreset::Shake | NewCommandPreset::StartShake => Icon::Repeat,
        NewCommandPreset::StopShake => Icon::X,
        NewCommandPreset::ClearPictures => Icon::Trash2,
        NewCommandPreset::Video => Icon::Film,
        NewCommandPreset::Movie => Icon::MonitorPlay,
        NewCommandPreset::StopMovie => Icon::X,
        NewCommandPreset::Camera => Icon::Crosshair,
        NewCommandPreset::StageOpen => Icon::Box,
        NewCommandPreset::PostProcess => Icon::Sparkles,
        NewCommandPreset::Audio | NewCommandPreset::Sfx => Icon::Music,
        NewCommandPreset::Voice => Icon::Mic,
        NewCommandPreset::StopAudio => Icon::X,
        NewCommandPreset::AudioVolume => Icon::SlidersHorizontal,
        NewCommandPreset::Wait => Icon::Clock,
        NewCommandPreset::Countdown => Icon::Hourglass,
        NewCommandPreset::Parallel => Icon::Layers,
        NewCommandPreset::Sequence => Icon::List,
        NewCommandPreset::AwaitTask => Icon::Hourglass,
        NewCommandPreset::ClickSkip => Icon::MousePointerClick,
        NewCommandPreset::WithInput => Icon::SlidersHorizontal,
        NewCommandPreset::Navigate => Icon::ArrowRight,
        NewCommandPreset::Call => Icon::CornerDownRight,
        NewCommandPreset::If => Icon::GitFork,
        NewCommandPreset::While => Icon::Repeat,
        NewCommandPreset::SceneTitles => Icon::FileText,
        NewCommandPreset::BindUi | NewCommandPreset::WithUiRole => Icon::LayoutPanelTop,
        NewCommandPreset::OpenUi | NewCommandPreset::MountUi => Icon::ExternalLink,
        NewCommandPreset::PrinterHide | NewCommandPreset::PrinterClear => Icon::LayoutPanelTop,
        NewCommandPreset::WaitForReveal => Icon::Hourglass,
        NewCommandPreset::Variable
        | NewCommandPreset::GlobalVariable
        | NewCommandPreset::Assign => Icon::SlidersHorizontal,
        NewCommandPreset::ProfileWrite => Icon::Save,
        NewCommandPreset::StorageSuspend => Icon::Package,
        NewCommandPreset::ActionCall => Icon::Sparkles,
        NewCommandPreset::RawCode => Icon::Code,
        NewCommandPreset::CastActor => Icon::User,
        NewCommandPreset::ModuleImport => Icon::Link2,
        NewCommandPreset::Function => Icon::Code,
    }
}

fn preset_accent(preset: NewCommandPreset) -> Color {
    match preset {
        NewCommandPreset::Call => colors::CALL_CYAN,
        _ => command_accent(preset.command_kind()),
    }
}

fn on_command_picker_filter_changed(
    _: On<TextEditChange>,
    q_input: Query<&EditableText, With<CommandPickerFilterInput>>,
    mut ctx_menu: ResMut<CommandContextMenuState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Some(menu) = ctx_menu.open.as_mut() else {
        return;
    };
    if menu.pending_focus {
        return;
    }
    let Ok(editable) = q_input.single() else {
        return;
    };
    let val = editable.value().to_string();
    if menu.filter != val {
        menu.filter = val;
        menu.list_dirty = true;
        redraw.write(RequestRedraw);
    }
}

fn on_command_picker_category_press(
    mut press: On<PointerPress>,
    q_btns: Query<&CommandPickerCategoryBtn>,
    mut ctx_menu: ResMut<CommandContextMenuState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = q_btns.get(press.event_target()) else {
        return;
    };
    press.propagate(false);
    if let Some(menu) = ctx_menu.open.as_mut() {
        menu.category = btn.category;
        menu.list_dirty = true;
        redraw.write(RequestRedraw);
    }
}

#[allow(clippy::too_many_arguments)]
fn sync_command_picker_list_ui(
    mut commands: Commands,
    mut focus: ResMut<InputFocus>,
    mut ctx_menu: ResMut<CommandContextMenuState>,
    mut q_input: Query<(Entity, &mut EditableText), With<CommandPickerFilterInput>>,
    q_cat_bar: Query<Entity, With<CommandPickerCategoryBar>>,
    mut q_scroll: Query<&mut ScrollPosition, With<CommandPickerScrollArea>>,
    q_list: Query<Entity, With<CommandPickerListContainer>>,
) {
    let Some(menu) = ctx_menu.open.as_mut() else {
        return;
    };
    if menu.mode == CommandMenuMode::Actions {
        return;
    }

    if menu.pending_focus
        && let Ok((input_e, mut editable)) = q_input.single_mut()
    {
        editable.queue_edit(TextEdit::SelectAll);
        editable.queue_edit(TextEdit::Insert(menu.filter.clone().into()));
        focus.set(input_e, FocusCause::Navigated);
        menu.pending_focus = false;
    }

    if !menu.list_dirty {
        return;
    }
    let Ok(list_ent) = q_list.single() else {
        return;
    };
    menu.list_dirty = false;

    if let Ok(mut scroll) = q_scroll.single_mut() {
        scroll.y = 0.0;
    }

    // Rebuild category tab bar active highlight
    if let Ok(cat_bar_ent) = q_cat_bar.single() {
        commands.entity(cat_bar_ent).despawn_children();
        let tabs: Vec<(Option<CommandCategory>, &str)> = std::iter::once((None, "All"))
            .chain(CommandCategory::ALL.into_iter().map(|c| (Some(c), c.short_label())))
            .collect();
        for (cat_opt, lbl) in tabs {
            let active = menu.category == cat_opt;
            let pill = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(6), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG.with_alpha(0.55) }})
                    BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    CommandPickerCategoryBtn { category: {cat_opt} }
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_command_picker_category_press)
                    Children [
                        Text({lbl})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(10.0),
                        }
                        TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(cat_bar_ent).add_child(pill);
        }
    }

    // Rebuild filtered, categorized preset grid
    commands.entity(list_ent).despawn_children();
    let mode = menu.mode;
    let cmd_id = menu.cmd_id;
    let query = menu.filter.trim().to_ascii_lowercase();
    let active_cat = menu.category;

    let categories_to_show: Vec<CommandCategory> = if let Some(cat) = active_cat {
        if query.is_empty() {
            vec![cat]
        } else {
            CommandCategory::ALL.to_vec()
        }
    } else {
        CommandCategory::ALL.to_vec()
    };

    let mut total_matches = 0usize;
    for cat in categories_to_show {
        let presets: Vec<NewCommandPreset> = NewCommandPreset::ALL
            .into_iter()
            .filter(|p| {
                if active_cat.is_some() && query.is_empty() && p.category() != cat {
                    return false;
                }
                if p.category() != cat {
                    return false;
                }
                if query.is_empty() {
                    return true;
                }
                p.label().to_ascii_lowercase().contains(&query)
                    || p.snippet().to_ascii_lowercase().contains(&query)
                    || cat.label().to_ascii_lowercase().contains(&query)
            })
            .collect();
        if presets.is_empty() {
            continue;
        }
        total_matches += presets.len();

        let header = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    padding: UiRect {
                        left: px(4),
                        right: px(4),
                        top: px(3),
                        bottom: px(1),
                    },
                }
                Children [
                    Text({cat.label()})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(9.5),
                    }
                    TextColor({colors::TEXT_MUTED})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(list_ent).add_child(header);

        let grid = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    column_gap: px(2),
                    row_gap: px(2),
                }
            })
            .id();
        for preset in presets {
            let glyph = preset_icon(preset);
            let col = preset_accent(preset);
            let label = preset.label();
            let action = match mode {
                CommandMenuMode::InsertInside => {
                    CommandContextMenuItem::InsertInsidePreset { cmd_id, preset }
                }
                CommandMenuMode::InsertAfter => {
                    CommandContextMenuItem::InsertAfterPreset { cmd_id, preset }
                }
                CommandMenuMode::Append => CommandContextMenuItem::AppendPreset { preset },
                CommandMenuMode::Actions => unreachable!(),
            };
            let cell = commands
                .spawn_scene(bsn! {
                    Node {
                        width: px(143),
                        height: px(24),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(6),
                        padding: UiRect::axes(px(6), px(2)),
                        border_radius: BorderRadius::all(px(4)),
                        overflow: Overflow::clip(),
                    }
                    BackgroundColor({Color::NONE})
                    action
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_command_ctx_menu_item_over)
                    on(on_command_ctx_menu_item_out)
                    on(on_command_ctx_menu_item_press)
                    Children [
                        @{icons::icon(glyph, 11.5, col)}
                        --
                        Text({label})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(11.0),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        TextLayout { linebreak: LineBreak::NoWrap }
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(grid).add_child(cell);
        }
        commands.entity(list_ent).add_child(grid);
    }

    if total_matches == 0 {
        let empty = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    padding: UiRect::all(px(10)),
                    justify_content: JustifyContent::Center,
                }
                Children [
                    Text("No matching commands")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                ]
            })
            .id();
        commands.entity(list_ent).add_child(empty);
    }
}

fn handle_command_picker_scroll(
    hover_map: Res<HoverMap>,
    mut wheel: MessageReader<MouseWheel>,
    parents: Query<&ChildOf>,
    mut q_scroll: Query<
        (Entity, &ComputedNode, &mut ScrollPosition),
        With<CommandPickerScrollArea>,
    >,
    q_list: Query<&ComputedNode, (With<CommandPickerListContainer>, Without<CommandPickerScrollArea>)>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Ok((scroll_ent, scroll_comp, mut scroll_pos)) = q_scroll.single_mut() else {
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
            ent == scroll_ent || parents.iter_ancestors(ent).any(|a| a == scroll_ent)
        })
    });
    if !hovered {
        return;
    }
    let vp_h = (scroll_comp.size().y * scroll_comp.inverse_scale_factor()).max(1.0);
    let content_h = q_list
        .single()
        .ok()
        .map(|c| c.size().y * c.inverse_scale_factor())
        .unwrap_or(0.0);
    let max_scroll = (content_h - vp_h).max(0.0);
    let next_y = (scroll_pos.y - delta_y).clamp(0.0, max_scroll);
    if (next_y - scroll_pos.y).abs() > 0.01 {
        scroll_pos.y = next_y;
        redraw.write(RequestRedraw);
    }
}

fn dismiss_command_context_menu(
    keys: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    hover_map: Res<HoverMap>,
    parents: Query<&ChildOf>,
    q_overlay: Query<Entity, With<CommandContextMenuOverlay>>,
    mut ctx_menu: ResMut<CommandContextMenuState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Some(menu) = ctx_menu.open.as_mut() else {
        return;
    };
    if menu.just_opened {
        menu.just_opened = false;
        return;
    }
    if keys.just_pressed(KeyCode::Escape) {
        ctx_menu.open = None;
        ctx_menu.last_bottom_append_click = None;
        redraw.write(RequestRedraw);
        return;
    }
    if mouse.just_pressed(MouseButton::Left) || mouse.just_pressed(MouseButton::Right) {
        let Ok(overlay_ent) = q_overlay.single() else {
            return;
        };
        let inside_menu = hover_map.values().any(|map| {
            map.keys().any(|&e| {
                e == overlay_ent || parents.iter_ancestors(e).any(|a| a == overlay_ent)
            })
        });
        if !inside_menu {
            ctx_menu.open = None;
            ctx_menu.last_bottom_append_click = None;
            redraw.write(RequestRedraw);
        }
    }
}

fn compute_max_scroll_y(total_rows: usize, pitch: f32, viewport_h: f32, extra_h: f32) -> f32 {
    let content_h = (total_rows as f32) * pitch + extra_h;
    (content_h - viewport_h).max(0.0)
}

fn compute_virtual_window(
    total_rows: usize,
    scroll_y: f32,
    viewport_h: f32,
    pitch: f32,
) -> (usize, usize, usize) {
    if total_rows <= VIRTUALIZE_THRESHOLD {
        return (0, total_rows, 0);
    }
    let clamped_scroll = scroll_y.max(0.0);
    let bucket = ((clamped_scroll / pitch).floor() as usize) / VIRTUAL_BUCKET_ROWS;
    let anchor_row = bucket * VIRTUAL_BUCKET_ROWS;
    let visible_count = ((viewport_h / pitch).ceil() as usize) + VIRTUAL_BUCKET_ROWS + 4;
    let first = anchor_row
        .saturating_sub(VIRTUAL_OVERSCAN_ROWS)
        .min(total_rows);
    let last = (anchor_row + visible_count + VIRTUAL_OVERSCAN_ROWS).min(total_rows);
    (first, last, bucket)
}

fn active_list_metrics(
    project: &EditorProject,
    blocks: &[ScriptBlockSpan],
    declarations_expanded: bool,
    collapsed_blocks: &BTreeSet<usize>,
) -> (usize, f32, f32) {
    if !project.search_query.trim().is_empty() {
        return (26, CMD_ROW_PITCH, 48.0);
    }
    let Some(doc) = project.active_doc() else {
        return (0, CMD_ROW_PITCH, 0.0);
    };
    let analysis = &doc.task_analysis;
    let visible_count = count_visible_rows(
        &doc.commands,
        analysis,
        blocks,
        declarations_expanded,
        collapsed_blocks,
        project.selected_command,
    );
    // Bottom `+` bar: 26px height + 6px top margin + 8px bottom margin = 40px.
    (visible_count, CMD_ROW_PITCH, 40.0)
}

fn effective_declarations_expanded(project: &EditorProject, declarations_expanded: bool) -> bool {
    declarations_expanded
        || project.active_doc().is_some_and(|doc| {
            leading_declaration_range(&doc.commands).is_some_and(|(s, e, _)| {
                project
                    .selected_command
                    .is_some_and(|sel| sel >= s && sel < e)
            })
        })
}

fn cached_active_list_metrics(
    project: &EditorProject,
    sync: &mut CommandListSyncState,
) -> (usize, f32, f32) {
    let eff_decl = effective_declarations_expanded(project, sync.declarations_expanded);
    if sync.cached_metrics_valid
        && sync.cached_metrics_revision == project.content_revision
        && sync.cached_metrics_decl_expanded == eff_decl
        && sync.cached_metrics_fold_revision == sync.fold_revision
        && sync.cached_metrics_expand_ifs == project.expand_all_if_blocks
    {
        return sync.cached_metrics;
    }
    let blocks = ensure_cached_blocks(project, sync).to_vec();
    let metrics = active_list_metrics(
        project,
        &blocks,
        sync.declarations_expanded,
        &sync.collapsed_blocks,
    );
    sync.cached_metrics_valid = true;
    sync.cached_metrics_revision = project.content_revision;
    sync.cached_metrics_decl_expanded = eff_decl;
    sync.cached_metrics_fold_revision = sync.fold_revision;
    sync.cached_metrics_expand_ifs = project.expand_all_if_blocks;
    sync.cached_metrics = metrics;
    metrics
}

fn count_visible_rows(
    commands: &[CommandItem],
    analysis: &TaskBindingAnalysis,
    blocks: &[ScriptBlockSpan],
    declarations_expanded: bool,
    collapsed_blocks: &BTreeSet<usize>,
    selected_command: Option<usize>,
) -> usize {
    let decl_range = leading_declaration_range(commands);
    let effective_expanded = declarations_expanded
        || decl_range.is_some_and(|(s, e, _)| {
            selected_command.is_some_and(|sel| sel >= s && sel < e)
        });
    let mut emitted_blocks = vec![false; blocks.len()];
    let mut count = 0usize;
    let mut idx = 0usize;
    while idx < commands.len() {
        if let Some((decl_start, decl_end, _)) = decl_range
            && idx == decl_start
        {
            count += 1;
            if !effective_expanded {
                idx = decl_end;
                continue;
            }
        }
        if !analysis.folded_consumer_cmds.contains_key(&idx) {
            if top_level_block_header_for_cmd(
                commands,
                idx,
                blocks,
                decl_range,
                &mut emitted_blocks,
            )
            .is_some()
            {
                count += 1;
            }
            count += 1;
            if let Some(end_cmd) =
                collapsed_structured_block_end(commands, idx, collapsed_blocks, selected_command)
            {
                idx = end_cmd;
                continue;
            }
        }
        idx += 1;
    }
    count
}

fn handle_tab_bar_scroll(
    hover_map: Res<HoverMap>,
    mut wheel: MessageReader<MouseWheel>,
    parents: Query<&ChildOf>,
    mut q_scroll: Query<
        (Entity, &ComputedNode, &mut ScrollPosition),
        With<ScriptTabBarScrollArea>,
    >,
    q_container: Query<&ComputedNode, (With<ScriptTabBarContainer>, Without<ScriptTabBarScrollArea>)>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Ok((scroll_entity, scroll_computed, mut scroll_pos)) = q_scroll.single_mut() else {
        return;
    };
    let mut delta_x = 0.0f32;
    for ev in wheel.read() {
        let primary = if ev.x.abs() > f32::EPSILON {
            ev.x
        } else {
            ev.y
        };
        let step = match ev.unit {
            MouseScrollUnit::Line => primary * 36.0,
            MouseScrollUnit::Pixel => primary,
        };
        delta_x += step;
    }
    if delta_x.abs() < f32::EPSILON {
        return;
    }

    let hovered = hover_map.values().any(|map| {
        map.keys().any(|&entity| {
            entity == scroll_entity
                || parents
                    .iter_ancestors(entity)
                    .any(|anc| anc == scroll_entity)
        })
    });
    if !hovered {
        return;
    }

    let vp_w = scroll_computed.size().x * scroll_computed.inverse_scale_factor();
    let content_w = q_container
        .single()
        .ok()
        .map(|c| c.size().x * c.inverse_scale_factor())
        .unwrap_or(0.0);
    let max_scroll_x = (content_w - vp_w).max(0.0);
    let next_x = (scroll_pos.x - delta_x).clamp(0.0, max_scroll_x);
    if (next_x - scroll_pos.x).abs() > 0.01 {
        scroll_pos.x = next_x;
        redraw.write(RequestRedraw);
    }
}

/// Keeps the active script tab scrolled into view after tab-strip rebuilds and clamps stale scroll offsets.
fn sync_active_tab_scroll(
    project: Res<EditorProject>,
    mut sync: ResMut<CommandListSyncState>,
    mut q_scroll: Query<
        (&UiGlobalTransform, &ComputedNode, &mut ScrollPosition),
        With<ScriptTabBarScrollArea>,
    >,
    q_container: Query<&ComputedNode, (With<ScriptTabBarContainer>, Without<ScriptTabBarScrollArea>)>,
    q_tabs: Query<
        (&ScriptTabButton, &UiGlobalTransform, &ComputedNode),
        (Without<ScriptTabBarScrollArea>, Without<ScriptTabBarContainer>),
    >,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if sync.pending_tab_scroll_frames == 0 {
        return;
    }
    sync.pending_tab_scroll_frames -= 1;
    if sync.pending_tab_scroll_frames > 0 {
        redraw.write(RequestRedraw);
        return;
    }
    let Ok((vp_tf, vp_computed, mut scroll_pos)) = q_scroll.single_mut() else {
        return;
    };
    let inv = vp_computed.inverse_scale_factor();
    let vp_w = vp_computed.size().x * inv;
    let vp_left = vp_tf.translation.x * inv - vp_w * 0.5;
    let vp_right = vp_left + vp_w;
    let content_w = q_container
        .single()
        .ok()
        .map(|c| c.size().x * c.inverse_scale_factor())
        .unwrap_or(0.0);
    let max_scroll_x = (content_w - vp_w).max(0.0);
    let mut next_x = scroll_pos.x.clamp(0.0, max_scroll_x);

    if let Some(active) = project.active_tab.as_deref() {
        for (tab, tab_tf, tab_computed) in &q_tabs {
            if tab.path == active {
                let t_inv = tab_computed.inverse_scale_factor();
                let t_w = tab_computed.size().x * t_inv;
                let t_left = tab_tf.translation.x * t_inv - t_w * 0.5;
                let t_right = t_left + t_w;
                if t_left < vp_left {
                    next_x = (next_x - (vp_left - t_left) - 4.0).clamp(0.0, max_scroll_x);
                } else if t_right > vp_right {
                    next_x = (next_x + (t_right - vp_right) + 4.0).clamp(0.0, max_scroll_x);
                }
                break;
            }
        }
    }

    if (next_x - scroll_pos.x).abs() > 0.25 {
        scroll_pos.x = next_x;
        redraw.write(RequestRedraw);
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn handle_command_list_scroll(
    hover_map: Res<HoverMap>,
    project: Res<EditorProject>,
    mut sync: ResMut<CommandListSyncState>,
    mut seam: ResMut<CommandSeamAddState>,
    mut wheel: MessageReader<MouseWheel>,
    parents: Query<&ChildOf>,
    q_viewport: Query<
        Entity,
        (
            With<CommandListScrollViewport>,
            Without<CommandListScrollArea>,
            Without<CommandListBody>,
        ),
    >,
    mut scroll_areas: Query<
        (Entity, &ComputedNode, &mut ScrollPosition),
        With<CommandListScrollArea>,
    >,
    q_body: Query<&ComputedNode, (With<CommandListBody>, Without<CommandListScrollArea>)>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Ok((scroll_entity, scroll_computed, mut scroll_pos)) = scroll_areas.single_mut() else {
        return;
    };
    let mut delta_y = 0.0f32;
    for ev in wheel.read() {
        let step = match ev.unit {
            MouseScrollUnit::Line => ev.y * 28.0,
            MouseScrollUnit::Pixel => ev.y,
        };
        delta_y += step;
    }
    if delta_y.abs() < f32::EPSILON {
        return;
    }

    let viewport_entity = q_viewport.single().ok();
    let hovered = hover_map.values().any(|map| {
        map.keys().any(|&entity| {
            entity == scroll_entity
                || viewport_entity == Some(entity)
                || parents
                    .iter_ancestors(entity)
                    .any(|anc| anc == scroll_entity || viewport_entity == Some(anc))
        })
    });

    if hovered {
        let inv = scroll_computed.inverse_scale_factor();
        let viewport_h = (scroll_computed.size().y * inv - 12.0).max(120.0);
        let (total_rows, pitch, extra_h) = cached_active_list_metrics(&project, &mut sync);
        let computed_max = q_body
            .single()
            .ok()
            .filter(|b| b.size().y > 0.5)
            .map(|b| (b.size().y * b.inverse_scale_factor() - viewport_h).max(0.0));
        let estimated_max = compute_max_scroll_y(total_rows, pitch, viewport_h, extra_h);
        let max_scroll = if total_rows > VIRTUALIZE_THRESHOLD {
            estimated_max
        } else {
            computed_max.unwrap_or(estimated_max)
        };
        let next_y = (scroll_pos.y - delta_y).clamp(0.0, max_scroll);
        if (next_y - scroll_pos.y).abs() > 0.01 {
            scroll_pos.y = next_y;
            seam.seam_hovered = false;
            seam.hovered_row = None;
            redraw.write(RequestRedraw);
        }
    }
}

/// Hides offscreen `CommandRowButton`s via `Visibility::Hidden` so scrolling normal scripts
/// never despawns/respawns entities while offscreen text glyphs skip `prepare_uinodes` / `clip_polygon`.
fn cull_offscreen_command_rows(
    mut sync: ResMut<CommandListSyncState>,
    q_scroll: Query<(&ComputedNode, &ScrollPosition), With<CommandListScrollArea>>,
    mut q_rows: Query<(&CommandRowButton, &mut Visibility)>,
) {
    let Ok((computed, scroll_pos)) = q_scroll.single() else {
        return;
    };
    let viewport_h = computed.size().y * computed.inverse_scale_factor();
    if viewport_h <= 16.0 {
        return;
    }
    let row_count = q_rows.iter().len();
    if row_count == 0 {
        sync.last_cull_row_count = 0;
        return;
    }
    let scroll_y = scroll_pos.y.max(0.0);
    if (sync.last_cull_scroll_y - scroll_y).abs() < 4.0
        && (sync.last_cull_viewport_h - viewport_h).abs() < 4.0
        && sync.last_cull_row_count == row_count
    {
        return;
    }
    sync.last_cull_scroll_y = scroll_y;
    sync.last_cull_viewport_h = viewport_h;
    sync.last_cull_row_count = row_count;

    let margin = CMD_ROW_PITCH * 8.0;
    let vis_top = (scroll_y - margin).max(0.0);
    let vis_bot = scroll_y + viewport_h + margin;

    for (row, mut vis) in &mut q_rows {
        let row_top = (row.row_position as f32) * CMD_ROW_PITCH;
        let row_bot = row_top + CMD_ROW_HEIGHT;
        let desired = if row_bot >= vis_top && row_top <= vis_bot {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        if *vis != desired {
            *vis = desired;
        }
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn rebuild_command_list_on_change(
    workspace_tab: Option<Res<WorkbenchWorkspaceTab>>,
    mut project: ResMut<EditorProject>,
    runtime_status: Option<Res<RuntimeControlStatus>>,
    mut sync: ResMut<CommandListSyncState>,
    q_tabs: Query<Entity, With<ScriptTabBarContainer>>,
    mut q_scroll: Query<(&ComputedNode, &mut ScrollPosition), With<CommandListScrollArea>>,
    q_body: Query<Entity, With<CommandListBody>>,
    mut q_row_buttons: Query<
        (&mut CommandRowButton, &mut BackgroundColor, &mut BorderColor),
        Without<CommandRowIndentGuide>,
    >,
    mut q_line_labels: Query<
        (&CommandRowLineLabel, &mut Text, &mut TextColor),
        Without<CommandRowSummaryLabel>,
    >,
    mut q_summary_labels: Query<
        (&CommandRowSummaryLabel, &mut Text),
        Without<CommandRowLineLabel>,
    >,
    mut q_indent_guides: Query<
        (&CommandRowIndentGuide, &mut BackgroundColor, &mut Node),
        Without<CommandRowButton>,
    >,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if workspace_tab.as_deref().copied().unwrap_or(WorkbenchWorkspaceTab::Story)
        != WorkbenchWorkspaceTab::Story
    {
        return;
    }
    if let Some(active_path) = project.active_tab.clone()
        && let Some(doc) = project.documents.get_mut(&active_path)
        && !doc.parsed
    {
        doc.ensure_parsed();
    }
    let rt_seeking = runtime_status.as_deref().is_some_and(|s| s.seeking);
    let rt_script = runtime_status
        .as_deref()
        .and_then(|s| s.current_script.as_deref());
    let rt_line = runtime_status.as_deref().and_then(|s| s.current_line);

    // Only track the playing command when the live preview matches current edits and
    // is executing the active tab (hold steady without flickering while seeking silently).
    let playing_cmd_id = if rt_seeking {
        sync.last_playing_cmd
    } else if !project.is_preview_outdated()
        && rt_script == project.active_tab.as_deref()
    {
        project.active_doc().and_then(|doc| {
            rt_line.and_then(|line| {
                doc.commands
                    .iter()
                    .filter(|c| c.line <= line)
                    .max_by_key(|c| c.line)
                    .map(|c| c.id)
            })
        })
    } else {
        None
    };

    // Reset scroll position when switching tabs, honor block-click jump requests,
    // and clamp strictly to valid content bounds.
    let pending_scroll_cmd = if project.pending_scroll_to_command.is_some() {
        project.pending_scroll_to_command.take()
    } else {
        None
    };
    let tab_changed = sync.last_active_tab != project.active_tab;
    if tab_changed {
        sync.declarations_expanded = false;
        if !sync.collapsed_blocks.is_empty() {
            sync.collapsed_blocks.clear();
            sync.fold_revision = sync.fold_revision.wrapping_add(1);
            sync.cached_metrics_valid = false;
        }
    }
    // Auto-expand any collapsed block enclosing the active selection or jump target so jumping
    // from Graph / Search / Playback always reveals the target command.
    if let Some(target_sel) = pending_scroll_cmd.or(project.selected_command)
        && !sync.collapsed_blocks.is_empty()
        && let Some(doc) = project.active_doc()
    {
        let mut revealed = false;
        let to_check: Vec<usize> = sync.collapsed_blocks.iter().copied().collect();
        for opener_id in to_check {
            if let Some(pos) = doc.commands.iter().position(|c| c.id == opener_id)
                && is_structured_group_start(&doc.commands, pos)
            {
                let (end_cmd, _) = structured_group_cmd_range(&doc.commands, pos);
                if doc.commands[(pos + 1)..end_cmd]
                    .iter()
                    .any(|c| c.id == target_sel)
                {
                    sync.collapsed_blocks.remove(&opener_id);
                    revealed = true;
                }
            }
        }
        if revealed {
            sync.fold_revision = sync.fold_revision.wrapping_add(1);
            sync.cached_metrics_valid = false;
        }
    }
    let (total_rows, pitch, extra_h) = cached_active_list_metrics(&project, &mut sync);
    let (scroll_y, viewport_h) = if let Ok((computed, mut scroll_pos)) = q_scroll.single_mut() {
        let vp_h = (computed.size().y * computed.inverse_scale_factor() - 12.0).max(120.0);
        let max_scroll = compute_max_scroll_y(total_rows, pitch, vp_h, extra_h);
        if let Some(target_cmd_id) = pending_scroll_cmd {
            let cached_blocks = ensure_cached_blocks(&project, &mut sync).to_vec();
            let target_row = project
                .active_doc()
                .and_then(|doc| {
                    let analysis = &doc.task_analysis;
                    let visible = build_visible_rows(
                        &doc.commands,
                        analysis,
                        &cached_blocks,
                        sync.declarations_expanded,
                        &sync.collapsed_blocks,
                        Some(target_cmd_id),
                    );
                    let effective_id = analysis
                        .folded_consumer_cmds
                        .get(&target_cmd_id)
                        .copied()
                        .unwrap_or(target_cmd_id);
                    visible
                        .iter()
                        .position(|r| matches!(r, VisibleRow::Command(id) if *id == effective_id))
                })
                .unwrap_or(0);
            let target_y = ((target_row as f32) * pitch - vp_h * 0.25).clamp(0.0, max_scroll);
            scroll_pos.y = target_y;
            sync.last_cull_row_count = usize::MAX;
            redraw.write(RequestRedraw);
        } else if tab_changed {
            scroll_pos.y = 0.0;
        } else if scroll_pos.y > max_scroll {
            scroll_pos.y = max_scroll;
        } else if scroll_pos.y < 0.0 {
            scroll_pos.y = 0.0;
        }
        (scroll_pos.y, vp_h)
    } else {
        (0.0, 600.0)
    };
    let (first_visible, last_visible, window_bucket) =
        compute_virtual_window(total_rows, scroll_y, viewport_h, pitch);

    if sync.last_revision == project.revision
        && sync.last_playing_cmd == playing_cmd_id
        && sync.last_window_bucket == window_bucket
        && sync.last_declarations_expanded == sync.declarations_expanded
        && sync.last_fold_revision == sync.fold_revision
        && sync.last_expand_all_ifs == project.expand_all_if_blocks
        && sync.last_selected_graph_node == project.selected_graph_node
    {
        return;
    }
    let Ok(tabs_entity) = q_tabs.single() else {
        return;
    };
    let Ok(body_entity) = q_body.single() else {
        return;
    };
    let eff_decl_expanded = effective_declarations_expanded(&project, sync.declarations_expanded);
    let can_patch_in_place = sync.last_revision != 0
        && sync.last_content_revision == project.content_revision
        && sync.last_window_bucket == window_bucket
        && sync.last_declarations_expanded == sync.declarations_expanded
        && sync.last_effective_decl_expanded == eff_decl_expanded
        && sync.last_fold_revision == sync.fold_revision
        && sync.last_expand_all_ifs == project.expand_all_if_blocks
        && sync.last_selected_graph_node == project.selected_graph_node
        && project.search_query.trim().is_empty()
        && project.active_doc().is_some();

    let need_tabs_rebuild = sync.last_content_revision != project.content_revision;
    sync.last_revision = project.revision;
    sync.last_content_revision = project.content_revision;
    sync.last_playing_cmd = playing_cmd_id;
    sync.last_window_bucket = window_bucket;
    sync.last_active_tab = project.active_tab.clone();
    sync.last_declarations_expanded = sync.declarations_expanded;
    sync.last_effective_decl_expanded = eff_decl_expanded;
    sync.last_fold_revision = sync.fold_revision;
    sync.last_expand_all_ifs = project.expand_all_if_blocks;
    sync.last_selected_graph_node = project.selected_graph_node.clone();
    redraw.write(RequestRedraw);

    // Fast path: when only command selection or the active playing line changed, update
    // existing row backgrounds, borders, line-number gutters, and indent guides in-place
    // instead of despawning and respawning the entire Command List and Tab Bar.
    if can_patch_in_place {
        let selected_child_indent: Option<(usize, usize, usize)> =
            project.active_doc().and_then(|doc| {
                project.selected_command.and_then(|sel_id| {
                    let parent_pos = doc.commands.iter().position(|c| c.id == sel_id)?;
                    let parent_indent = doc.commands[parent_pos].indent;
                    let mut end_pos = parent_pos + 1;
                    while end_pos < doc.commands.len()
                        && doc.commands[end_pos].indent > parent_indent
                    {
                        end_pos += 1;
                    }
                    (end_pos > parent_pos + 1)
                        .then_some((parent_pos + 1, end_pos, parent_indent + 1))
                })
            });

        for (mut row_btn, mut bg, mut border) in &mut q_row_buttons {
            let selected = project.selected_command == Some(row_btn.command_index);
            let playing = playing_cmd_id == Some(row_btn.command_index);
            if row_btn.selected != selected || row_btn.playing != playing {
                row_btn.selected = selected;
                row_btn.playing = playing;
                bg.0 = if selected {
                    colors::ROW_SELECTED_BG
                } else if playing {
                    colors::ROW_PLAYING_BG
                } else if row_btn.is_invalid_await {
                    Color::srgba(0.45, 0.12, 0.12, 0.25)
                } else {
                    Color::NONE
                };
                *border = BorderColor::all(if playing {
                    colors::ROW_PLAYING_BORDER
                } else if selected {
                    colors::ROW_SELECTED_BORDER
                } else if row_btn.is_invalid_await {
                    colors::ERROR_RED.with_alpha(0.6)
                } else {
                    Color::NONE
                });
            }
        }

        for (label, mut text, mut color) in &mut q_line_labels {
            let playing = playing_cmd_id == Some(label.command_index);
            let desired_text = if playing {
                format!(">{:>2}", label.line)
            } else {
                format!("{:>3}", label.line)
            };
            if text.0 != desired_text {
                text.0 = desired_text;
            }
            let desired_color = if playing {
                colors::ROW_PLAYING_BORDER
            } else {
                colors::TEXT_MUTED
            };
            if color.0 != desired_color {
                color.0 = desired_color;
            }
        }

        for (guide, mut bg, mut node) in &mut q_indent_guides {
            let is_active_branch = selected_child_indent.is_some_and(|(s, e, lvl)| {
                guide.command_index >= s && guide.command_index < e && guide.level == lvl
            });
            if guide.owner_kind == CommandKind::Parallel {
                let desired_color = if is_active_branch {
                    colors::CMD_PARALLEL
                } else {
                    colors::CMD_PARALLEL.with_alpha(0.55)
                };
                if bg.0 != desired_color {
                    bg.0 = desired_color;
                }
            } else {
                let (desired_color, desired_w) =
                    indent_rail_style(guide.owner_kind, is_active_branch);
                let desired_width = px(desired_w);
                if bg.0 != desired_color {
                    bg.0 = desired_color;
                }
                if node.width != desired_width {
                    node.width = desired_width;
                }
            }
        }
        // Patch inline-edited command summary text in-place (zero despawns/respawns while typing!).
        if let Some(doc) = project.active_doc() {
            for (summary_lbl, mut text) in &mut q_summary_labels {
                if let Some(item) = doc.commands.get(summary_lbl.command_index) {
                    let desired = truncate_display(&item.summary, 58);
                    if text.0 != desired {
                        text.0 = desired;
                    }
                }
            }
        }
        return;
    }

    let cached_blocks = ensure_cached_blocks(&project, &mut sync).to_vec();

    sync.last_cull_row_count = usize::MAX;

    // 1. Rebuild script tabs strip only when project state actually changed.
    // All open tabs are rendered inside the horizontally scrollable tab bar.
    if need_tabs_rebuild {
        commands.entity(tabs_entity).despawn_children();
        sync.pending_tab_scroll_frames = 2;

        for path in &project.open_tabs {
            let is_active = project.active_tab.as_deref() == Some(path.as_str());
            let is_dirty = project.documents.get(path).is_some_and(|d| d.dirty);
            let title = display_script_name(path);
            let bg = if is_active {
                colors::TAB_ACTIVE_BG
            } else {
                colors::TAB_INACTIVE_BG
            };
            let border = if is_active {
                colors::TAB_ACTIVE_BORDER
            } else {
                colors::PANEL_BORDER
            };
            let tab_path = path.clone();
            let close_path = path.clone();
            let show_close = project.open_tabs.len() > 1;

            let tab_entity = commands
                .spawn_scene(bsn! {
                    Node {
                        flex_shrink: 0.0,
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(5),
                        padding: UiRect::axes(px(7), px(3)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({bg})
                    BorderColor::all(border)
                    ScriptTabButton { path: {tab_path} }
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_tab_press)
                    Children [
                        @{icons::icon(
                            if project.is_ui_script(path) { Icon::LayoutPanelTop } else { Icon::FileText },
                            11.5,
                            if is_active { colors::GRAPH_NODE_SELECTED_BORDER } else { colors::TEXT_MUTED },
                        )}
                        --
                        Text({title})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: size::COMPACT_FONT,
                        }
                        TextColor({if is_active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                        TextLayout { linebreak: LineBreak::NoWrap }
                    ]
                })
                .id();

            if is_dirty {
                let dot = commands
                    .spawn_scene(bsn! {
                        Node {
                            width: px(6),
                            height: px(6),
                            border_radius: BorderRadius::all(px(3)),
                        }
                        BackgroundColor({colors::DIRTY_DOT})
                        Pickable::IGNORE
                    })
                    .id();
                commands.entity(tab_entity).add_child(dot);
            }

            if show_close {
                let close_ent = commands
                    .spawn_scene(bsn! {
                        Node {
                            padding: UiRect::horizontal(px(2)),
                        }
                        CloseTabButton { path: {close_path} }
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_tab_close_press)
                        Children [
                            @{icons::icon(Icon::X, 11.0, colors::TEXT_MUTED)}
                        ]
                    })
                    .id();
                commands.entity(tab_entity).add_child(close_ent);
            }

            commands.entity(tabs_entity).add_child(tab_entity);
        }
    }

    // 2. Rebuild Command List body
    commands.entity(body_entity).despawn_children();
    let Some(doc) = project.active_doc() else {
        let empty = commands
            .spawn_scene(bsn! {
                Text("No script open. Select a node in the Story Graph or click + to create one.")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: size::COMPACT_FONT,
                }
                TextColor({colors::TEXT_MUTED})
            })
            .id();
        commands.entity(body_entity).add_child(empty);
        return;
    };

    if let Some(err) = &doc.parse_error {
        let banner = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    padding: UiRect::all(px(6)),
                    margin: UiRect::bottom(px(6)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({Color::srgba(0.45, 0.12, 0.12, 0.5)})
                BorderColor::all(colors::ERROR_RED)
                Children [
                    Text({format!("Parse error: {err}")})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(11.5),
                    }
                    TextColor({colors::ERROR_RED})
                ]
            })
            .id();
        commands.entity(body_entity).add_child(banner);
    }

    {
            let filter = project.search_query.trim();
            if !filter.is_empty() {
                // Global cross-script search results (mirrors Naninovel Spotlight search).
                let hits = project.search_project(filter, 24);
                let header = commands
                    .spawn_scene(bsn! {
                        Text({format!("Search Results ({})", hits.len())})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: FontSize::Px(11.0),
                        }
                        TextColor({colors::TEXT_MUTED})
                    })
                    .id();
                commands.entity(body_entity).add_child(header);
                for hit in hits {
                    let loc = match hit.line {
                        Some(l) => format!("{}:{l}", display_script_name(&hit.path)),
                        None => display_script_name(&hit.path),
                    };
                    let preview = truncate_display(&hit.preview, 44);
                    let row = commands
                        .spawn_scene(bsn! {
                            Node {
                                width: percent(100),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                justify_content: JustifyContent::SpaceBetween,
                                column_gap: px(6),
                                padding: UiRect::axes(px(7), px(4)),
                                border: UiRect::all(px(1)),
                                border_radius: BorderRadius::all(px(4)),
                            }
                            BackgroundColor({colors::GRAPH_PORT_BG})
                            BorderColor::all(colors::PANEL_BORDER)
                            SearchResultRow {
                                path: {hit.path},
                                command_index: {hit.command_index},
                                line: {hit.line},
                            }
                            EntityCursor::System(SystemCursorIcon::Pointer)
                            on(on_search_hit_press)
                            Children [
                                Text({preview})
                                TextFont {
                                    font: FontSourceTemplate::Handle(fonts::MONO),
                                    font_size: FontSize::Px(11.5),
                                }
                                TextColor({colors::TEXT_PRIMARY})
                                --
                                Text({loc})
                                TextFont {
                                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                                    font_size: FontSize::Px(10.0),
                                }
                                TextColor({colors::TEXT_MUTED})
                            ]
                        })
                        .id();
                    commands.entity(body_entity).add_child(row);
                }
                return;
            }

            // Reuse cached deferred task bindings (`let t = ...` <-> `t.await()`) and build
            // visible row list (collapsible `Imports & Cast` drawer + neutral CFG block dividers
            // + auto-folded adjacent awaits).
            let task_analysis = &doc.task_analysis;
            let max_task_lanes = (0..doc.commands.len())
                .map(|i| task_analysis.gutter_spans_at(i).len())
                .max()
                .unwrap_or(0)
                .min(3);
            let doc_task_gutter_px = if max_task_lanes == 0 {
                0.0
            } else {
                (max_task_lanes as f32) * 4.0 + 4.0
            };
            let visible_rows = build_visible_rows(
                &doc.commands,
                task_analysis,
                &cached_blocks,
                sync.declarations_expanded,
                &sync.collapsed_blocks,
                project.selected_command,
            );

            // Track enclosing block kind per indent level so Parallel (double cyan rail) and
            // Sequence (purple rail) blocks have immediately distinguishable visual containers.
            let mut indent_kinds_by_cmd: Vec<Vec<CommandKind>> =
                vec![Vec::new(); doc.commands.len()];
            let mut active_block_stack: Vec<(usize, CommandKind)> = Vec::new();
            for (idx, item) in doc.commands.iter().enumerate() {
                while active_block_stack
                    .last()
                    .is_some_and(|(lvl, _)| *lvl >= item.indent)
                {
                    active_block_stack.pop();
                }
                let mut kinds = Vec::with_capacity(item.indent);
                for level in 1..=item.indent {
                    let owner = active_block_stack
                        .iter()
                        .rev()
                        .find(|(lvl, _)| *lvl == level - 1)
                        .map(|(_, k)| *k)
                        .unwrap_or(CommandKind::ControlFlow);
                    kinds.push(owner);
                }
                indent_kinds_by_cmd[idx] = kinds;
                if matches!(
                    item.kind,
                    CommandKind::Parallel
                        | CommandKind::Sequence
                        | CommandKind::ControlFlow
                        | CommandKind::Choice
                        | CommandKind::ChoiceOption
                        | CommandKind::Declaration
                ) || matches!(item.fields, CommandFields::ScopedBlock { .. })
                {
                    active_block_stack.push((item.indent, item.kind));
                }
            }

            // Compute the range of indented child rows owned by the currently selected parent block
            // so their vertical indent guides highlight bright blue.
            let selected_child_indent: Option<(usize, usize, usize)> =
                project.selected_command.and_then(|sel_id| {
                    let parent_pos = doc.commands.iter().position(|c| c.id == sel_id)?;
                    let parent_indent = doc.commands[parent_pos].indent;
                    let mut end_pos = parent_pos + 1;
                    while end_pos < doc.commands.len()
                        && doc.commands[end_pos].indent > parent_indent
                    {
                        end_pos += 1;
                    }
                    (end_pos > parent_pos + 1).then_some((parent_pos + 1, end_pos, parent_indent + 1))
                });

            let total = visible_rows.len();
            let first_visible = first_visible.min(total);
            let last_visible = last_visible.min(total);

            // Spawn clean top-level cards (depth 0 only) plus subtle horizontal branch hairlines
            // above `else if` / `else` rows. Nested scopes use continuous vertical block rails
            // instead of stacked 4-sided boxes so narrow sidebars stay crisp and legible.
            let group_layout = build_command_group_layout(
                &doc.commands,
                &visible_rows,
                &cached_blocks,
                &sync.collapsed_blocks,
                project.selected_command,
            );
            if first_visible < last_visible {
                for frame in &group_layout.top_frames {
                    if frame.end_row < first_visible || frame.start_row >= last_visible {
                        continue;
                    }
                    let is_selected_block = frame.block_id.as_deref().is_some_and(|id| {
                        project.selected_graph_node.as_deref() == Some(id)
                    });
                    let draw_start = frame.start_row.max(first_visible.saturating_sub(1));
                    let draw_end = frame.end_row.min(last_visible.saturating_sub(1));
                    let top_y = if draw_start == frame.start_row {
                        if frame.has_header_row {
                            (draw_start as f32) * CMD_ROW_PITCH + 6.0
                        } else {
                            (draw_start as f32) * CMD_ROW_PITCH - 0.5
                        }
                    } else {
                        (draw_start as f32) * CMD_ROW_PITCH
                    };
                    let bot_y = ((draw_end + 1) as f32) * CMD_ROW_PITCH - 1.5;
                    let frame_h = (bot_y - top_y).max(20.0);
                    let frame_bg = if is_selected_block {
                        Color::srgb(0.112, 0.118, 0.130)
                    } else {
                        Color::srgb(0.106, 0.111, 0.121)
                    };
                    let frame_border = if is_selected_block {
                        Color::srgba(0.80, 0.84, 0.90, 0.34)
                    } else {
                        Color::srgba(0.62, 0.66, 0.72, 0.14)
                    };
                    let frame_ent = commands
                        .spawn((
                            Node {
                                position_type: PositionType::Absolute,
                                left: px(-2),
                                right: px(-2),
                                top: px(top_y),
                                height: px(frame_h),
                                border: UiRect::all(px(1)),
                                border_radius: BorderRadius::all(px(6)),
                                ..default()
                            },
                            BackgroundColor(frame_bg),
                            BorderColor::all(frame_border),
                            Pickable::IGNORE,
                        ))
                        .id();
                    commands.entity(body_entity).add_child(frame_ent);
                }

                for sep in &group_layout.branch_separators {
                    if sep.row_pos < first_visible || sep.row_pos >= last_visible {
                        continue;
                    }
                    let sep_left = doc_task_gutter_px + (sep.indent as f32) * 16.0 + 4.0;
                    let sep_y = (sep.row_pos as f32) * CMD_ROW_PITCH - 1.0;
                    let line = commands
                        .spawn((
                            Node {
                                position_type: PositionType::Absolute,
                                left: px(sep_left),
                                right: px(4.0),
                                top: px(sep_y),
                                height: px(1),
                                ..default()
                            },
                            BackgroundColor(Color::srgba(0.64, 0.68, 0.75, 0.16)),
                            Pickable::IGNORE,
                        ))
                        .id();
                    commands.entity(body_entity).add_child(line);
                }
            }

            if first_visible > 0 {
                // Subtract one row_gap because `CommandListBody` inserts a gap after this spacer.
                let top_h = ((first_visible as f32) * CMD_ROW_PITCH - CMD_ROW_GAP).max(0.0);
                let spacer = commands
                    .spawn((
                        Node {
                            width: percent(100),
                            height: px(top_h),
                            flex_shrink: 0.0,
                            ..default()
                        },
                        Pickable::IGNORE,
                    ))
                    .id();
                commands.entity(body_entity).add_child(spacer);
            }

            for row_pos in first_visible..last_visible {
                match visible_rows[row_pos] {
                    VisibleRow::DeclarationsHeader { count, expanded } => {
                        let header = spawn_declarations_drawer_row(&mut commands, count, expanded);
                        commands.entity(body_entity).add_child(header);
                    }
                    VisibleRow::BlockHeader {
                        block_idx,
                        first_cmd_idx,
                    } => {
                        if let Some(span) = cached_blocks.get(block_idx) {
                            let is_selected_block = project.selected_graph_node.as_deref()
                                == Some(span.block_id.as_str());
                            let divider = spawn_block_divider_row(
                                &mut commands,
                                span,
                                first_cmd_idx,
                                is_selected_block,
                            );
                            commands.entity(body_entity).add_child(divider);
                        }
                    }
                    VisibleRow::Command(cmd_idx) => {
                        let item = &doc.commands[cmd_idx];
                        let selected = project.selected_command == Some(item.id);
                        let playing = playing_cmd_id == Some(item.id);
                        let highlighted_guide_level = selected_child_indent.and_then(|(s, e, lvl)| {
                            (cmd_idx >= s && cmd_idx < e).then_some(lvl)
                        });
                        let active_lanes: Vec<(usize, bool, bool)> = task_analysis
                            .gutter_spans_at(cmd_idx)
                            .into_iter()
                            .take(3)
                            .map(|(ti, is_start, is_end)| {
                                (task_analysis.tasks[ti].color_index, is_start, is_end)
                            })
                            .collect();
                        let graph_block_badge = group_layout
                            .graph_badge_for_cmd
                            .get(cmd_idx)
                            .copied()
                            .flatten()
                            .and_then(|b_idx| cached_blocks.get(b_idx))
                            .map(|span| {
                                let is_sel = project.selected_graph_node.as_deref()
                                    == Some(span.block_id.as_str());
                                (span, is_sel)
                            });
                        let fold_state = if is_structured_group_start(&doc.commands, cmd_idx) {
                            Some(
                                group_layout
                                    .collapsed_child_counts
                                    .get(cmd_idx)
                                    .copied()
                                    .flatten(),
                            )
                        } else {
                            None
                        };
                        let row = spawn_command_row(
                            &mut commands,
                            row_pos,
                            item,
                            selected,
                            playing,
                            project.show_line_numbers,
                            highlighted_guide_level,
                            &indent_kinds_by_cmd[cmd_idx],
                            &task_analysis,
                            &active_lanes,
                            doc_task_gutter_px,
                            fold_state,
                            graph_block_badge,
                        );
                        commands.entity(body_entity).add_child(row);
                    }
                }
            }

            if last_visible < total {
                let bot_h =
                    (((total - last_visible) as f32) * CMD_ROW_PITCH - CMD_ROW_GAP).max(0.0);
                let spacer = commands
                    .spawn((
                        Node {
                            width: percent(100),
                            height: px(bot_h),
                            flex_shrink: 0.0,
                            ..default()
                        },
                        Pickable::IGNORE,
                    ))
                    .id();
                commands.entity(body_entity).add_child(spacer);
            }

            // Bottom full-width `+` append bar (single-click: command picker; double-click: Dialogue).
            let add_bar = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        height: px(26),
                        margin: UiRect {
                            top: px(6),
                            bottom: px(8),
                        },
                        justify_content: JustifyContent::Center,
                        align_items: AlignItems::Center,
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BottomAppendBar
                    BackgroundColor({Color::NONE})
                    BorderColor::all(colors::PANEL_BORDER)
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_bottom_append_press)
                    on(on_bottom_append_over)
                    on(on_bottom_append_out)
                    Children [
                        @{icons::icon(Icon::Plus, 14.0, colors::TEXT_MUTED)}
                    ]
                })
                .id();
            commands.entity(body_entity).add_child(add_bar);
    }
}

fn spawn_block_divider_row(
    commands: &mut Commands,
    span: &ScriptBlockSpan,
    first_cmd_idx: usize,
    is_selected_block: bool,
) -> Entity {
    // Feather-light borderless corner caption sitting softly inside the enclosing block frame.
    let title_col = if is_selected_block {
        Color::srgba(0.82, 0.85, 0.90, 0.82)
    } else {
        Color::srgba(0.58, 0.61, 0.67, 0.56)
    };
    let title = span.title.clone();
    commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                height: px(CMD_ROW_HEIGHT),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::FlexEnd,
                padding: UiRect {
                    left: px(7),
                    right: px(6),
                    top: px(8),
                    bottom: px(2),
                },
            }
            BackgroundColor({Color::NONE})
            BlockDividerRow {
                block_id: {span.block_id.clone()},
                first_cmd_idx: {first_cmd_idx},
                start_line: {span.start_line},
                end_line: {span.end_line},
            }
            Tooltip("Focus Block in Graph")
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_block_divider_press)
            Children [
                Text({title})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(9.5),
                }
                TextColor({title_col})
                TextLayout { linebreak: LineBreak::NoWrap }
                Pickable::IGNORE
            ]
        })
        .id()
}

fn spawn_declarations_drawer_row(
    commands: &mut Commands,
    count: usize,
    expanded: bool,
) -> Entity {
    let chevron = if expanded {
        Icon::ChevronDown
    } else {
        Icon::ChevronRight
    };
    let label = format!("Imports & Cast ({count})");
    commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                height: px(CMD_ROW_HEIGHT),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(6),
                padding: UiRect::axes(px(8), px(2)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({Color::srgba(0.14, 0.16, 0.21, 0.72)})
            BorderColor::all(colors::PANEL_BORDER)
            DeclarationsDrawerToggle
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_declarations_drawer_toggle)
            Children [
                @{icons::icon(chevron, 11.5, colors::TEXT_MUTED)}
                --
                @{icons::icon(Icon::FileText, 11.5, colors::CMD_DECLARATION)}
                --
                Text({label})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(11.0),
                }
                TextColor({colors::TEXT_MUTED})
                TextLayout { linebreak: LineBreak::NoWrap }
            ]
        })
        .id()
}

#[allow(clippy::too_many_arguments)]
fn spawn_command_row(
    commands: &mut Commands,
    row_position: usize,
    item: &CommandItem,
    selected: bool,
    playing: bool,
    show_line_numbers: bool,
    highlighted_guide_level: Option<usize>,
    indent_owner_kinds: &[CommandKind],
    task_analysis: &TaskBindingAnalysis,
    active_lanes: &[(usize, bool, bool)],
    doc_task_gutter_px: f32,
    fold_state: Option<Option<usize>>,
    graph_block_badge: Option<(&ScriptBlockSpan, bool)>,
) -> Entity {
    let accent = command_accent(item.kind);
    let cmd_glyph = icons::command_icon(item.kind);
    let is_comment = item.kind == CommandKind::Comment;
    let is_invalid_await = task_analysis.invalid_order_awaits.contains(&item.id)
        || task_analysis.unresolved_awaits.contains(&item.id);
    let text_color = if is_invalid_await {
        colors::ERROR_RED
    } else if is_comment {
        colors::TEXT_COMMENT
    } else {
        colors::TEXT_PRIMARY
    };
    let bg = if selected {
        colors::ROW_SELECTED_BG
    } else if playing {
        colors::ROW_PLAYING_BG
    } else if is_invalid_await {
        Color::srgba(0.45, 0.12, 0.12, 0.25)
    } else {
        Color::NONE
    };
    let border = if playing {
        colors::ROW_PLAYING_BORDER
    } else if selected {
        colors::ROW_SELECTED_BORDER
    } else if is_invalid_await {
        colors::ERROR_RED.with_alpha(0.6)
    } else {
        Color::NONE
    };
    let gutter_extra_px = doc_task_gutter_px;
    let indent_px = (item.indent as f32) * 16.0;
    let line_str = if playing {
        format!(">{:>2}", item.line)
    } else {
        format!("{:>3}", item.line)
    };
    let summary = truncate_display(&item.summary, 58);

    let is_foldable = fold_state.is_some();
    let collapsed_count = fold_state.flatten();
    let fold_icon = if collapsed_count.is_some() {
        Icon::ChevronRight
    } else {
        Icon::ChevronDown
    };

    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                height: px(CMD_ROW_HEIGHT),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(5),
                padding: UiRect {
                    left: px(6.0 + gutter_extra_px + indent_px),
                    right: px(6.0),
                    top: px(2.0),
                    bottom: px(2.0),
                },
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({bg})
            BorderColor::all(border)
            CommandRowButton {
                row_position: {row_position},
                command_index: {item.id},
                selected: {selected},
                playing: {playing},
                is_invalid_await: {is_invalid_await},
            }
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_command_row_press)
            on(on_command_row_over)
            on(on_command_row_out)
            Children [
                // Line number gutter (toggleable with Cmd/Ctrl+L)
                Text({line_str})
                CommandRowLineLabel {
                    command_index: {item.id},
                    line: {item.line},
                }
                Node {
                    display: {if show_line_numbers { Display::Flex } else { Display::None }},
                    flex_shrink: 0.0,
                    min_width: px(24),
                }
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(10.5),
                }
                TextColor({if playing { colors::ROW_PLAYING_BORDER } else { colors::TEXT_MUTED }})
                TextLayout { linebreak: LineBreak::NoWrap }
                --
                // Optional collapse/expand chevron for structured block openers (`if`, `while`, `choice`, etc.)
                Node {
                    display: {if is_foldable { Display::Flex } else { Display::None }},
                    width: px(14),
                    height: px(18),
                    flex_shrink: 0.0,
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    border_radius: BorderRadius::all(px(3)),
                }
                CommandBlockFoldToggle {
                    command_id: {item.id},
                }
                EntityCursor::System(SystemCursorIcon::Pointer)
                Tooltip("Toggle Collapse Block")
                on(on_command_block_fold_press)
                Children [
                    @{icons::icon(fold_icon, 11.0, colors::TEXT_MUTED)}
                ]
                --
                // Colored command type icon badge
                Node {
                    width: px(22),
                    height: px(18),
                    flex_shrink: 0.0,
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    border_radius: BorderRadius::all(px(3)),
                }
                BackgroundColor({accent.with_alpha(0.16)})
                Children [
                    @{icons::icon(cmd_glyph, 11.5, accent)}
                ]
                --
                // Command summary text
                Node {
                    flex_grow: 1.0,
                    min_width: px(0),
                    overflow: Overflow::clip(),
                }
                Children [
                    Text({summary})
                    CommandRowSummaryLabel {
                        command_index: {item.id},
                    }
                    TextFont {
                        font: {FontSourceTemplate::Handle((if is_comment { fonts::REGULAR } else { fonts::MONO }).into())},
                        font_size: FontSize::Px(12.0),
                    }
                    TextColor({text_color})
                    TextLayout { linebreak: LineBreak::NoWrap }
                ]
            ]
        })
        .id();

    // Right-side status / task link pills
    if let Some(info) = task_analysis.info_for_cmd(item.id) {
        if info.producer_cmd_idx == item.id {
            if info.is_adjacent_single_use {
                spawn_static_pill(commands, row, "Wait", colors::CMD_PARALLEL);
            } else if let Some(&consumer_cmd) = info.consumer_cmd_indices.first() {
                let color = task_color(info.color_index);
                let label = format!("\u{2197} {}", info.tag);
                spawn_task_jump_pill(
                    commands,
                    row,
                    &label,
                    color,
                    consumer_cmd,
                    "Click to jump to await",
                );
            }
        } else {
            let invalid = task_analysis.invalid_order_awaits.contains(&item.id);
            let color = if invalid {
                colors::ERROR_RED
            } else {
                task_color(info.color_index)
            };
            let label = if invalid {
                format!("! {}", info.tag)
            } else {
                format!("\u{23F3} {}", info.tag)
            };
            spawn_task_jump_pill(
                commands,
                row,
                &label,
                color,
                info.producer_cmd_idx,
                if invalid {
                    "Await appears before task start — click to jump to producer"
                } else {
                    "Click to jump to task start"
                },
            );
        }
    } else if task_analysis.unresolved_awaits.contains(&item.id) {
        spawn_static_pill(commands, row, "? missing", colors::ERROR_RED);
    } else if let CommandFields::AsyncBlock { exec_mode, .. } = &item.fields {
        match exec_mode {
            AsyncExecMode::WaitHere => spawn_static_pill(commands, row, "Wait", colors::CMD_PARALLEL),
            AsyncExecMode::Background => spawn_static_pill(commands, row, "BG", colors::TEXT_MUTED),
            AsyncExecMode::Handle => {}
        }
    }

    // Hidden child count badge when this structured block is collapsed.
    if let Some(hidden) = collapsed_count {
        let label = format!("+{hidden}");
        spawn_static_pill(commands, row, &label, colors::TEXT_MUTED);
    }

    // Subtle clickable Node Graph block badge on structured block headers (`If #1`, `Loop #2`, `Choice #1`).
    if let Some((span, is_selected_block)) = graph_block_badge {
        let title_col = if is_selected_block {
            Color::srgba(0.84, 0.88, 0.94, 0.90)
        } else {
            Color::srgba(0.60, 0.64, 0.71, 0.62)
        };
        let badge_bg = if is_selected_block {
            Color::srgba(0.80, 0.84, 0.90, 0.14)
        } else {
            Color::srgba(0.62, 0.66, 0.72, 0.07)
        };
        let title = span.title.clone();
        let badge = commands
            .spawn_scene(bsn! {
                Node {
                    height: px(16),
                    flex_shrink: 0.0,
                    padding: UiRect::horizontal(px(5)),
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    border_radius: BorderRadius::all(px(3)),
                }
                BackgroundColor({badge_bg})
                BlockDividerRow {
                    block_id: {span.block_id.clone()},
                    first_cmd_idx: {item.id},
                    start_line: {span.start_line},
                    end_line: {span.end_line},
                }
                Tooltip("Focus Block in Graph")
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_block_divider_press)
                Children [
                    Text({title})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(9.5),
                    }
                    TextColor({title_col})
                    TextLayout { linebreak: LineBreak::NoWrap }
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(row).add_child(badge);
    }

    // Task Lifecycle Gutter vertical bars on the far left of spanned rows.
    for (lane_idx, &(color_idx, is_start, is_end)) in active_lanes.iter().enumerate() {
        let lane_x = 3.0 + (lane_idx as f32) * 4.0;
        let lane_color = task_color(color_idx);
        let top_px = if is_start { 6.0 } else { -2.0 };
        let bottom_px = if is_end { 6.0 } else { -2.0 };
        let bar = commands
            .spawn_scene(bsn! {
                Node {
                    position_type: PositionType::Absolute,
                    left: px(lane_x),
                    top: px(top_px),
                    bottom: px(bottom_px),
                    width: px(2),
                    border_radius: BorderRadius::all(px(1)),
                }
                BackgroundColor({lane_color.with_alpha(0.85)})
                Pickable::IGNORE
            })
            .id();
        commands.entity(row).add_child(bar);
        if is_start || is_end {
            let dot_top = if is_start { 4.0 } else { CMD_ROW_HEIGHT - 9.0 };
            let cap = commands
                .spawn_scene(bsn! {
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(lane_x - 1.5),
                        top: px(dot_top),
                        width: px(5),
                        height: px(5),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    BackgroundColor({lane_color})
                    Pickable::IGNORE
                })
                .id();
            commands.entity(row).add_child(cap);
        }
    }

    // Render continuous per-level vertical block rails (double cyan rail for `par`, purple rail
    // for `seq`, tinted rails for `if`/`while`/`choice`, bright blue when parent block is selected).
    for level in 1..=item.indent {
        let is_active_branch = highlighted_guide_level == Some(level);
        let owner_kind = indent_owner_kinds
            .get(level - 1)
            .copied()
            .unwrap_or(CommandKind::ControlFlow);
        let guide_x = gutter_extra_px + (level as f32) * 16.0 - 4.0;
        if owner_kind == CommandKind::Parallel {
            let rail_color = if is_active_branch {
                colors::CMD_PARALLEL
            } else {
                colors::CMD_PARALLEL.with_alpha(0.55)
            };
            for offset in [-1.5f32, 1.5f32] {
                let guide = commands
                    .spawn_scene(bsn! {
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(guide_x + offset),
                            top: px(-1.5),
                            bottom: px(-1.5),
                            width: px(1.5),
                        }
                        BackgroundColor({rail_color})
                        CommandRowIndentGuide {
                            command_index: {item.id},
                            level: {level},
                            owner_kind: {owner_kind},
                        }
                        Pickable::IGNORE
                    })
                    .id();
                commands.entity(row).add_child(guide);
            }
        } else {
            let (guide_color, guide_width) = indent_rail_style(owner_kind, is_active_branch);
            let guide = commands
                .spawn_scene(bsn! {
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(guide_x),
                        top: px(-1.5),
                        bottom: px(-1.5),
                        width: px(guide_width),
                    }
                    BackgroundColor({guide_color})
                    CommandRowIndentGuide {
                        command_index: {item.id},
                        level: {level},
                        owner_kind: {owner_kind},
                    }
                    Pickable::IGNORE
                })
                .id();
            commands.entity(row).add_child(guide);
        }
    }

    row
}

fn spawn_static_pill(commands: &mut Commands, parent: Entity, text: &str, color: Color) {
    let label = text.to_string();
    let pill = commands
        .spawn_scene(bsn! {
            Node {
                flex_shrink: 0.0,
                padding: UiRect::axes(px(5), px(1)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(3)),
            }
            BackgroundColor({color.with_alpha(0.16)})
            BorderColor::all(color.with_alpha(0.45))
            Pickable::IGNORE
            Children [
                Text({label})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(9.5),
                }
                TextColor({color})
                TextLayout { linebreak: LineBreak::NoWrap }
                Pickable::IGNORE
            ]
        })
        .id();
    commands.entity(parent).add_child(pill);
}

fn spawn_task_jump_pill(
    commands: &mut Commands,
    parent: Entity,
    text: &str,
    color: Color,
    target_cmd_id: usize,
    tip: &'static str,
) {
    let label = text.to_string();
    let pill = commands
        .spawn_scene(bsn! {
            Node {
                flex_shrink: 0.0,
                padding: UiRect::axes(px(5), px(1)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(3)),
            }
            BackgroundColor({color.with_alpha(0.20)})
            BorderColor::all(color.with_alpha(0.65))
            TaskBadgeJumpButton { target_cmd_id: {target_cmd_id} }
            Tooltip(tip)
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_task_badge_jump_press)
            Children [
                Text({label})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(9.5),
                }
                TextColor({color})
                TextLayout { linebreak: LineBreak::NoWrap }
                Pickable::IGNORE
            ]
        })
        .id();
    commands.entity(parent).add_child(pill);
}

fn truncate_display(s: &str, max_chars: usize) -> String {
    let mut iter = s.chars();
    let collected: String = iter.by_ref().take(max_chars).collect();
    if iter.next().is_some() {
        format!("{collected}...")
    } else {
        collected
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normal_scripts_render_without_scroll_virtualization_churn() {
        // `b999.hks` (~196 lines) renders all rows at once so scrolling never despawns entities.
        let (first, last, bucket) = compute_virtual_window(220, 2400.0, 600.0, CMD_ROW_PITCH);
        assert_eq!((first, last, bucket), (0, 220, 0));
    }

    #[test]
    fn large_scripts_clamp_scroll_and_keep_window_non_empty() {
        let total = 4138;
        let max_scroll = compute_max_scroll_y(total, CMD_ROW_PITCH, 600.0, 56.0);
        let (first, last, _bucket) = compute_virtual_window(total, max_scroll, 600.0, CMD_ROW_PITCH);
        assert!(last == total);
        assert!(first < last, "bottom of large script must remain visible");
        assert!(last - first >= 20);
    }

    #[test]
    fn nested_if_else_while_and_choice_form_nested_groups_without_fragmented_inner_blocks() {
        let src = r#"bg("room")
"Alice": "Intro"
if action == "cg" {
    var vi = 0
    while vi < count {
        if !unlocked {
            vi = vi + 1
            continue
        }
        "Alice": "Show"
    }
} else if action == "music" {
    "Alice": "Music"
} else {
    "Alice": "Exit"
}
choice("Next") {
    option("A") {
        "Alice": "Chose A"
    }
    option("B") {
        "Alice": "Chose B"
    }
}
"Alice": "Outro"
"#;
        let (commands, parse_err) = crate::model::parse_command_list(src);
        assert!(parse_err.is_none(), "unexpected parse error: {parse_err:?}");
        let analysis = crate::model::analyze_task_bindings(&commands);
        let blocks = extract_script_block_spans(
            "scripts/test.hks",
            src,
            true,
            &std::collections::BTreeMap::new(),
        );
        // Node Graph CFG lowering still produces distinct CFG nodes for If / Loop / inner Blocks.
        assert!(
            blocks.len() >= 6,
            "expected CFG blocks for node graph, got {}",
            blocks.len()
        );

        let empty_folds = BTreeSet::new();
        let visible = build_visible_rows(&commands, &analysis, &blocks, false, &empty_folds, None);
        let counted = count_visible_rows(&commands, &analysis, &blocks, false, &empty_folds, None);
        assert_eq!(counted, visible.len());

        // No fragmented `BlockHeader` rows should be emitted for indented interior commands.
        for row in &visible {
            if let VisibleRow::BlockHeader { first_cmd_idx, .. } = *row {
                assert_eq!(
                    commands[first_cmd_idx].indent, 0,
                    "indented command `{}` must not emit a top-level BlockHeader",
                    commands[first_cmd_idx].summary
                );
            }
        }

        let layout =
            build_command_group_layout(&commands, &visible, &blocks, &empty_folds, None);

        // Locate row positions of key statements.
        let row_of = |needle: &str| -> usize {
            visible
                .iter()
                .position(|r| {
                    matches!(r, VisibleRow::Command(c) if commands[*c].summary.contains(needle))
                })
                .unwrap_or_else(|| panic!("missing row containing `{needle}`"))
        };
        let outer_if_row = row_of("When action == \"cg\"");
        let else_if_row = row_of("Else when action == \"music\"");
        let else_row = row_of("Otherwise");
        let exit_row = row_of("Exit");
        let while_row = row_of("While vi < count");
        let inner_if_row = row_of("When not unlocked");
        let choice_row = visible
            .iter()
            .position(|r| matches!(r, VisibleRow::Command(c) if commands[*c].kind == CommandKind::Choice))
            .expect("missing Choice row");

        // 1. Outer `if / else if / else` is ONE top-level card containing its entire chain + 2 branch hairlines.
        let outer_if_frame = layout
            .top_frames
            .iter()
            .find(|f| f.start_row == outer_if_row && !f.has_header_row)
            .expect("outer if top-level card");
        assert_eq!(outer_if_frame.end_row, exit_row);
        assert_eq!(
            layout.branch_separators,
            vec![
                BranchSeparatorLine {
                    row_pos: else_if_row,
                    indent: 0,
                },
                BranchSeparatorLine {
                    row_pos: else_row,
                    indent: 0,
                },
            ]
        );

        // 2. Nested `while` and inner `if` do NOT spawn nested 4-sided boxes (they use single rails + fold chevrons).
        assert!(
            !layout.top_frames.iter().any(|f| f.start_row == while_row),
            "nested while must not spawn a 4-sided nested box"
        );
        assert!(
            !layout.top_frames.iter().any(|f| f.start_row == inner_if_row),
            "nested if must not spawn a 4-sided nested box"
        );

        // 3. `choice` is a top-level card wrapping its options cleanly.
        assert!(layout
            .top_frames
            .iter()
            .any(|f| f.start_row == choice_row && !f.has_header_row));

        // 4. Outer `if` and nested `while` still carry clickable inline graph-block badges.
        let outer_if_cmd = commands
            .iter()
            .position(|c| c.summary.contains("When action == \"cg\""))
            .unwrap();
        let while_cmd = commands
            .iter()
            .position(|c| c.summary.contains("While vi < count"))
            .unwrap();
        let continue_cmd = commands
            .iter()
            .position(|c| c.summary.contains("Continue"))
            .unwrap();
        assert!(layout.graph_badge_for_cmd[outer_if_cmd].is_some());
        assert!(layout.graph_badge_for_cmd[while_cmd].is_some());

        // 5. Collapsing `while` hides its entire body and records the exact hidden count;
        //    selecting a command inside it auto-reveals its body.
        let mut collapsed = BTreeSet::new();
        collapsed.insert(commands[while_cmd].id);
        let folded_rows =
            build_visible_rows(&commands, &analysis, &blocks, false, &collapsed, None);
        let folded_count =
            count_visible_rows(&commands, &analysis, &blocks, false, &collapsed, None);
        assert_eq!(folded_count, folded_rows.len());
        assert!(folded_rows.len() < visible.len());
        assert!(!folded_rows
            .iter()
            .any(|r| matches!(r, VisibleRow::Command(c) if *c == continue_cmd)));
        let folded_layout =
            build_command_group_layout(&commands, &folded_rows, &blocks, &collapsed, None);
        assert_eq!(folded_layout.collapsed_child_counts[while_cmd], Some(4));

        // Auto-reveal when selecting `Continue` inside the collapsed `while` loop.
        let revealed_rows = build_visible_rows(
            &commands,
            &analysis,
            &blocks,
            false,
            &collapsed,
            Some(commands[continue_cmd].id),
        );
        assert_eq!(revealed_rows.len(), visible.len());
    }
}
