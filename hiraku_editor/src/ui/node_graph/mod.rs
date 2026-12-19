//! Center-bottom panel: Interactive Story Flow Node Graph.
//!
//! Architecture adapts `jackdaw_node_graph`:
//! - Clipped viewport + GPU procedural grid background (`GraphGridMaterial`)
//! - Inner pan/zoom transformed world (`UiTransform`) hosting draggable Script & Folder cards
//! - Full-viewport GPU SDF cubic Bezier wires (`ConnectionMaterial`) updated in `PostUpdate`
//!   after `UiSystems::Layout` for zero-lag endpoint tracking.
//! - Conditional branches render as dashed green wires; direct `goto`/`call` as solid grey wires.

mod components;
mod context_menu;
mod gestures_camera;
mod materials;
mod minimap;
mod navigation;
mod node_card;
mod rebuild;
mod scene;
mod selection;
mod shortcuts;
mod state;
mod wire_bezier;
mod wire_endpoints;

#[cfg(test)]
mod tests;

pub use components::{
    GraphBreadcrumbBar, GraphGridSurface, GraphGroupLayer, GraphMinimapSurface, GraphViewport,
    GraphWireLayer, GraphWirePortalLayer, GraphWorldLayer, NodeGraphHeader, NodeGraphPanelRoot,
};
pub use materials::{ConnectionMaterial, GraphGridMaterial};
pub use scene::node_graph_panel_scene;
pub use state::{GraphCanvasView, WireDragState};

use bevy::prelude::*;
use bevy::ui::UiSystems;
use self::context_menu::rebuild_context_menu_on_change;
use self::gestures_camera::{animate_graph_camera_and_nodes, handle_graph_pan_zoom_and_node_drag};
use self::materials::ensure_grid_material;
use self::minimap::apply_canvas_transform_and_grid;
use self::rebuild::rebuild_graph_ui_on_change;
use self::selection::{animate_playing_node_pulse, sync_graph_selection_and_playing_styles};
use self::shortcuts::handle_graph_shortcuts;
use self::state::{GraphContextMenuState, GraphSyncState};
use self::wire_endpoints::update_wire_endpoints;

pub(super) const MIN_ZOOM: f32 = 0.15;
pub(super) const MAX_ZOOM: f32 = 2.5;
pub(super) const MINIMAP_W: f32 = 188.0;
pub(super) const MINIMAP_H: f32 = 118.0;
pub(super) const MINIMAP_PAD: f32 = 10.0;
pub(super) const MINIMAP_NODE_W: f32 = 236.0;
pub(super) const MINIMAP_NODE_H: f32 = 120.0;
pub(super) const MAX_FOLDER_PREVIEW_SCRIPTS: usize = 6;
pub(super) const MAX_COLLAPSED_BADGES: usize = 6;

pub(super) const MAX_WIRE_OCCLUDERS: usize = 8;

/// Horizontal distance in graph world units from a target node card's outer left border
/// to the center of its multi-input merge/reroute junction dot.
pub(super) const REROUTE_WORLD_OFFSET_X: f32 = 46.0;
pub(super) const REROUTE_DOT_WORLD_SIZE: f32 = 10.0;
pub(super) const REROUTE_DOT_WORLD_BORDER: f32 = 2.0;
pub(super) const REROUTE_DOT_MIN_SCREEN_PX: f32 = 2.6;
pub(super) const REROUTE_DOT_MAX_SCREEN_PX: f32 = 22.0;
pub(super) const INPUT_ANCHOR_BORDER_PX: f32 = 1.5;
pub(super) const HEADER_INPUT_ANCHOR_SIZE_PX: f32 = 9.0;
pub(super) const FOLDER_ROW_INPUT_ANCHOR_SIZE_PX: f32 = 8.0;
pub(super) const CARD_PADDING_PX: f32 = 10.0;
pub(super) const FOLDER_ROW_BORDER_PX: f32 = 1.0;
pub(super) const FOLDER_ROW_PAD_X_PX: f32 = 8.0;

#[inline]
pub(super) fn reroute_dot_visual_diameter_px(zoom: f32) -> f32 {
    (REROUTE_DOT_WORLD_SIZE * zoom.max(MIN_ZOOM))
        .clamp(REROUTE_DOT_MIN_SCREEN_PX, REROUTE_DOT_MAX_SCREEN_PX)
}

#[inline]
pub(super) fn reroute_dot_local_scale(zoom: f32) -> f32 {
    let z = zoom.max(MIN_ZOOM);
    reroute_dot_visual_diameter_px(z) / (REROUTE_DOT_WORLD_SIZE * z)
}

/// World-space X translation from a `GraphInputPortAnchor`'s outer center to its
/// multi-input merge/reroute dot center, placing the dot strictly `REROUTE_WORLD_OFFSET_X`
/// world units to the left of the target card's outer left border across all DPI scale factors.
#[inline]
pub(super) fn reroute_dot_offset_from_anchor_center_x(is_folder_row: bool, card_border_px: f32) -> f32 {
    let anchor_center_in_card = if is_folder_row {
        card_border_px
            + CARD_PADDING_PX
            + FOLDER_ROW_BORDER_PX
            + FOLDER_ROW_PAD_X_PX
            + FOLDER_ROW_INPUT_ANCHOR_SIZE_PX * 0.5
    } else {
        card_border_px + CARD_PADDING_PX + HEADER_INPUT_ANCHOR_SIZE_PX * 0.5
    };
    -REROUTE_WORLD_OFFSET_X - anchor_center_in_card
}

pub struct StoryGraphPlugin;

impl Plugin for StoryGraphPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins((
            UiMaterialPlugin::<ConnectionMaterial>::default(),
            UiMaterialPlugin::<GraphGridMaterial>::default(),
        ))
        .init_resource::<GraphCanvasView>()
        .init_resource::<GraphSyncState>()
        .init_resource::<GraphContextMenuState>()
        .add_systems(
            Update,
            (
                ensure_grid_material,
                rebuild_graph_ui_on_change,
                rebuild_context_menu_on_change,
                sync_graph_selection_and_playing_styles,
                handle_graph_shortcuts,
                handle_graph_pan_zoom_and_node_drag,
                animate_graph_camera_and_nodes,
                apply_canvas_transform_and_grid,
                animate_playing_node_pulse,
            )
                .chain(),
        )
        .add_systems(
            PostUpdate,
            update_wire_endpoints.after(UiSystems::Layout),
        );
    }
}
