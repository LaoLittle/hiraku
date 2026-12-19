use bevy::feathers::constants::{fonts, size};
use bevy::feathers::controls::{ButtonVariant, FeathersToolButton};
use bevy::picking::cursor::EntityCursor;
use bevy::prelude::*;
use bevy::text::FontSourceTemplate;
use bevy::window::SystemCursorIcon;
use crate::icons;
use crate::icons::Icon;
use crate::layout::Tooltip;
use crate::theme::colors;
use crate::ui::multi_window::{
    DetachPanelButton, DetachPanelIcon, DetachablePanel, on_toggle_detach_panel_clicked,
};
use super::{MINIMAP_H, MINIMAP_W};
use super::components::{
    ExpandIfsToggleIcon, GraphBreadcrumbBar, GraphContextMenuOverlay, GraphGridSurface,
    GraphGroupLayer, GraphMinimapSurface, GraphViewport, GraphWireLayer, GraphWirePortalLayer,
    GraphWorldLayer, NodeGraphHeader, NodeGraphPanelRoot, ShowCallWiresIcon,
};
use super::minimap::on_minimap_surface_press;
use super::navigation::{
    on_auto_layout_clicked, on_context_menu_backdrop_press, on_fit_graph, on_locate_playing,
    on_new_folder_node, on_new_script_node, on_toggle_call_wires, on_toggle_expand_ifs,
    on_viewport_press, on_zoom_in, on_zoom_out, on_zoom_reset,
};

pub fn node_graph_panel_scene() -> impl Scene {
    bsn! {
        Node {
            width: percent(100),
            height: percent(100),
            min_height: px(0),
            display: Display::Flex,
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::Stretch,
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(6)),
        }
        NodeGraphPanelRoot
        BackgroundColor({colors::PANEL_BG})
        BorderColor::all(colors::PANEL_BORDER)
        Children [
            // Panel header
            Node {
                width: percent(100),
                height: px(30),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                padding: UiRect::horizontal(px(10)),
                column_gap: px(8),
                border: UiRect::bottom(px(1)),
            }
            NodeGraphHeader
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
                    @{icons::icon(Icon::Workflow, 14.0, colors::GRAPH_NODE_SELECTED_BORDER)}
                    --
                    Text("Graph")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: size::MEDIUM_FONT,
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                ]
                --
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(6),
                }
                Pickable::IGNORE
                Children [
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon_colored(Icon::Crosshair, 13.5, colors::PLAY_GREEN)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Locate")
                    on(on_locate_playing)
                    --
                    @FeathersToolButton {
                        @caption: bsn! {
                            @{icons::button_icon_colored(Icon::GitFork, 13.5, colors::TEXT_MUTED)}
                            ExpandIfsToggleIcon
                        },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Expand / Fold Micro If Blocks")
                    on(on_toggle_expand_ifs)
                    --
                    @FeathersToolButton {
                        @caption: bsn! {
                            @{icons::button_icon_colored(Icon::Cable, 13.5, colors::TEXT_MUTED)}
                            ShowCallWiresIcon
                        },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Show / Hide Call Wires")
                    on(on_toggle_call_wires)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::FilePlus, 13.5)} },
                        @variant: ButtonVariant::Normal,
                    }
                    Tooltip("New Script Node")
                    on(on_new_script_node)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::FolderPlus, 13.5)} },
                        @variant: ButtonVariant::Normal,
                    }
                    Tooltip("New Folder Node")
                    on(on_new_folder_node)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::LayoutGrid, 13.5)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Auto-Arrange Graph Layout")
                    on(on_auto_layout_clicked)
                    --
                    @FeathersToolButton {
                        @caption: bsn! {
                            @{icons::button_icon(Icon::ExternalLink, 13.0)}
                            DetachPanelIcon(DetachablePanel::NodeGraph)
                        },
                        @variant: ButtonVariant::Plain,
                    }
                    DetachPanelButton(DetachablePanel::NodeGraph)
                    Tooltip("Pop Out to Separate OS Window")
                    on(on_toggle_detach_panel_clicked)
                ]
            ]
            --
            // Interactive clipped canvas viewport
            Node {
                width: percent(100),
                flex_grow: 1.0,
                flex_basis: px(0),
                min_height: px(0),
                position_type: PositionType::Relative,
                overflow: Overflow::clip(),
            }
            GraphViewport
            BackgroundColor({colors::GRAPH_BG})
            Pickable::default()
            on(on_viewport_press)
            Children [
                // GPU procedural pan/zoom grid surface
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    top: px(0),
                    width: percent(100),
                    height: percent(100),
                }
                GraphGridSurface
                Pickable::IGNORE
                --
                // Non-blocking translucent group backdrop layer (e.g. `while` / `for` loop frames)
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    top: px(0),
                    width: percent(100),
                    height: percent(100),
                }
                GraphGroupLayer
                Pickable::IGNORE
                --
                // Full-viewport wire layer (sits behind or over cards, non-pickable)
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    top: px(0),
                    width: percent(100),
                    height: percent(100),
                }
                GraphWireLayer
                Pickable::IGNORE
                --
                // Transformed graph world holding script & folder cards
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    top: px(0),
                }
                UiTransform::IDENTITY
                GraphWorldLayer
                --
                // Viewport-space overlay holding interactive portal pills for truncated long wires
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    top: px(0),
                    width: percent(100),
                    height: percent(100),
                }
                GraphWirePortalLayer
                Pickable::IGNORE
                --
                // Floating top-center Breadcrumbs bar (shown when drilled into a folder: Home > RouteA)
                Node {
                    position_type: PositionType::Absolute,
                    top: px(10),
                    left: px(10),
                    display: Display::None,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(6),
                    padding: UiRect::axes(px(10), px(4)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(6)),
                }
                BackgroundColor({colors::PANEL_HEADER_BG.with_alpha(0.94)})
                BorderColor::all(colors::PANEL_BORDER)
                GraphBreadcrumbBar
                --
                // Floating bottom-right interactive Minimap (standard node-editor layout)
                Node {
                    position_type: PositionType::Absolute,
                    right: px(10),
                    bottom: px(10),
                    width: px(MINIMAP_W),
                    height: px(MINIMAP_H),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(6)),
                    overflow: Overflow::clip(),
                }
                BackgroundColor({colors::PANEL_BG.with_alpha(0.92)})
                BorderColor::all(colors::PANEL_BORDER)
                GraphMinimapSurface
                Pickable::default()
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_minimap_surface_press)
                --
                // Floating bottom-left zoom / center / fit / layout cluster
                Node {
                    position_type: PositionType::Absolute,
                    left: px(10),
                    bottom: px(10),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(4),
                    padding: UiRect::all(px(4)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(6)),
                }
                BackgroundColor({colors::PANEL_HEADER_BG.with_alpha(0.92)})
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::ZoomIn, 13.5)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Zoom In")
                    on(on_zoom_in)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::RotateCcw, 13.0)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Reset View (1:1)")
                    on(on_zoom_reset)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::ZoomOut, 13.5)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Zoom Out")
                    on(on_zoom_out)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::Maximize, 13.0)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Fit Graph to View")
                    on(on_fit_graph)
                ]
                --
                // Right-click secondary context menu overlay (canvas / script / folder actions)
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    top: px(0),
                    min_width: px(190),
                    display: Display::None,
                    flex_direction: FlexDirection::Column,
                    padding: UiRect::all(px(5)),
                    row_gap: px(2),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(7)),
                }
                ZIndex(80)
                GraphContextMenuOverlay
                BackgroundColor({Color::srgb(0.105, 0.112, 0.128)})
                BorderColor::all(Color::srgb(0.24, 0.26, 0.31))
                Pickable::default()
                on(on_context_menu_backdrop_press)
            ]
        ]
    }
}
