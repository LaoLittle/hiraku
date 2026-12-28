use super::components::{
    CodeEditorActiveLineBar, CodeEditorCaretNode, CodeEditorCompletionPopup,
    CodeEditorContentLayer, CodeEditorGutterLayer, CodeEditorHScrollbarThumb,
    CodeEditorHScrollbarTrack, CodeEditorHoverPopup, CodeEditorMetricProbe,
    CodeEditorMinimapCanvas, CodeEditorMinimapSurface, CodeEditorMinimapViewportFrame,
    CodeEditorOverlayLayer, CodeEditorReadOnlyBanner, CodeEditorReadOnlyBannerIcon,
    CodeEditorReadOnlyBannerText, CodeEditorReferencesBackdrop, CodeEditorReferencesCloseBtn,
    CodeEditorReferencesHeader, CodeEditorReferencesList, CodeEditorReferencesPopup,
    CodeEditorReferencesScrollArea, CodeEditorReferencesTitle, CodeEditorRightRail,
    CodeEditorScrollbarThumb, CodeEditorScrollbarTrack, CodeEditorStatusHintsText,
    CodeEditorStatusHintsToggle, CodeEditorStatusLeft, CodeEditorStatusRight, CodeEditorSurface,
    CodeEditorTabsRow, CodeEditorTextViewport, CodeEditorWideMetricProbe, FileContextMenuPopup,
    FileExplorerNewFileBtn, FileExplorerNewFolderBtn, FileExplorerPane, FileExplorerRefreshBtn,
    FileExplorerScrollArea, FileExplorerSearchInput, FileExplorerSplitter, FileExplorerTreeList,
    ScriptWorkspaceRoot,
};
use super::explorer::{
    on_explorer_new_file_clicked, on_explorer_new_folder_clicked, on_explorer_refresh_clicked,
    on_explorer_search_changed, on_explorer_splitter_press,
};
use super::hover_status::on_code_status_hints_toggle_press;
use super::lsp::on_code_surface_focused_key;
use super::pointer_input::{
    on_code_hscroll_press, on_code_minimap_frame_out, on_code_minimap_frame_over,
    on_code_minimap_frame_press, on_code_minimap_surface_press, on_code_right_rail_consume_press,
    on_code_surface_press, on_code_vscroll_press,
};
use super::references::{
    on_references_backdrop_press, on_references_card_press, on_references_close_out,
    on_references_close_over, on_references_close_press, on_references_dialog_close_requested,
};
use super::{
    CODE_FONT_SIZE, CODE_GUTTER_WIDTH, CODE_LINE_HEIGHT, CODE_MINIMAP_WIDTH, CODE_PAD_X,
    CODE_PAD_Y, CODE_VSCROLL_RAIL_WIDTH, EXPLORER_DEFAULT_WIDTH, EXPLORER_MAX_WIDTH,
    EXPLORER_MIN_WIDTH, WIDE_METRIC_PROBE_TEXT,
};
use crate::icons;
use crate::icons::Icon;
use crate::layout::Tooltip;
use crate::theme::{ThemeLockedColor, colors};
use bevy::feathers::constants::{fonts, size};
use hiraku_petals::{PetalsTextInput, PetalsTextInputContainer, PetalsToolButton};
use bevy::input_focus::tab_navigation::TabIndex;
use bevy::picking::cursor::EntityCursor;
use bevy::prelude::{
    AlignItems, BackgroundColor, BorderColor, BorderRadius, Children, Color, Display,
    FlexDirection, FontSize, ImageNode, JustifyContent, Node, Overflow, Pickable, PositionType,
    Scene, ScrollPosition, Text, TextColor, TextFont, TextLayout, UiRect, ZIndex, bsn, on, percent,
    px,
};
use bevy::text::FontSourceTemplate;
use bevy::window::SystemCursorIcon;

// ---------------------------------------------------------------------------
// Workspace Scene (`WorkbenchScriptBody` child)
// ---------------------------------------------------------------------------

pub fn script_workspace_scene() -> impl Scene {
    bsn! {
        Node {
            width: percent(100),
            height: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Stretch,
            overflow: Overflow::clip(),
        }
        ScriptWorkspaceRoot
        Children [
            // Left Pane: Project File Explorer
            Node {
                width: px(EXPLORER_DEFAULT_WIDTH),
                min_width: px(EXPLORER_MIN_WIDTH),
                max_width: px(EXPLORER_MAX_WIDTH),
                height: percent(100),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(6)),
                overflow: Overflow::clip(),
            }
            FileExplorerPane
            BackgroundColor({colors::PANEL_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                // File Explorer Header
                Node {
                    width: percent(100),
                    height: px(30),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    padding: UiRect::horizontal(px(8)),
                    border: UiRect::bottom(px(1)),
                }
                BackgroundColor({colors::PANEL_HEADER_BG})
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(6),
                    }
                    Children [
                        @{icons::icon(Icon::FolderTree, 13.0, colors::TEXT_MUTED)}
                        --
                        Text("Files")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: size::COMPACT_FONT,
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                    ]
                    --
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(2),
                    }
                    Children [
                        @PetalsToolButton
                        FileExplorerNewFileBtn
                        Node { width: px(22), height: px(22), justify_content: JustifyContent::Center, align_items: AlignItems::Center }
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        Tooltip("New Script File")
                        on(on_explorer_new_file_clicked)
                        Children [ @{icons::button_icon(Icon::FilePlus, 13.0)} ]
                        --
                        @PetalsToolButton
                        FileExplorerNewFolderBtn
                        Node { width: px(22), height: px(22), justify_content: JustifyContent::Center, align_items: AlignItems::Center }
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        Tooltip("New Folder")
                        on(on_explorer_new_folder_clicked)
                        Children [ @{icons::button_icon(Icon::FolderPlus, 13.0)} ]
                        --
                        @PetalsToolButton
                        FileExplorerRefreshBtn
                        Node { width: px(22), height: px(22), justify_content: JustifyContent::Center, align_items: AlignItems::Center }
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        Tooltip("Refresh Files")
                        on(on_explorer_refresh_clicked)
                        Children [ @{icons::button_icon(Icon::RefreshCw, 12.5)} ]
                    ]
                ]
                --
                // Search / Filter input
                Node {
                    width: percent(100),
                    padding: UiRect::all(px(6)),
                    flex_shrink: 0.0,
                    border: UiRect::bottom(px(1)),
                }
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    @PetalsTextInputContainer
                    Node {
                        width: percent(100),
                        height: px(24),
                        align_items: AlignItems::Center,
                        column_gap: px(5),
                        padding: UiRect::horizontal(px(6)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    Children [
                        @{icons::icon(Icon::Search, 11.5, colors::TEXT_MUTED)}
                        --
                        @PetalsTextInput
                        FileExplorerSearchInput
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(11.5),
                        }
                        on(on_explorer_search_changed)
                    ]
                ]
                --
                // Scrollable File Tree
                Node {
                    width: percent(100),
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_height: px(0),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    overflow: Overflow::scroll_y(),
                }
                FileExplorerScrollArea
                ScrollPosition::default()
                Children [
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        padding: UiRect::axes(px(4), px(4)),
                        row_gap: px(1),
                    }
                    FileExplorerTreeList
                ]
            ]
            --
            // Vertical Splitter between File Explorer and Code Editor
            Node {
                width: px(6),
                height: percent(100),
                flex_shrink: 0.0,
            }
            FileExplorerSplitter
            BackgroundColor({Color::NONE})
            EntityCursor::System(SystemCursorIcon::ColResize)
            on(on_explorer_splitter_press)
            --
            // Center Pane: Syntax-Highlighted Code Editor (Right side intentionally empty)
            Node {
                flex_grow: 1.0,
                flex_basis: px(0),
                min_width: px(0),
                height: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(6)),
                overflow: Overflow::clip(),
            }
            BackgroundColor({colors::CODE_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                // Top Tabs & Compact Actions Bar
                Node {
                    width: percent(100),
                    height: px(30),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    padding: UiRect::horizontal(px(6)),
                    column_gap: px(6),
                    border: UiRect::bottom(px(1)),
                }
                BackgroundColor({colors::PANEL_HEADER_BG})
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    Node {
                        flex_grow: 1.0,
                        flex_shrink: 1.0,
                        min_width: px(0),
                        height: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(4),
                        overflow: Overflow::clip(),
                    }
                    CodeEditorTabsRow
                ]
                --
                // Yellow Read-Only Built-in Library Banner (shown only on read-only tabs)
                Node {
                    width: percent(100),
                    height: px(26),
                    flex_shrink: 0.0,
                    display: Display::None,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    padding: UiRect::horizontal(px(10)),
                    column_gap: px(7),
                    border: UiRect::bottom(px(1)),
                }
                CodeEditorReadOnlyBanner
                ThemeLockedColor
                BackgroundColor({Color::srgb(0.32, 0.25, 0.06)})
                BorderColor::all(Color::srgb(0.76, 0.58, 0.12))
                Children [
                    Text({String::from(Icon::Lock.unicode())})
                    CodeEditorReadOnlyBannerIcon
                    ThemeLockedColor
                    TextFont {
                        font: FontSourceTemplate::Handle(icons::LUCIDE_FONT),
                        font_size: FontSize::Px(12.0),
                    }
                    TextColor({Color::srgb(1.0, 0.92, 0.62)})
                    icons::LucideIconGlyph
                    Pickable::IGNORE
                    --
                    Text("Read-only built-in library")
                    CodeEditorReadOnlyBannerText
                    ThemeLockedColor
                    TextLayout::no_wrap()
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({Color::srgb(1.0, 0.92, 0.62)})
                    Pickable::IGNORE
                ]
                --
                // Main Focusable Code Editor Surface (Gutter + Highlighted Text + Overlays + Autocomplete)
                Node {
                    width: percent(100),
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_height: px(0),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Stretch,
                    overflow: Overflow::clip(),
                }
                CodeEditorSurface
                TabIndex(0)
                BackgroundColor({colors::CODE_BG})
                EntityCursor::System(SystemCursorIcon::Text)
                on(on_code_surface_press)
                on(on_code_surface_focused_key)
                Children [
                    // Hidden 20-char monospace + 16-char CJK metric probes for exact subpixel cell width calibration
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(-2000),
                        top: px(-2000),
                    }
                    Pickable::IGNORE
                    Children [
                        Text("01234567890123456789")
                        CodeEditorMetricProbe
                        TextLayout::no_wrap()
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(CODE_FONT_SIZE),
                        }
                        TextColor({Color::NONE})
                        Pickable::IGNORE
                        --
                        Text({String::from(WIDE_METRIC_PROBE_TEXT)})
                        CodeEditorWideMetricProbe
                        TextLayout::no_wrap()
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(CODE_FONT_SIZE),
                        }
                        TextColor({Color::NONE})
                        Pickable::IGNORE
                    ]
                    --
                    // Line Numbers & Diagnostic Marker Gutter
                    Node {
                        width: px(CODE_GUTTER_WIDTH),
                        height: percent(100),
                        flex_shrink: 0.0,
                        border: UiRect::right(px(1)),
                        overflow: Overflow::clip(),
                    }
                    CodeEditorGutterLayer
                    BackgroundColor({colors::CODE_GUTTER_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    Pickable::IGNORE
                    --
                    // Text Viewport (Selection/Underline Overlays + Highlighted Lines + Blinking Caret)
                    Node {
                        flex_grow: 1.0,
                        flex_basis: px(0),
                        min_width: px(0),
                        height: percent(100),
                        overflow: Overflow::clip(),
                    }
                    CodeEditorTextViewport
                    Pickable::IGNORE
                    Children [
                        // Persistent Active Line Highlight Bar (moved in-place, zero despawns!)
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(0),
                            top: px(0),
                            width: percent(100),
                            height: px(CODE_LINE_HEIGHT),
                            display: Display::None,
                        }
                        CodeEditorActiveLineBar
                        BackgroundColor({colors::CODE_ACTIVE_LINE_BG})
                        Pickable::IGNORE
                        --
                        // Layer 0: Dynamic selection rects, diagnostic underlines & IME underline
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(0),
                            top: px(0),
                            width: percent(100),
                            height: percent(100),
                        }
                        CodeEditorOverlayLayer
                        Pickable::IGNORE
                        --
                        // Layer 1: Virtualized syntax-highlighted text lines
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(0),
                            top: px(0),
                            width: percent(100),
                            height: percent(100),
                        }
                        CodeEditorContentLayer
                        Pickable::IGNORE
                        --
                        // Layer 2: Blinking Caret
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(CODE_PAD_X),
                            top: px(CODE_PAD_Y),
                            width: px(2),
                            height: px(CODE_LINE_HEIGHT - 2.0),
                            display: Display::None,
                        }
                        CodeEditorCaretNode
                        BackgroundColor({colors::CODE_CARET})
                        Pickable::IGNORE
                        --
                        // Layer 2b: Horizontal Scrollbar Track & Thumb
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(2),
                            right: px(2),
                            bottom: px(2),
                            height: px(10),
                            display: Display::None,
                        }
                        CodeEditorHScrollbarTrack
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_code_hscroll_press)
                        Children [
                            Node {
                                position_type: PositionType::Absolute,
                                left: px(0),
                                top: px(2),
                                width: px(36),
                                height: px(6),
                                border_radius: BorderRadius::all(px(3)),
                                display: Display::None,
                            }
                            CodeEditorHScrollbarThumb
                            BackgroundColor({Color::srgba(0.55, 0.60, 0.70, 0.38)})
                            Pickable::IGNORE
                        ]
                    ]
                    --
                    // Right Rail: Code Minimap (left) + Vertical Scrollbar (far right)
                    Node {
                        width: px(CODE_MINIMAP_WIDTH + CODE_VSCROLL_RAIL_WIDTH),
                        height: percent(100),
                        flex_shrink: 0.0,
                        display: Display::None,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Stretch,
                        border: UiRect::left(px(1)),
                        overflow: Overflow::clip(),
                    }
                    CodeEditorRightRail
                    BackgroundColor({colors::CODE_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    EntityCursor::System(SystemCursorIcon::Default)
                    on(on_code_right_rail_consume_press)
                    Children [
                        // Interactive Code Minimap column
                        Node {
                            width: px(CODE_MINIMAP_WIDTH),
                            height: percent(100),
                            flex_shrink: 0.0,
                            overflow: Overflow::clip(),
                        }
                        CodeEditorMinimapSurface
                        EntityCursor::System(SystemCursorIcon::Default)
                        on(on_code_minimap_surface_press)
                        Children [
                            Node {
                                position_type: PositionType::Absolute,
                                left: px(0),
                                top: px(0),
                                width: percent(100),
                                height: percent(100),
                            }
                            ImageNode::default()
                            CodeEditorMinimapCanvas
                            ThemeLockedColor
                            Pickable::IGNORE
                            --
                            Node {
                                position_type: PositionType::Absolute,
                                left: px(0),
                                top: px(0),
                                width: percent(100),
                                height: px(40),
                                border: UiRect::vertical(px(1)),
                            }
                            CodeEditorMinimapViewportFrame
                            ThemeLockedColor
                            BackgroundColor({Color::srgba(0.78, 0.84, 0.96, 0.045)})
                            BorderColor::all(Color::srgba(0.78, 0.84, 0.96, 0.10))
                            EntityCursor::System(SystemCursorIcon::Grab)
                            on(on_code_minimap_frame_press)
                            on(on_code_minimap_frame_over)
                            on(on_code_minimap_frame_out)
                        ]
                        --
                        // Vertical Scrollbar Track & Thumb on the far right of the Minimap
                        Node {
                            position_type: PositionType::Absolute,
                            right: px(1),
                            top: px(2),
                            bottom: px(2),
                            width: px(10),
                            display: Display::None,
                        }
                        CodeEditorScrollbarTrack
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_code_vscroll_press)
                        Children [
                            Node {
                                position_type: PositionType::Absolute,
                                left: px(2),
                                top: px(0),
                                width: px(6),
                                height: px(36),
                                border_radius: BorderRadius::all(px(3)),
                                display: Display::None,
                            }
                            CodeEditorScrollbarThumb
                            BackgroundColor({Color::srgba(0.55, 0.60, 0.70, 0.38)})
                            Pickable::IGNORE
                        ]
                    ]
                    --
                    // Layer 3: Floating LSP Autocomplete Popup (absolute inside CodeEditorSurface)
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(CODE_GUTTER_WIDTH + CODE_PAD_X),
                        top: px(CODE_PAD_Y + CODE_LINE_HEIGHT),
                        min_width: px(250),
                        max_width: px(420),
                        max_height: px(240),
                        display: Display::None,
                        flex_direction: FlexDirection::Column,
                        padding: UiRect::all(px(3)),
                        row_gap: px(1),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(5)),
                        overflow: Overflow::clip(),
                    }
                    CodeEditorCompletionPopup
                    ZIndex(60)
                    BackgroundColor({Color::srgba(0.115, 0.122, 0.136, 0.97)})
                    BorderColor::all(colors::ROW_SELECTED_BORDER)
                    --
                    // Layer 4: Floating LSP Hover Popup (signature + extracted documentation)
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(CODE_GUTTER_WIDTH + CODE_PAD_X),
                        top: px(CODE_PAD_Y),
                        min_width: px(180),
                        max_width: px(500),
                        max_height: px(280),
                        display: Display::None,
                        flex_direction: FlexDirection::Column,
                        padding: UiRect::axes(px(10), px(8)),
                        row_gap: px(6),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(6)),
                        overflow: Overflow::clip(),
                    }
                    CodeEditorHoverPopup
                    ZIndex(65)
                    BackgroundColor({colors::PANEL_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    Pickable::IGNORE
                ]
                --
                // Bottom Code Editor Status Strip
                Node {
                    width: percent(100),
                    height: px(22),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    padding: UiRect::horizontal(px(10)),
                    column_gap: px(12),
                    border: UiRect::top(px(1)),
                }
                BackgroundColor({colors::PANEL_HEADER_BG})
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    Text("Select a file from the left explorer")
                    CodeEditorStatusLeft
                    TextLayout::no_wrap()
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({colors::TEXT_MUTED})
                    Pickable::IGNORE
                    --
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(10),
                        flex_shrink: 0.0,
                    }
                    Children [
                        Node {
                            height: px(17),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            padding: UiRect::horizontal(px(6)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(4)),
                        }
                        CodeEditorStatusHintsToggle
                        BackgroundColor({colors::TAB_ACTIVE_BG})
                        BorderColor::all(colors::TAB_ACTIVE_BORDER)
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        Tooltip("Toggle Inlay Hints")
                        on(on_code_status_hints_toggle_press)
                        Children [
                            Text("Hints: On")
                            CodeEditorStatusHintsText
                            TextLayout::no_wrap()
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(10.0),
                            }
                            TextColor({colors::SYN_INLAY_TYPE})
                            Pickable::IGNORE
                        ]
                        --
                        Text("Ln 1, Col 1   Spaces: 4   UTF-8")
                        CodeEditorStatusRight
                        TextLayout::no_wrap()
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(10.5),
                        }
                        TextColor({colors::TEXT_MUTED})
                        Pickable::IGNORE
                    ]
                ]
            ]
            --
            // Right-Click Context Menu Popup for File Explorer & Code Editor
            // Anchor for shared `ui::widgets::context_menu` overlay (window-clamped & `OverlayStack`-managed).
            Node {
                position_type: PositionType::Absolute,
                left: px(0),
                top: px(0),
                display: Display::None,
            }
            FileContextMenuPopup
            Pickable::IGNORE
            --
            // Floating / Modal Go to References Popup Overlay (`DialogShell` + `OverlayStack` Escape priority)
            Node {
                position_type: PositionType::Absolute,
                left: px(0),
                top: px(0),
                width: percent(100),
                height: percent(100),
                display: Display::None,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                padding: UiRect::all(px(24)),
            }
            CodeEditorReferencesBackdrop
            ZIndex(120)
            BackgroundColor({Color::srgba(0.02, 0.03, 0.05, 0.42)})
            on(on_references_backdrop_press)
            on(on_references_dialog_close_requested)
            Children [
                Node {
                    width: px(580),
                    max_width: percent(92),
                    max_height: px(420),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(8)),
                    overflow: Overflow::clip(),
                }
                CodeEditorReferencesPopup
                BackgroundColor({colors::PANEL_BG})
                BorderColor::all(colors::ROW_SELECTED_BORDER)
                on(on_references_card_press)
                Children [
                    // Header: Symbol name + count + Close button
                    Node {
                        width: percent(100),
                        height: px(34),
                        flex_shrink: 0.0,
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        padding: UiRect::horizontal(px(12)),
                        column_gap: px(8),
                        border: UiRect::bottom(px(1)),
                    }
                    CodeEditorReferencesHeader
                    BackgroundColor({colors::PANEL_HEADER_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    Children [
                        Node {
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: px(7),
                        }
                        Pickable::IGNORE
                        Children [
                            @{icons::icon(Icon::Search, 13.0, colors::SYN_FUNCTION)}
                            --
                            Text("References")
                            CodeEditorReferencesTitle
                            TextLayout::no_wrap()
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::BOLD),
                                font_size: FontSize::Px(12.0),
                            }
                            TextColor({colors::TEXT_PRIMARY})
                            Pickable::IGNORE
                        ]
                        --
                        Node {
                            width: px(22),
                            height: px(22),
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::Center,
                            border_radius: BorderRadius::all(px(4)),
                        }
                        CodeEditorReferencesCloseBtn
                        BackgroundColor({Color::NONE})
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_references_close_over)
                        on(on_references_close_out)
                        on(on_references_close_press)
                        Children [
                            @{icons::icon(Icon::X, 13.0, colors::TEXT_MUTED)}
                        ]
                    ]
                    --
                    // Scrollable Reference Rows
                    Node {
                        width: percent(100),
                        flex_grow: 1.0,
                        flex_basis: px(0),
                        min_height: px(0),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        overflow: Overflow::scroll_y(),
                    }
                    CodeEditorReferencesScrollArea
                    ScrollPosition::default()
                    Children [
                        Node {
                            width: percent(100),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            padding: UiRect::all(px(6)),
                            row_gap: px(3),
                        }
                        CodeEditorReferencesList
                    ]
                ]
            ]
        ]
    }
}
