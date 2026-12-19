//! Editor multi-window & headless viewport resolver layered over `hiraku_petals` overlays.

use crate::ui::multi_window::{MultiWindowManager, PanelWindowQuery};
use bevy::{ecs::system::SystemState, prelude::*};

pub use hiraku_petals::controls::overlay::{
    Overlay, OverlayDismissReason, OverlayDismissed, OverlayEntry, OverlayStack,
    OverlayViewportResolver, PetalsOverlaySystems, VIEWPORT_MARGIN, clamp_overlay,
    default_overlay_viewport, dismiss_overlay, escape_overlays, spawn_panel,
};

/// Resolves the active UI target camera and logical viewport size across primary,
/// detached secondary, and headless automation windows.
pub fn overlay_viewport(world: &mut World, anchor: Entity) -> (Option<Entity>, Vec2) {
    let mut node = Some(anchor);
    let mut camera = None;
    while let Some(e) = node {
        camera = world
            .get::<UiTargetCamera>(e)
            .map(|target| target.0)
            .or_else(|| {
                world
                    .get::<ComputedUiTargetCamera>(e)
                    .and_then(ComputedUiTargetCamera::get)
            });
        if camera.is_some() {
            break;
        }
        node = world.get::<ChildOf>(e).map(ChildOf::parent);
    }
    world.init_resource::<MultiWindowManager>();
    let mut state = SystemState::<PanelWindowQuery>::new(world);
    let panels = state.get(world).unwrap();
    if panels.multi.window_for_camera(anchor).is_some() {
        camera = Some(anchor);
    }
    let window = camera
        .and_then(|c| panels.multi.window_for_camera(c))
        .and_then(|w| panels.windows.get(w).ok().map(|(_, win)| win))
        .or_else(|| panels.primary_window());
    let size = window
        .map(Window::size)
        .or_else(|| {
            world
                .get_resource::<crate::automation::HeadlessRenderTarget>()
                .map(|h| h.size.as_vec2())
        })
        .unwrap_or(Vec2::splat(1024.));
    (camera, size)
}
