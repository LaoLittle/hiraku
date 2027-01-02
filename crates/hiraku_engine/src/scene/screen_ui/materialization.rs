use crate::scene::screen_ui::{
    Button, FitText, NodeImageMode, ScreenLayout, ScreenSpec, ScreenUiButton, ScreenUiButtonText,
    ScreenUiImageButton, ScreenUiNode, ScreenUiScrollable, ScreenUiToggle, TextUnderlineImage,
    UiAnimationPlayer, UiButtonContent, UiFonts, UiReactiveGeometry, UiScrollOrigin, UiStyle,
    VisualBox, default_text_outline, justify_from_align, justify_text_from_align,
    screen_image_node, stretched_image_node, texture_rect,
};
use crate::scene::screen_ui::bindings::ReactiveGeoSlot;
use crate::scene::{
    BarNode, ButtonNode, ContainerNode, RuntimeMenuButton, ScreenImageButtonNode, ScreenNode,
    SpacerNode, TextNode, UiEnabledBinding, UiProgressBinding, UiReactiveEnabledBinding,
    UiReactiveProgressBinding, UiReactiveTextBinding, UiReactiveVisibilityBinding, UiTextBinding,
    UiVisibilityBinding, color_from_rgba, ui_text_font,
};
use crate::ui::{
    Align, Anchor, Axis, ContentFit, GridNode, Justify, Length, ScreenTexture, UiImageContentFit,
    UiTransformState, UiViewport,
};
use bevy::prelude::*;
use super::deferred_image::{PendingImages, mount_texture};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ParentContainerKind {
    #[default]
    Root,
    Box,
    Row,
    Column,
    Grid,
    ScrollVertical,
    ScrollHorizontal,
    ScrollBoth,
    Button,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ParentLayoutContext {
    pub(crate) kind: ParentContainerKind,
    /// Minimum-weight normalization scale (`>= 1.0`) for flex siblings.
    pub(crate) weight_scale: f32,
    /// True once an ancestor has consumed `.safeArea()`.
    pub(crate) safe_area_consumed: bool,
}

impl Default for ParentLayoutContext {
    fn default() -> Self {
        Self {
            kind: ParentContainerKind::Root,
            weight_scale: 1.0,
            safe_area_consumed: false,
        }
    }
}

/// Attached to nodes that consume `UiSafeAreaInsets` into their padding.
/// Nested `.safeArea()` nodes never receive this component (no double-application).
#[derive(Component, Clone, Copy, Debug)]
pub(crate) struct UiSafeAreaTarget {
    /// Authored base padding `[top, right, bottom, left]` in logical px.
    pub(crate) base_padding: [f32; 4],
}

/// Computes the normalization multiplier so the smallest positive sibling weight
/// in a flex container is at least `1.0`, avoiding Taffy fractional-sum shrinkage.
pub(crate) fn compute_weight_scale(children: &[ScreenNode]) -> f32 {
    let mut min_weight: Option<f32> = None;
    for child in children {
        if child.layout().positioned {
            continue;
        }
        let weight = child.layout().weight.or_else(|| match child {
            ScreenNode::Spacer(SpacerNode { size: None, .. }) => Some(1.0),
            _ => None,
        });
        if let Some(w) = weight
            && w.is_finite()
            && w > 0.0
        {
            min_weight = Some(min_weight.map_or(w, |cur| cur.min(w)));
        }
    }
    match min_weight {
        Some(min_w) if min_w < 1.0 => 1.0 / min_w,
        _ => 1.0,
    }
}

pub(crate) fn build_screen_ui_children(
    commands: &mut Commands,
    root: Entity,
    asset_server: &AssetServer,
    mut preview_cache: Option<&mut crate::scene::save_preview::SavePreviewCache>,
    ui_fonts: &UiFonts,
    ui_style: &UiStyle,
    screen: &ScreenSpec,
    image_handles: &mut Vec<Handle<Image>>,
) -> Vec<Entity> {
    let mut top_level = Vec::new();

    if let Some(overlay) = screen.overlay {
        let backdrop = commands
            .spawn((
                ScreenUiNode,
                Pickable::IGNORE,
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0.0),
                    right: px(0.0),
                    top: px(0.0),
                    bottom: px(0.0),
                    ..default()
                },
                BackgroundColor(color_from_rgba(overlay)),
            ))
            .id();
        top_level.push(backdrop);
    }

    let viewport_region = commands
        .spawn((
            ScreenUiNode,
            Pickable::IGNORE,
            Node {
                position_type: PositionType::Absolute,
                left: px(0.0),
                top: px(0.0),
                width: percent(100.0),
                height: percent(100.0),
                display: Display::Flex,
                justify_content: JustifyContent::Start,
                align_items: AlignItems::Start,
                ..default()
            },
        ))
        .id();
    if screen.viewport == UiViewport::Design {
        commands
            .entity(viewport_region)
            .insert(crate::display::DesignViewportRegion);
    }

    let authored_root = spawn_screen_node_in_context(
        commands,
        root,
        asset_server,
        preview_cache.as_mut().map(|c| &mut **c),
        ui_fonts,
        ui_style,
        &screen.root,
        image_handles,
        ParentLayoutContext::default(),
        true,
    );
    commands.entity(viewport_region).add_child(authored_root);
    top_level.push(viewport_region);
    top_level
}

pub(crate) fn screen_root_node() -> Node {
    Node {
        position_type: PositionType::Absolute,
        width: percent(100.0),
        height: percent(100.0),
        left: px(0.0),
        right: px(0.0),
        top: px(0.0),
        bottom: px(0.0),
        display: Display::Flex,
        justify_content: JustifyContent::Start,
        align_items: AlignItems::Start,
        ..default()
    }
}

/// Applies `ScreenLayout` onto a `Node` for standalone callers (such as tests)
/// without parent flex/grid context.
#[cfg(test)]
pub(crate) fn apply_screen_layout(node: &mut Node, layout: &ScreenLayout) {
    *node = build_node_style(
        node.clone(),
        layout,
        ParentLayoutContext::default(),
        false,
        None,
        false,
    );
}

/// Pure, idempotent lowering from `(base_node, ScreenLayout, ParentLayoutContext)`
/// to Bevy `Node`. Used both at initial spawn and on every reactive layout update.
pub(crate) fn build_node_style(
    mut node: Node,
    layout: &ScreenLayout,
    ctx: ParentLayoutContext,
    is_authored_root: bool,
    scroll_viewport: Option<Axis>,
    is_placement_inner: bool,
) -> Node {
    node.box_sizing = BoxSizing::BorderBox;

    // 1. Authored root fills the viewport region on any omitted axis, while
    // strictly honoring explicit `.fit` (`Some(Length::Fit)`).
    if is_authored_root && !is_placement_inner {
        if layout.width.is_none() {
            node.width = Val::Percent(100.0);
        }
        if layout.height.is_none() {
            node.height = Val::Percent(100.0);
        }
    }

    // 2. Explicit sizing & bounds (ignored on Placement's inner visual, which
    // inherits Placement's dimensions).
    if !is_placement_inner {
        if let Some(w) = layout.width {
            node.width = w.to_val();
        }
        if let Some(h) = layout.height {
            node.height = h.to_val();
        }
        if let Some(mw) = layout.min_width {
            node.min_width = mw.to_val();
        }
        if let Some(mh) = layout.min_height {
            node.min_height = mh.to_val();
        }
        if let Some(xw) = layout.max_width {
            node.max_width = xw.to_val();
        }
        if let Some(xh) = layout.max_height {
            node.max_height = xh.to_val();
        }
        if let Some(ar) = layout.aspect_ratio {
            node.aspect_ratio = Some(ar);
        }
    }

    // 3. Padding (except scroll viewports, which apply padding on their inner Content container).
    if scroll_viewport.is_none() && layout.padding != [0.0; 4] {
        node.padding = layout.padding_ui_rect();
    }
    if let Some(bw) = layout.border_width {
        node.border = UiRect::all(px(bw.max(0.0)));
    }
    if let Some(r) = layout.radius {
        node.border_radius = BorderRadius::all(px(r.max(0.0)));
    }

    // 4. Overflow merging: `.clip()` never overwrites a scroll container's scroll axis.
    if let Some(axis) = scroll_viewport {
        node.overflow = match axis {
            Axis::Vertical => Overflow {
                x: OverflowAxis::Clip,
                y: OverflowAxis::Scroll,
            },
            Axis::Horizontal => Overflow {
                x: OverflowAxis::Scroll,
                y: OverflowAxis::Clip,
            },
            Axis::Both => Overflow::scroll(),
        };
    } else if layout.clip {
        node.overflow = Overflow::clip();
    }

    // 5. Positioning & parent-container child rules (on outer entity only).
    if !is_placement_inner {
        if layout.positioned {
            node.position_type = PositionType::Absolute;
            node.left = layout.position_x.unwrap_or(Length::Px(0.0)).to_val();
            node.top = layout.position_y.unwrap_or(Length::Px(0.0)).to_val();
            node.right = Val::Auto;
            node.bottom = Val::Auto;
        } else {
            match ctx.kind {
                ParentContainerKind::Box => {
                    node.grid_column = GridPlacement::start(1);
                    node.grid_row = GridPlacement::start(1);
                    if let Some(anchor) = layout.place {
                        node.justify_self = anchor.to_justify_self();
                        node.align_self = anchor.to_align_self();
                    }
                }
                ParentContainerKind::Grid => {
                    if let Some(anchor) = layout.place {
                        node.justify_self = anchor.to_justify_self();
                        node.align_self = anchor.to_align_self();
                    }
                }
                ParentContainerKind::Row => {
                    if let Some(align_self) = layout.align_self {
                        node.align_self = align_self.to_align_self();
                    }
                    if let Some(w) = layout.weight {
                        if layout.width.is_none() {
                            node.width = Val::Auto;
                        }
                        node.flex_grow = w * ctx.weight_scale;
                        node.flex_shrink = 1.0;
                        node.flex_basis = Val::Px(0.0);
                        if layout.min_width.is_none() {
                            node.min_width = Val::Px(0.0);
                        }
                    }
                }
                ParentContainerKind::Column => {
                    if let Some(align_self) = layout.align_self {
                        node.align_self = align_self.to_align_self();
                    }
                    if let Some(w) = layout.weight {
                        if layout.height.is_none() {
                            node.height = Val::Auto;
                        }
                        node.flex_grow = w * ctx.weight_scale;
                        node.flex_shrink = 1.0;
                        node.flex_basis = Val::Px(0.0);
                        if layout.min_height.is_none() {
                            node.min_height = Val::Px(0.0);
                        }
                    }
                }
                ParentContainerKind::ScrollVertical
                | ParentContainerKind::ScrollHorizontal
                | ParentContainerKind::ScrollBoth => {
                    if let Some(align_self) = layout.align_self {
                        node.align_self = align_self.to_align_self();
                    }
                    node.flex_shrink = 0.0;
                }
                ParentContainerKind::Root | ParentContainerKind::Button => {}
            }
        }
    }

    // 6. Keyframe timeline initial rect override (projected quad/rect artwork).
    if !is_placement_inner && let Some(frame) = layout.keyframes.first() {
        let (origin, u, v) = match *frame {
            crate::ui::UiKeyframe::Rect(_, x, y, w, h, _) => (
                Vec2::new(x as f32, y as f32),
                Vec2::new(w as f32, 0.0),
                Vec2::new(0.0, h as f32),
            ),
            crate::ui::UiKeyframe::Quad(_, x, y, ux, uy, vx, vy, _)
            | crate::ui::UiKeyframe::QuadStepAlpha(_, x, y, ux, uy, vx, vy, _) => (
                Vec2::new(x as f32, y as f32),
                Vec2::new(ux as f32, uy as f32),
                Vec2::new(vx as f32, vy as f32),
            ),
        };
        let (bounds, _, _) = crate::render::ui_quad::projection(origin, u, v);
        node.position_type = PositionType::Absolute;
        node.flex_shrink = 0.0;
        node.left = px(bounds.min.x);
        node.top = px(bounds.min.y);
        node.right = Val::Auto;
        node.bottom = Val::Auto;
        node.width = px(bounds.width());
        node.height = px(bounds.height());
    }

    node
}

/// Builds the outer Placement `Node` for a non-`TopLeft` anchored positioned node.
pub(crate) fn build_placement_node(
    base_node: &Node,
    layout: &ScreenLayout,
    is_authored_root: bool,
) -> Node {
    let mut node = Node {
        display: Display::Flex,
        box_sizing: BoxSizing::BorderBox,
        position_type: PositionType::Absolute,
        left: layout.position_x.unwrap_or(Length::Px(0.0)).to_val(),
        top: layout.position_y.unwrap_or(Length::Px(0.0)).to_val(),
        width: base_node.width,
        height: base_node.height,
        min_width: base_node.min_width,
        min_height: base_node.min_height,
        max_width: base_node.max_width,
        max_height: base_node.max_height,
        aspect_ratio: base_node.aspect_ratio,
        ..default()
    };
    if is_authored_root {
        if layout.width.is_none() {
            node.width = Val::Percent(100.0);
        }
        if layout.height.is_none() {
            node.height = Val::Percent(100.0);
        }
    }
    if let Some(w) = layout.width {
        node.width = w.to_val();
    }
    if let Some(h) = layout.height {
        node.height = h.to_val();
    }
    if let Some(mw) = layout.min_width {
        node.min_width = mw.to_val();
    }
    if let Some(mh) = layout.min_height {
        node.min_height = mh.to_val();
    }
    if let Some(xw) = layout.max_width {
        node.max_width = xw.to_val();
    }
    if let Some(xh) = layout.max_height {
        node.max_height = xh.to_val();
    }
    if let Some(ar) = layout.aspect_ratio {
        node.aspect_ratio = Some(ar);
    }
    node
}

/// Wraps a visual entity in a Placement entity when `position_anchor != TopLeft`
/// so percentage anchor translation (`Val2::percent(-ax*100, -ay*100)`) never
/// conflicts with pixel offsets, hover offsets, or animations on `UiTransformState`.
#[allow(clippy::too_many_arguments)]
fn finalize_entity_with_placement(
    commands: &mut Commands,
    visual_entity: Entity,
    base_node: Node,
    layout: &ScreenLayout,
    ctx: ParentLayoutContext,
    is_authored_root: bool,
    scroll_viewport: Option<Axis>,
) -> Entity {
    finalize_entity_with_placement_targets(
        commands,
        visual_entity,
        base_node,
        layout,
        ctx,
        is_authored_root,
        scroll_viewport,
        None,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn finalize_entity_with_placement_and_leaf(
    commands: &mut Commands,
    visual_entity: Entity,
    base_node: Node,
    layout: &ScreenLayout,
    ctx: ParentLayoutContext,
    is_authored_root: bool,
    scroll_viewport: Option<Axis>,
    text_leaf: Option<Entity>,
) -> Entity {
    finalize_entity_with_placement_targets(
        commands,
        visual_entity,
        base_node,
        layout,
        ctx,
        is_authored_root,
        scroll_viewport,
        text_leaf,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn finalize_entity_with_placement_targets(
    commands: &mut Commands,
    visual_entity: Entity,
    base_node: Node,
    layout: &ScreenLayout,
    ctx: ParentLayoutContext,
    is_authored_root: bool,
    scroll_viewport: Option<Axis>,
    text_leaf: Option<Entity>,
    button_normal_group: Option<Entity>,
) -> Entity {
    let split = layout.needs_placement_split();
    if split {
        let placement_node = build_placement_node(&base_node, layout, is_authored_root);
        let (ax, ay) = layout.position_anchor.factors();
        let placement_entity = commands
            .spawn((
                ScreenUiNode,
                Pickable::IGNORE,
                placement_node.clone(),
                UiTransform {
                    translation: Val2::percent(-ax * 100.0, -ay * 100.0),
                    ..default()
                },
            ))
            .id();
        if let Some(z) = layout.z_index {
            commands.entity(placement_entity).insert(ZIndex(z));
        }
        apply_layout_visibility(commands, placement_entity, layout);
        attach_reactive_geometry(
            commands,
            placement_entity,
            base_node,
            layout,
            ctx,
            is_authored_root,
            scroll_viewport,
            Some(visual_entity),
            text_leaf,
            button_normal_group,
        );
        commands.entity(placement_entity).add_child(visual_entity);
        apply_live_layout_bindings_inner(commands, visual_entity, layout, false, false);
        placement_entity
    } else {
        if let Some(z) = layout.z_index {
            commands.entity(visual_entity).insert(ZIndex(z));
        }
        attach_reactive_geometry(
            commands,
            visual_entity,
            base_node,
            layout,
            ctx,
            is_authored_root,
            scroll_viewport,
            None,
            text_leaf,
            button_normal_group,
        );
        apply_live_layout_bindings_inner(commands, visual_entity, layout, true, false);
        visual_entity
    }
}

pub(crate) fn text_leaf_node(
    layout: &ScreenLayout,
    ctx: ParentLayoutContext,
    is_authored_root: bool,
) -> Node {
    let in_row = ctx.kind == ParentContainerKind::Row && !layout.positioned;
    let in_scroll_v = ctx.kind == ParentContainerKind::ScrollVertical && !layout.positioned;
    // Only set `width: 100%` and `min_width: 0` on the inner text leaf when the outer wrapper
    // itself resolves to a definite width. In Bevy 0.20's `measurement::resolve_axis`,
    // `width: Auto` + `min_width: Px(0.0)` resolves `effective = preferred.or(min) = Some(0.0)`,
    // collapsing `TextMeasure` to 0px wide! When `max_width` is set on an `Auto`-width wrapper,
    // keep `width: Auto`, `min_width: Auto`, `max_width: 100%`, and `flex_shrink: 1.0` so short
    // text keeps its intrinsic width while long text shrinks and wraps at the wrapper's `max_width`.
    let definite_wrapper_width = layout.width.is_some_and(|w| w != Length::Fit)
        || (is_authored_root && layout.width.is_none())
        || (in_row && layout.weight.is_some())
        || (in_scroll_v && layout.width.is_none());
    let shrink_to_wrap = definite_wrapper_width || layout.max_width.is_some();
    if layout.text_fit {
        Node {
            position_type: PositionType::Absolute,
            left: px(0.0),
            width: percent(100.0),
            height: percent(100.0),
            min_width: px(0.0),
            flex_shrink: 1.0,
            ..default()
        }
    } else {
        Node {
            width: if definite_wrapper_width {
                percent(100.0)
            } else {
                Val::Auto
            },
            min_width: if definite_wrapper_width {
                px(0.0)
            } else {
                Val::Auto
            },
            max_width: if !definite_wrapper_width && layout.max_width.is_some() {
                percent(100.0)
            } else {
                Val::Auto
            },
            flex_shrink: if shrink_to_wrap { 1.0 } else { 0.0 },
            ..default()
        }
    }
}

fn spawn_background_image_layer(
    commands: &mut Commands,
    container: Entity,
    asset_server: &AssetServer,
    preview_cache: Option<&mut crate::scene::save_preview::SavePreviewCache>,
    texture: &ScreenTexture,
    image_handles: &mut Vec<Handle<Image>>,
) {
    let image = crate::scene::save_preview::load_image(asset_server, preview_cache, &texture.path);
    image_handles.push(image.clone());
    let bg = commands
        .spawn((
            ScreenUiNode,
            Pickable::IGNORE,
            stretched_image_node(image, texture.rect),
            Node {
                position_type: PositionType::Absolute,
                left: px(0.0),
                right: px(0.0),
                top: px(0.0),
                bottom: px(0.0),
                ..default()
            },
        ))
        .id();
    commands.entity(container).add_child(bg);
}

pub(crate) fn screen_text_font(ui_fonts: &UiFonts, size: f32, layout: &ScreenLayout) -> TextFont {
    let font = ui_text_font(ui_fonts, size);
    let font = match &layout.font_family {
        Some(family) => crate::fonts::with_family_fallback(font, family),
        None => font,
    };
    crate::fonts::with_explicit_weight_variation(font)
}

pub(crate) fn screen_text_initial(source: &str, layout: &ScreenLayout) -> String {
    if layout.text_reveal.is_some() || layout.reactive_text_reveal.is_some() {
        return String::new();
    }
    hiraku_text::parse(source)
        .ok()
        .filter(|document| {
            document.ruby.is_empty()
                && document.layout_breaks.is_empty()
                && document
                    .styles
                    .iter()
                    .all(|style| *style == hiraku_text::TextStyle::default())
        })
        .map_or_else(String::new, |document| document.text)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) fn spawn_screen_node_entity(
    commands: &mut Commands,
    root: Entity,
    asset_server: &AssetServer,
    preview_cache: Option<&mut crate::scene::save_preview::SavePreviewCache>,
    ui_fonts: &UiFonts,
    ui_style: &UiStyle,
    node: &ScreenNode,
    image_handles: &mut Vec<Handle<Image>>,
) -> Entity {
    spawn_screen_node_in_context(
        commands,
        root,
        asset_server,
        preview_cache,
        ui_fonts,
        ui_style,
        node,
        image_handles,
        ParentLayoutContext::default(),
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_screen_node_in_context(
    commands: &mut Commands,
    root: Entity,
    asset_server: &AssetServer,
    mut preview_cache: Option<&mut crate::scene::save_preview::SavePreviewCache>,
    ui_fonts: &UiFonts,
    ui_style: &UiStyle,
    node: &ScreenNode,
    image_handles: &mut Vec<Handle<Image>>,
    ctx: ParentLayoutContext,
    is_authored_root: bool,
) -> Entity {
    match node {
        ScreenNode::Input(input) => {
            // P1-3: Route inputs through common parent-aware layout and placement
            // finalization so row `.weight`/grid placement work, anchored `.position`
            // is never double-applied, and reactive rebuilds preserve widget defaults.
            let base = crate::scene::widgets::input_base_node(input);
            let split = input.layout.needs_placement_split();
            let mut visual_node = build_node_style(
                base.clone(),
                &input.layout,
                ctx,
                is_authored_root,
                None,
                split,
            );
            if split {
                let placement = build_placement_node(&base, &input.layout, is_authored_root);
                visual_node.width = if placement.width != Val::Auto {
                    percent(100.0)
                } else {
                    Val::Auto
                };
                visual_node.height = if placement.height != Val::Auto {
                    percent(100.0)
                } else {
                    Val::Auto
                };
            }
            let visual = crate::scene::widgets::spawn_input(
                commands,
                root,
                input,
                visual_node,
                ui_fonts,
                asset_server,
                preview_cache,
                image_handles,
            );
            finalize_entity_with_placement(
                commands,
                visual,
                base,
                &input.layout,
                ctx,
                is_authored_root,
                None,
            )
        }
        ScreenNode::Box(ContainerNode { layout, children }) => {
            let base = Node {
                display: Display::Grid,
                grid_template_columns: vec![GridTrack::auto()],
                grid_template_rows: vec![GridTrack::auto()],
                justify_items: layout
                    .content_align
                    .unwrap_or(Anchor::TopLeft)
                    .to_justify_items(),
                align_items: layout
                    .content_align
                    .unwrap_or(Anchor::TopLeft)
                    .to_align_items(),
                ..default()
            };
            let split = layout.needs_placement_split();
            let mut visual_node = build_node_style(
                base.clone(),
                layout,
                ctx,
                is_authored_root,
                None,
                split,
            );
            if split {
                let placement = build_placement_node(&base, layout, is_authored_root);
                visual_node.width = if placement.width != Val::Auto {
                    percent(100.0)
                } else {
                    Val::Auto
                };
                visual_node.height = if placement.height != Val::Auto {
                    percent(100.0)
                } else {
                    Val::Auto
                };
            }
            let container = commands
                .spawn((
                    ScreenUiNode,
                    Pickable::IGNORE,
                    visual_node,
                    BackgroundColor(layout.surface.map(color_from_rgba).unwrap_or(Color::NONE)),
                    BorderColor::all(
                        layout
                            .border_color
                            .map(color_from_rgba)
                            .unwrap_or(Color::NONE),
                    ),
                ))
                .id();
            let consumes_safe_area = layout.safe_area && !ctx.safe_area_consumed;
            if consumes_safe_area {
                commands.entity(container).insert(UiSafeAreaTarget {
                    base_padding: layout.padding,
                });
            }
            if let Some(tex) = &layout.background_texture {
                spawn_background_image_layer(
                    commands,
                    container,
                    asset_server,
                    preview_cache.as_mut().map(|c| &mut **c),
                    tex,
                    image_handles,
                );
            }
            let child_ctx = ParentLayoutContext {
                kind: ParentContainerKind::Box,
                weight_scale: 1.0,
                safe_area_consumed: ctx.safe_area_consumed || consumes_safe_area,
            };
            let child_entities: Vec<_> = children
                .iter()
                .map(|child| {
                    spawn_screen_node_in_context(
                        commands,
                        root,
                        asset_server,
                        preview_cache.as_mut().map(|c| &mut **c),
                        ui_fonts,
                        ui_style,
                        child,
                        image_handles,
                        child_ctx,
                        false,
                    )
                })
                .collect();
            commands.entity(container).add_children(&child_entities);
            finalize_entity_with_placement(
                commands,
                container,
                base,
                layout,
                ctx,
                is_authored_root,
                None,
            )
        }
        ScreenNode::Grid(GridNode {
            columns,
            layout,
            children,
        }) => {
            let base = Node {
                display: Display::Grid,
                width: percent(100.0),
                grid_template_columns: vec![RepeatedGridTrack::flex((*columns).max(1), 1.0)],
                row_gap: px(layout.gap),
                column_gap: px(layout.gap),
                justify_items: layout
                    .content_align
                    .unwrap_or(Anchor::TopLeft)
                    .to_justify_items(),
                align_items: layout
                    .content_align
                    .unwrap_or(Anchor::TopLeft)
                    .to_align_items(),
                ..default()
            };
            let split = layout.needs_placement_split();
            let mut visual_node = build_node_style(
                base.clone(),
                layout,
                ctx,
                is_authored_root,
                None,
                split,
            );
            if split {
                let placement = build_placement_node(&base, layout, is_authored_root);
                visual_node.width = if placement.width != Val::Auto {
                    percent(100.0)
                } else {
                    Val::Auto
                };
                visual_node.height = if placement.height != Val::Auto {
                    percent(100.0)
                } else {
                    Val::Auto
                };
            }
            let container = commands
                .spawn((
                    ScreenUiNode,
                    Pickable::IGNORE,
                    visual_node,
                    BackgroundColor(layout.surface.map(color_from_rgba).unwrap_or(Color::NONE)),
                    BorderColor::all(
                        layout
                            .border_color
                            .map(color_from_rgba)
                            .unwrap_or(Color::NONE),
                    ),
                ))
                .id();
            let consumes_safe_area = layout.safe_area && !ctx.safe_area_consumed;
            if consumes_safe_area {
                commands.entity(container).insert(UiSafeAreaTarget {
                    base_padding: layout.padding,
                });
            }
            if let Some(tex) = &layout.background_texture {
                spawn_background_image_layer(
                    commands,
                    container,
                    asset_server,
                    preview_cache.as_mut().map(|c| &mut **c),
                    tex,
                    image_handles,
                );
            }
            let child_ctx = ParentLayoutContext {
                kind: ParentContainerKind::Grid,
                weight_scale: 1.0,
                safe_area_consumed: ctx.safe_area_consumed || consumes_safe_area,
            };
            let child_entities: Vec<_> = children
                .iter()
                .map(|child| {
                    spawn_screen_node_in_context(
                        commands,
                        root,
                        asset_server,
                        preview_cache.as_mut().map(|c| &mut **c),
                        ui_fonts,
                        ui_style,
                        child,
                        image_handles,
                        child_ctx,
                        false,
                    )
                })
                .collect();
            commands.entity(container).add_children(&child_entities);
            finalize_entity_with_placement(
                commands,
                container,
                base,
                layout,
                ctx,
                is_authored_root,
                None,
            )
        }
        ScreenNode::Row(ContainerNode { layout, children }) => {
            let base = Node {
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                column_gap: px(layout.gap),
                justify_content: layout
                    .justify
                    .unwrap_or(Justify::Start)
                    .to_justify_content(),
                align_items: layout.align.unwrap_or(Align::Start).to_align_items(),
                ..default()
            };
            let split = layout.needs_placement_split();
            let mut visual_node = build_node_style(
                base.clone(),
                layout,
                ctx,
                is_authored_root,
                None,
                split,
            );
            if split {
                let placement = build_placement_node(&base, layout, is_authored_root);
                visual_node.width = if placement.width != Val::Auto {
                    percent(100.0)
                } else {
                    Val::Auto
                };
                visual_node.height = if placement.height != Val::Auto {
                    percent(100.0)
                } else {
                    Val::Auto
                };
            }
            let container = commands
                .spawn((
                    ScreenUiNode,
                    Pickable::IGNORE,
                    visual_node,
                    BackgroundColor(layout.surface.map(color_from_rgba).unwrap_or(Color::NONE)),
                    BorderColor::all(
                        layout
                            .border_color
                            .map(color_from_rgba)
                            .unwrap_or(Color::NONE),
                    ),
                ))
                .id();
            let consumes_safe_area = layout.safe_area && !ctx.safe_area_consumed;
            if consumes_safe_area {
                commands.entity(container).insert(UiSafeAreaTarget {
                    base_padding: layout.padding,
                });
            }
            if let Some(tex) = &layout.background_texture {
                spawn_background_image_layer(
                    commands,
                    container,
                    asset_server,
                    preview_cache.as_mut().map(|c| &mut **c),
                    tex,
                    image_handles,
                );
            }
            let child_ctx = ParentLayoutContext {
                kind: ParentContainerKind::Row,
                weight_scale: compute_weight_scale(children),
                safe_area_consumed: ctx.safe_area_consumed || consumes_safe_area,
            };
            let child_entities: Vec<_> = children
                .iter()
                .map(|child| {
                    spawn_screen_node_in_context(
                        commands,
                        root,
                        asset_server,
                        preview_cache.as_mut().map(|c| &mut **c),
                        ui_fonts,
                        ui_style,
                        child,
                        image_handles,
                        child_ctx,
                        false,
                    )
                })
                .collect();
            commands.entity(container).add_children(&child_entities);
            finalize_entity_with_placement(
                commands,
                container,
                base,
                layout,
                ctx,
                is_authored_root,
                None,
            )
        }
        ScreenNode::Column(ContainerNode { layout, children }) => {
            let base = Node {
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(layout.gap),
                justify_content: layout
                    .justify
                    .unwrap_or(Justify::Start)
                    .to_justify_content(),
                align_items: layout.align.unwrap_or(Align::Start).to_align_items(),
                ..default()
            };
            let split = layout.needs_placement_split();
            let mut visual_node = build_node_style(
                base.clone(),
                layout,
                ctx,
                is_authored_root,
                None,
                split,
            );
            if split {
                let placement = build_placement_node(&base, layout, is_authored_root);
                visual_node.width = if placement.width != Val::Auto {
                    percent(100.0)
                } else {
                    Val::Auto
                };
                visual_node.height = if placement.height != Val::Auto {
                    percent(100.0)
                } else {
                    Val::Auto
                };
            }
            let container = commands
                .spawn((
                    ScreenUiNode,
                    Pickable::IGNORE,
                    visual_node,
                    BackgroundColor(layout.surface.map(color_from_rgba).unwrap_or(Color::NONE)),
                    BorderColor::all(
                        layout
                            .border_color
                            .map(color_from_rgba)
                            .unwrap_or(Color::NONE),
                    ),
                ))
                .id();
            let consumes_safe_area = layout.safe_area && !ctx.safe_area_consumed;
            if consumes_safe_area {
                commands.entity(container).insert(UiSafeAreaTarget {
                    base_padding: layout.padding,
                });
            }
            if let Some(tex) = &layout.background_texture {
                spawn_background_image_layer(
                    commands,
                    container,
                    asset_server,
                    preview_cache.as_mut().map(|c| &mut **c),
                    tex,
                    image_handles,
                );
            }
            let child_ctx = ParentLayoutContext {
                kind: ParentContainerKind::Column,
                weight_scale: compute_weight_scale(children),
                safe_area_consumed: ctx.safe_area_consumed || consumes_safe_area,
            };
            let child_entities: Vec<_> = children
                .iter()
                .map(|child| {
                    spawn_screen_node_in_context(
                        commands,
                        root,
                        asset_server,
                        preview_cache.as_mut().map(|c| &mut **c),
                        ui_fonts,
                        ui_style,
                        child,
                        image_handles,
                        child_ctx,
                        false,
                    )
                })
                .collect();
            commands.entity(container).add_children(&child_entities);
            finalize_entity_with_placement(
                commands,
                container,
                base,
                layout,
                ctx,
                is_authored_root,
                None,
            )
        }
        ScreenNode::Scrollable(scrollable) => {
            let axis = scrollable.axis;
            let base = match axis {
                Axis::Vertical => Node {
                    display: Display::Flex,
                    width: percent(100.0),
                    flex_direction: FlexDirection::Column,
                    overflow: Overflow {
                        x: OverflowAxis::Clip,
                        y: OverflowAxis::Scroll,
                    },
                    ..default()
                },
                Axis::Horizontal => Node {
                    display: Display::Flex,
                    height: percent(100.0),
                    flex_direction: FlexDirection::Row,
                    overflow: Overflow {
                        x: OverflowAxis::Scroll,
                        y: OverflowAxis::Clip,
                    },
                    ..default()
                },
                Axis::Both => Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    overflow: Overflow::scroll(),
                    ..default()
                },
            };
            let split = scrollable.layout.needs_placement_split();
            let mut viewport_node = build_node_style(
                base.clone(),
                &scrollable.layout,
                ctx,
                is_authored_root,
                Some(axis),
                split,
            );
            if split {
                let placement = build_placement_node(&base, &scrollable.layout, is_authored_root);
                viewport_node.width = if placement.width != Val::Auto {
                    percent(100.0)
                } else {
                    Val::Auto
                };
                viewport_node.height = if placement.height != Val::Auto {
                    percent(100.0)
                } else {
                    Val::Auto
                };
            }
            let viewport = commands
                .spawn((
                    ScreenUiNode,
                    ScreenUiScrollable {
                        speed: scrollable.speed,
                        axis,
                        drag_scroll: scrollable.drag_scroll,
                    },
                    crate::ui::InitialScrollAnchor {
                        anchor: scrollable.default_scroll_anchor,
                        axis,
                    },
                    ScrollPosition::default(),
                    viewport_node,
                    BackgroundColor(
                        scrollable
                            .layout
                            .surface
                            .map(color_from_rgba)
                            .unwrap_or(Color::NONE),
                    ),
                    BorderColor::all(
                        scrollable
                            .layout
                            .border_color
                            .map(color_from_rgba)
                            .unwrap_or(Color::NONE),
                    ),
                ))
                .id();
            if let Some(origin) = scrollable.origin {
                commands.entity(viewport).insert(UiScrollOrigin(origin));
            }
            if let Some(tex) = &scrollable.layout.background_texture {
                spawn_background_image_layer(
                    commands,
                    viewport,
                    asset_server,
                    preview_cache.as_mut().map(|c| &mut **c),
                    tex,
                    image_handles,
                );
            }

            // Inner Content container (P1-1 two-layer lowering):
            // Cross axis = 100%, scroll axis = Auto, flex_shrink = 0.0 (both axes Auto for Axis::Both).
            let content_node = match axis {
                Axis::Vertical => Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    width: percent(100.0),
                    height: Val::Auto,
                    flex_shrink: 0.0,
                    padding: scrollable.layout.padding_ui_rect(),
                    row_gap: px(scrollable.layout.gap),
                    align_items: scrollable
                        .layout
                        .align
                        .unwrap_or(Align::Start)
                        .to_align_items(),
                    justify_content: scrollable
                        .layout
                        .justify
                        .unwrap_or(Justify::Start)
                        .to_justify_content(),
                    ..default()
                },
                Axis::Horizontal => Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    width: Val::Auto,
                    height: percent(100.0),
                    flex_shrink: 0.0,
                    padding: scrollable.layout.padding_ui_rect(),
                    column_gap: px(scrollable.layout.gap),
                    align_items: scrollable
                        .layout
                        .align
                        .unwrap_or(Align::Start)
                        .to_align_items(),
                    justify_content: scrollable
                        .layout
                        .justify
                        .unwrap_or(Justify::Start)
                        .to_justify_content(),
                    ..default()
                },
                Axis::Both => Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    width: Val::Auto,
                    height: Val::Auto,
                    flex_shrink: 0.0,
                    padding: scrollable.layout.padding_ui_rect(),
                    row_gap: px(scrollable.layout.gap),
                    align_items: scrollable
                        .layout
                        .align
                        .unwrap_or(Align::Start)
                        .to_align_items(),
                    justify_content: scrollable
                        .layout
                        .justify
                        .unwrap_or(Justify::Start)
                        .to_justify_content(),
                    ..default()
                },
            };
            let content = commands
                .spawn((ScreenUiNode, Pickable::IGNORE, content_node))
                .id();
            let consumes_safe_area = scrollable.layout.safe_area && !ctx.safe_area_consumed;
            if consumes_safe_area {
                commands.entity(content).insert(UiSafeAreaTarget {
                    base_padding: scrollable.layout.padding,
                });
            }
            let child_ctx = ParentLayoutContext {
                kind: match axis {
                    Axis::Vertical => ParentContainerKind::ScrollVertical,
                    Axis::Horizontal => ParentContainerKind::ScrollHorizontal,
                    Axis::Both => ParentContainerKind::ScrollBoth,
                },
                weight_scale: 1.0,
                safe_area_consumed: ctx.safe_area_consumed || consumes_safe_area,
            };
            let children: Vec<_> = scrollable
                .children
                .iter()
                .map(|child| {
                    spawn_screen_node_in_context(
                        commands,
                        root,
                        asset_server,
                        preview_cache.as_mut().map(|c| &mut **c),
                        ui_fonts,
                        ui_style,
                        child,
                        image_handles,
                        child_ctx,
                        false,
                    )
                })
                .collect();
            commands.entity(content).add_children(&children);
            commands.entity(viewport).add_child(content);
            finalize_entity_with_placement(
                commands,
                viewport,
                base,
                &scrollable.layout,
                ctx,
                is_authored_root,
                Some(axis),
            )
        }
        ScreenNode::Text(TextNode {
            text,
            binding,
            reactive_text,
            size,
            color,
            align,
            layout,
        }) => {
            let in_scroll_v = ctx.kind == ParentContainerKind::ScrollVertical && !layout.positioned;
            let base = Node {
                display: Display::Flex,
                width: if in_scroll_v {
                    percent(100.0)
                } else {
                    Val::Auto
                },
                flex_shrink: 0.0,
                ..default()
            };
            let split = layout.needs_placement_split();
            let mut wrapper_node = build_node_style(
                base.clone(),
                layout,
                ctx,
                is_authored_root,
                None,
                split,
            );
            if split {
                let placement = build_placement_node(&base, layout, is_authored_root);
                wrapper_node.width = if placement.width != Val::Auto {
                    percent(100.0)
                } else {
                    Val::Auto
                };
                wrapper_node.height = if placement.height != Val::Auto {
                    percent(100.0)
                } else {
                    Val::Auto
                };
            }
            let wrapper = commands
                .spawn((
                    ScreenUiNode,
                    Pickable::IGNORE,
                    wrapper_node.clone(),
                    BackgroundColor(layout.surface.map(color_from_rgba).unwrap_or(Color::NONE)),
                    BorderColor::all(
                        layout
                            .border_color
                            .map(color_from_rgba)
                            .unwrap_or(Color::NONE),
                    ),
                ))
                .id();
            if let Some(tex) = &layout.background_texture {
                spawn_background_image_layer(
                    commands,
                    wrapper,
                    asset_server,
                    preview_cache.as_mut().map(|c| &mut **c),
                    tex,
                    image_handles,
                );
            }
            let leaf_node = text_leaf_node(layout, ctx, is_authored_root);
            let entity = commands
                .spawn((
                    ScreenUiNode,
                    Pickable::IGNORE,
                    leaf_node,
                    Text::new(screen_text_initial(text, layout)),
                    screen_text_font(ui_fonts, *size, layout),
                    layout
                        .line_height
                        .map(bevy::text::LineHeight::Px)
                        .unwrap_or_default(),
                    TextLayout::new(
                        justify_text_from_align(align.unwrap_or(0.0)),
                        if layout.text_fit {
                            LineBreak::NoWrap
                        } else {
                            LineBreak::WordOrCharacter
                        },
                    ),
                    TextColor(color.map(color_from_rgba).unwrap_or(ui_style.line_color)),
                    if layout.text_shadow == Some(false) {
                        TextShadow {
                            offset: Vec2::ZERO,
                            color: Color::NONE,
                        }
                    } else {
                        default_text_outline()
                    },
                ))
                .id();
            commands.entity(entity).insert((
                crate::scene::rich_text::RichTextSource::new(text.clone(), layout),
                crate::scene::rich_text::RichGlyphs::default(),
            ));
            if layout.text_fit {
                commands.entity(entity).insert((
                    FitText {
                        maximum: *size,
                        align: align.unwrap_or(0.0).clamp(0.0, 1.0),
                        ..default()
                    },
                    Visibility::Hidden,
                ));
            }
            if let Some(template) = binding {
                commands.entity(entity).insert(UiTextBinding {
                    template: template.clone(),
                    rendered_revision: u64::MAX,
                });
            }
            if let Some(expression) = reactive_text {
                commands.entity(entity).insert(UiReactiveTextBinding {
                    expression: expression.clone(),
                    rendered_revision: u64::MAX,
                });
            }
            commands.entity(wrapper).add_child(entity);
            if let Some(underline) = &layout.text_underline {
                let image = crate::scene::save_preview::load_image(
                    asset_server,
                    preview_cache,
                    &underline.texture.path,
                );
                image_handles.push(image.clone());
                let mut artwork = screen_image_node(image, underline.texture.rect, layout);
                artwork.image_mode = NodeImageMode::Stretch;
                let line = commands
                    .spawn((
                        ScreenUiNode,
                        TextUnderlineImage,
                        Pickable::IGNORE,
                        artwork,
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(0.0),
                            top: px(underline.offset),
                            width: px(0.0),
                            height: px(underline.height),
                            ..default()
                        },
                    ))
                    .id();
                commands.entity(entity).add_child(line);
            }
            finalize_entity_with_placement_and_leaf(
                commands,
                wrapper,
                base,
                layout,
                ctx,
                is_authored_root,
                None,
                Some(entity),
            )
        }
        ScreenNode::Button(ButtonNode {
            hovered_when_disabled,
            children,
            hovered_content,
            pressed_content,
            text,
            value,
            on_click,
            enabled,
            enabled_binding,
            reactive_enabled,
            size,
            color,
            hovered_color,
            pressed_color,
            insensitive_color,
            background,
            border,
            hovered_background,
            pressed_background,
            background_texture,
            hovered_background_texture,
            hover_scale,
            press_scale,
            align,
            padding_x,
            padding_y,
            border_width,
            radius,
            layout,
        }) => {
            let callback = on_click.clone();
            let normal_texture = background_texture.as_ref().map(|texture| {
                crate::scene::save_preview::load_image(
                    asset_server,
                    preview_cache.as_mut().map(|c| &mut **c),
                    &texture.path,
                )
            });
            let hovered_texture = hovered_background_texture.as_ref().map(|texture| {
                crate::scene::save_preview::load_image(
                    asset_server,
                    preview_cache.as_mut().map(|c| &mut **c),
                    &texture.path,
                )
            });
            image_handles.extend(normal_texture.iter().cloned());
            image_handles.extend(hovered_texture.iter().cloned());
            let normal_background = background.map(color_from_rgba).unwrap_or(Color::NONE);
            let hovered_background = hovered_background
                .map(color_from_rgba)
                .unwrap_or(normal_background);
            let pressed_background = pressed_background
                .map(color_from_rgba)
                .unwrap_or(hovered_background);
            let insensitive_background = normal_background;
            let normal_text_color = color
                .map(color_from_rgba)
                .unwrap_or(ui_style.choice_text_color);
            let hovered_text_color = hovered_color
                .map(color_from_rgba)
                .unwrap_or(normal_text_color);
            let pressed_text_color = pressed_color
                .map(color_from_rgba)
                .unwrap_or(hovered_text_color);
            let insensitive_text_color = insensitive_color
                .map(color_from_rgba)
                .unwrap_or(normal_text_color.with_alpha(0.45));

            // P1-2: Unified `.fit x .fit` transparent interaction box unless styled.
            let base = Node {
                display: Display::Flex,
                width: Val::Auto,
                height: Val::Auto,
                border: UiRect::all(px(border_width.unwrap_or(0.0).max(0.0))),
                padding: if layout.padding != [0.0; 4] {
                    layout.padding_ui_rect()
                } else {
                    UiRect::axes(
                        px(padding_x.unwrap_or(0.0).max(0.0)),
                        px(padding_y.unwrap_or(0.0).max(0.0)),
                    )
                },
                justify_content: justify_from_align(align.unwrap_or(0.5)),
                align_items: AlignItems::Center,
                border_radius: BorderRadius::all(px(radius.unwrap_or(0.0).max(0.0))),
                ..default()
            };
            let split = layout.needs_placement_split();
            let mut button_node = build_node_style(
                base.clone(),
                layout,
                ctx,
                is_authored_root,
                None,
                split,
            );
            if split {
                let placement = build_placement_node(&base, layout, is_authored_root);
                button_node.width = if placement.width != Val::Auto {
                    percent(100.0)
                } else {
                    Val::Auto
                };
                button_node.height = if placement.height != Val::Auto {
                    percent(100.0)
                } else {
                    Val::Auto
                };
            }
            let overlay_justify = button_node.justify_content;
            let overlay_align = button_node.align_items;
            let overlay_padding = button_node.padding;
            let normal_parent_width = if button_node.width != Val::Auto {
                percent(100.0)
            } else {
                Val::Auto
            };
            let normal_parent_height = if button_node.height != Val::Auto {
                percent(100.0)
            } else {
                Val::Auto
            };
            let initial_background = if *enabled {
                normal_background
            } else {
                insensitive_background
            };
            let initial_text_color = if *enabled {
                normal_text_color
            } else {
                insensitive_text_color
            };
            let text_entity = children.is_empty().then(|| {
                let entity = commands
                    .spawn((
                        ScreenUiNode,
                        ScreenUiButtonText,
                        Pickable::IGNORE,
                        Text::new(screen_text_initial(text, layout)),
                        screen_text_font(ui_fonts, *size, layout),
                        layout
                            .line_height
                            .map(bevy::text::LineHeight::Px)
                            .unwrap_or_default(),
                        TextColor(initial_text_color),
                        TextLayout {
                            justify: justify_text_from_align(align.unwrap_or(0.5)),
                            ..default()
                        },
                        if layout.text_shadow == Some(false) {
                            TextShadow {
                                offset: Vec2::ZERO,
                                color: Color::NONE,
                            }
                        } else {
                            default_text_outline()
                        },
                    ))
                    .id();
                commands.entity(entity).insert((
                    crate::scene::rich_text::RichTextSource::new(text.clone(), layout),
                    crate::scene::rich_text::RichGlyphs::default(),
                ));
                entity
            });
            let button = commands
                .spawn((
                    ScreenUiNode,
                    Button,
                    button_node,
                    BackgroundColor(initial_background),
                    BorderColor::all(border.map(color_from_rgba).unwrap_or(Color::NONE)),
                ))
                .id();
            if let Some(image) = normal_texture.clone() {
                commands.entity(button).insert(stretched_image_node(
                    image,
                    background_texture.as_ref().and_then(|texture| texture.rect),
                ));
            } else if let Some(tex) = &layout.background_texture {
                spawn_background_image_layer(
                    commands,
                    button,
                    asset_server,
                    preview_cache.as_mut().map(|c| &mut **c),
                    tex,
                    image_handles,
                );
            }
            commands.entity(button).insert(ScreenUiButton {
                hovered_when_disabled: *hovered_when_disabled,
                root,
                value: value.clone(),
                enabled: *enabled,
                text_entity,
                normal_background,
                hovered_background,
                pressed_background,
                insensitive_background,
                normal_text_color,
                hovered_text_color,
                pressed_text_color,
                insensitive_text_color,
                hover_scale: *hover_scale,
                press_scale: *press_scale,
                normal_texture: normal_texture.clone(),
                normal_atlas: None,
                normal_rect: background_texture
                    .as_ref()
                    .and_then(|texture| texture.rect)
                    .map(texture_rect),
                hovered_texture,
                hovered_atlas: None,
                hovered_rect: hovered_background_texture
                    .as_ref()
                    .and_then(|texture| texture.rect)
                    .map(texture_rect),
            });
            if let Some(signal) = enabled_binding {
                commands.entity(button).insert(UiEnabledBinding {
                    signal: signal.clone(),
                    rendered_revision: u64::MAX,
                });
            }
            if let Some(expression) = reactive_enabled {
                commands.entity(button).insert(UiReactiveEnabledBinding {
                    expression: expression.clone(),
                    rendered_revision: u64::MAX,
                });
            }
            if let Some(callback) = callback {
                commands.entity(button).insert(RuntimeMenuButton {
                    callback,
                    screen_root: Some(root),
                });
            }
            let has_states = hovered_content.is_some() || pressed_content.is_some();
            let normal_parent = if has_states {
                let group = commands
                    .spawn((
                        ScreenUiNode,
                        Pickable::IGNORE,
                        Node {
                            display: Display::Flex,
                            width: normal_parent_width,
                            height: normal_parent_height,
                            justify_content: overlay_justify,
                            align_items: overlay_align,
                            ..default()
                        },
                        Visibility::Inherited,
                    ))
                    .id();
                commands.entity(button).add_child(group);
                group
            } else {
                button
            };
            if let Some(text_entity) = text_entity {
                commands.entity(normal_parent).add_child(text_entity);
            }
            let child_ctx = ParentLayoutContext {
                kind: ParentContainerKind::Button,
                weight_scale: 1.0,
                safe_area_consumed: ctx.safe_area_consumed,
            };
            for child in children {
                let child = spawn_screen_node_in_context(
                    commands,
                    root,
                    asset_server,
                    preview_cache.as_mut().map(|c| &mut **c),
                    ui_fonts,
                    ui_style,
                    child,
                    image_handles,
                    child_ctx,
                    false,
                );
                commands.entity(normal_parent).add_child(child);
            }
            if has_states {
                // P1-7 & R2-P2-3: Alternate button state layers are layout-independent
                // absolute overlays toggled via `Visibility`, inset by the button's
                // padding so every state layer shares the exact content-box geometry
                // of `normal_parent` while normal content alone owns intrinsic sizing.
                let mut states = [None, None];
                for (index, content) in [hovered_content, pressed_content].into_iter().enumerate() {
                    if let Some(content) = content.as_deref() {
                        let group = commands
                            .spawn((
                                ScreenUiNode,
                                Pickable::IGNORE,
                                Node {
                                    position_type: PositionType::Absolute,
                                    left: overlay_padding.left,
                                    right: overlay_padding.right,
                                    top: overlay_padding.top,
                                    bottom: overlay_padding.bottom,
                                    display: Display::Flex,
                                    justify_content: overlay_justify,
                                    align_items: overlay_align,
                                    ..default()
                                },
                                Visibility::Hidden,
                            ))
                            .id();
                        let child = spawn_screen_node_in_context(
                            commands,
                            root,
                            asset_server,
                            preview_cache.as_mut().map(|c| &mut **c),
                            ui_fonts,
                            ui_style,
                            content,
                            image_handles,
                            child_ctx,
                            false,
                        );
                        commands.entity(group).add_child(child);
                        commands.entity(button).add_child(group);
                        states[index] = Some(group);
                    }
                }
                commands.entity(button).insert(UiButtonContent {
                    normal: normal_parent,
                    hovered: states[0],
                    pressed: states[1],
                });
            }
            finalize_entity_with_placement_targets(
                commands,
                button,
                base,
                layout,
                ctx,
                is_authored_root,
                None,
                None,
                has_states.then_some(normal_parent),
            )
        }
        ScreenNode::Image(crate::scene::ScreenImageNode {
            texture,
            placeholder,
            layout,
        }) => {
            let (image, rect, pending) = mount_texture(
                asset_server,
                preview_cache.as_mut().map(|c| &mut **c),
                texture,
                placeholder.as_ref(),
                image_handles,
            );
            let base = Node::default();
            let split = layout.needs_placement_split();
            let mut visual_node = build_node_style(
                base.clone(),
                layout,
                ctx,
                is_authored_root,
                None,
                split,
            );
            if split {
                let placement = build_placement_node(&base, layout, is_authored_root);
                visual_node.width = if placement.width != Val::Auto {
                    percent(100.0)
                } else {
                    Val::Auto
                };
                visual_node.height = if placement.height != Val::Auto {
                    percent(100.0)
                } else {
                    Val::Auto
                };
            }
            let mut artwork = screen_image_node(image, rect, layout);
            artwork.flip_x = layout.flip_x;
            let entity = commands
                .spawn((ScreenUiNode, Pickable::IGNORE, artwork, visual_node))
                .id();
            if matches!(
                layout.content_fit,
                ContentFit::Cover | ContentFit::Stretch | ContentFit::None
            ) {
                commands.entity(entity).insert(UiImageContentFit {
                    fit: layout.content_fit,
                    source_rect: rect.map(texture_rect),
                    base_padding: layout.padding,
                    measured_size: None,
                });
            }
            if pending.is_some() {
                commands
                    .entity(entity)
                    .insert(PendingImages([pending, None, None]));
            }
            if let Some(track) = &layout.track {
                crate::scene::ui_tracks::mount(
                    commands,
                    asset_server,
                    placeholder.is_none().then_some(root),
                    entity,
                    track,
                    layout.repeat_keyframes,
                );
            }
            if let Some(shader) = &layout.shader {
                let handle: Handle<Shader> = asset_server.load(shader.path.clone());
                if placeholder.is_none() {
                    let dependency = handle.clone();
                    commands.queue(move |world: &mut World| {
                        if let Ok(mut root) = world.get_entity_mut(root) {
                            if let Some(mut deps) =
                                root.get_mut::<crate::render::ui_quad::UiShaderAssets>()
                            {
                                if !deps.0.iter().any(|h| h.id() == dependency.id()) {
                                    deps.0.push(dependency);
                                }
                            } else {
                                root.insert(crate::render::ui_quad::UiShaderAssets(vec![
                                    dependency,
                                ]));
                            }
                        }
                    });
                }
                let textures: Vec<_> = shader
                    .textures
                    .iter()
                    .map(|path| {
                        crate::scene::save_preview::load_image(
                            asset_server,
                            preview_cache.as_mut().map(|c| &mut **c),
                            path,
                        )
                    })
                    .collect();
                if placeholder.is_none() {
                    image_handles.extend(textures.iter().cloned());
                }
                commands
                    .entity(entity)
                    .insert(crate::render::ui_quad::UiShaderSource {
                        shader: handle,
                        textures,
                        keys: shader.keys.clone(),
                        blend: shader.blend,
                        alpha_blend: shader.alpha_blend,
                        custom_uniform: shader
                            .custom_uniform
                            .clone()
                            .map(crate::EffectUniform::from_bytes),
                    });
            }
            finalize_entity_with_placement(
                commands,
                entity,
                base,
                layout,
                ctx,
                is_authored_root,
                None,
            )
        }
        ScreenNode::ImageButton(ScreenImageButtonNode {
            placeholders,
            pressed_texture,
            pressed_layout: _,
            texture,
            hovered_texture,
            hovered_layout: _,
            hover_scale,
            press_scale,
            value,
            on_click,
            enabled,
            enabled_binding,
            reactive_enabled,
            hovered_when_disabled,
            layout,
        }) => {
            let callback = on_click.clone();
            let mut targets = [None, None, None];
            let mut mount = |index: usize, texture: &crate::ui::ScreenTexture| {
                let placeholder = placeholders
                    .as_ref()
                    .and_then(|states| states[index].as_ref());
                let (handle, rect, target) = mount_texture(
                    asset_server,
                    preview_cache.as_mut().map(|c| &mut **c),
                    texture,
                    placeholder,
                    image_handles,
                );
                targets[index] = target;
                (handle, rect)
            };
            let (image, rect) = mount(0, texture);
            let (hovered_image, hovered_rect) =
                hovered_texture.as_ref().map(|t| mount(1, t)).unzip();
            let (pressed_image, pressed_rect) =
                pressed_texture.as_ref().map(|t| mount(2, t)).unzip();
            let base = Node::default();
            let split = layout.needs_placement_split();
            let mut node = build_node_style(
                base.clone(),
                layout,
                ctx,
                is_authored_root,
                None,
                split,
            );
            if split {
                let placement = build_placement_node(&base, layout, is_authored_root);
                node.width = if placement.width != Val::Auto {
                    percent(100.0)
                } else {
                    Val::Auto
                };
                node.height = if placement.height != Val::Auto {
                    percent(100.0)
                } else {
                    Val::Auto
                };
            }
            let normal_node = node.clone();
            let normal_rect = rect.map(texture_rect);
            let mut artwork = screen_image_node(image.clone(), rect, layout);
            artwork.flip_x = layout.flip_x;
            let entity = commands
                .spawn((
                    ScreenUiNode,
                    Button,
                    BackgroundColor(Color::NONE),
                    artwork,
                    node,
                    ScreenUiImageButton {
                        pressed_texture: pressed_image,
                        pressed_rect: pressed_rect.flatten().map(texture_rect),
                        root,
                        value: value.clone(),
                        enabled: *enabled,
                        hovered_when_disabled: *hovered_when_disabled,
                        normal_rect,
                        normal_texture: image,
                        normal_atlas: None,
                        hovered_rect: hovered_rect.flatten().map(texture_rect),
                        hovered_texture: hovered_image,
                        hovered_atlas: None,
                        normal_node,
                        hover_scale: *hover_scale,
                        press_scale: *press_scale,
                    },
                ))
                .id();
            if matches!(
                layout.content_fit,
                ContentFit::Cover | ContentFit::Stretch | ContentFit::None
            ) {
                commands.entity(entity).insert(UiImageContentFit {
                    fit: layout.content_fit,
                    source_rect: normal_rect,
                    base_padding: layout.padding,
                    measured_size: None,
                });
            }
            if targets.iter().any(Option::is_some) {
                commands.entity(entity).insert(PendingImages(targets));
            }
            if let Some(callback) = callback {
                commands.entity(entity).insert(RuntimeMenuButton {
                    callback,
                    screen_root: Some(root),
                });
            }
            if let Some(signal) = enabled_binding {
                commands.entity(entity).insert(UiEnabledBinding {
                    signal: signal.clone(),
                    rendered_revision: u64::MAX,
                });
            }
            if let Some(expression) = reactive_enabled {
                commands.entity(entity).insert(UiReactiveEnabledBinding {
                    expression: expression.clone(),
                    rendered_revision: u64::MAX,
                });
            }
            finalize_entity_with_placement(
                commands,
                entity,
                base,
                layout,
                ctx,
                is_authored_root,
                None,
            )
        }
        ScreenNode::Bar(BarNode {
            value,
            binding,
            reactive_value,
            min,
            max,
            width,
            height,
            background,
            fill,
            border,
            layout,
        }) => {
            let span = (*max - *min).max(f32::EPSILON);
            let progress = ((*value - *min) / span).clamp(0.0, 1.0);
            let base = Node {
                width: px(*width),
                height: px(*height),
                border: UiRect::all(px(layout.border_width.unwrap_or(1.0).max(0.0))),
                align_items: AlignItems::Stretch,
                ..default()
            };
            let split = layout.needs_placement_split();
            let mut bar_node = build_node_style(
                base.clone(),
                layout,
                ctx,
                is_authored_root,
                None,
                split,
            );
            if split {
                let placement = build_placement_node(&base, layout, is_authored_root);
                bar_node.width = if placement.width != Val::Auto {
                    percent(100.0)
                } else {
                    Val::Auto
                };
                bar_node.height = if placement.height != Val::Auto {
                    percent(100.0)
                } else {
                    Val::Auto
                };
            }
            let bar = commands
                .spawn((
                    ScreenUiNode,
                    Pickable::IGNORE,
                    bar_node,
                    BackgroundColor(
                        layout
                            .surface
                            .or(*background)
                            .map(color_from_rgba)
                            .unwrap_or(Color::BLACK.with_alpha(0.28)),
                    ),
                    BorderColor::all(
                        layout
                            .border_color
                            .or(*border)
                            .map(color_from_rgba)
                            .unwrap_or(ui_style.choice_button_border),
                    ),
                ))
                .id();
            let fill = commands
                .spawn((
                    ScreenUiNode,
                    Pickable::IGNORE,
                    Node {
                        width: percent(progress * 100.0),
                        height: percent(100.0),
                        ..default()
                    },
                    BackgroundColor(
                        fill.map(color_from_rgba)
                            .unwrap_or(ui_style.choice_button_pressed),
                    ),
                ))
                .id();
            commands.entity(bar).add_child(fill);
            if let Some(signal) = binding {
                commands.entity(fill).insert(UiProgressBinding {
                    signal: signal.clone(),
                    min: *min,
                    max: *max,
                    rendered_revision: u64::MAX,
                });
            }
            if let Some(expression) = reactive_value {
                commands.entity(fill).insert(UiReactiveProgressBinding {
                    expression: expression.clone(),
                    min: *min,
                    max: *max,
                    rendered_revision: u64::MAX,
                });
            }
            finalize_entity_with_placement(
                commands,
                bar,
                base,
                layout,
                ctx,
                is_authored_root,
                None,
            )
        }
        ScreenNode::Toggle(toggle) => {
            let (unchecked_image, unchecked_rect, pending_off) = mount_texture(
                asset_server,
                preview_cache.as_mut().map(|c| &mut **c),
                &toggle.unchecked.texture,
                toggle.unchecked.placeholder.as_ref(),
                image_handles,
            );
            let (checked_image, checked_rect, pending_on) = mount_texture(
                asset_server,
                preview_cache,
                &toggle.checked.texture,
                toggle.checked.placeholder.as_ref(),
                image_handles,
            );
            let base = Node::default();
            let split = toggle.unchecked.layout.needs_placement_split();
            let unchecked_node = build_node_style(
                base.clone(),
                &toggle.unchecked.layout,
                ctx,
                is_authored_root,
                None,
                split,
            );
            let checked_node = build_node_style(
                base.clone(),
                &toggle.checked.layout,
                ctx,
                is_authored_root,
                None,
                split,
            );
            let unchecked_atlas: Option<TextureAtlas> = None;
            let checked_atlas: Option<TextureAtlas> = None;
            let unchecked_rect = unchecked_rect.map(texture_rect);
            let checked_rect = checked_rect.map(texture_rect);
            let (initial_image, initial_atlas, initial_rect) = if toggle.value {
                (checked_image.clone(), checked_atlas.clone(), checked_rect)
            } else {
                (
                    unchecked_image.clone(),
                    unchecked_atlas.clone(),
                    unchecked_rect,
                )
            };
            let initial_node = if toggle.value {
                checked_node.clone()
            } else {
                unchecked_node.clone()
            };
            let mut image_node = ImageNode::new(initial_image).with_mode(NodeImageMode::Stretch);
            image_node.visual_box = VisualBox::BorderBox;
            image_node.texture_atlas = initial_atlas;
            image_node.rect = initial_rect;
            let entity = commands
                .spawn((
                    ScreenUiNode,
                    Button,
                    BackgroundColor(Color::NONE),
                    image_node,
                    initial_node,
                    ScreenUiToggle {
                        checked: toggle.value,
                        unchecked_node,
                        checked_node,
                        unchecked_texture: unchecked_image,
                        unchecked_atlas,
                        unchecked_rect,
                        checked_texture: checked_image,
                        checked_atlas,
                        checked_rect,
                    },
                ))
                .id();
            if pending_off.is_some() || pending_on.is_some() {
                commands
                    .entity(entity)
                    .insert(PendingImages([pending_off, pending_on, None]));
            }
            crate::scene::ui_hover::changes::attach_toggle_visuals(
                commands,
                entity,
                &toggle.visual_hover,
            );
            commands
                .entity(entity)
                .insert(crate::scene::widgets::ToggleCallback {
                    root,
                    enabled: toggle.enabled,
                    enabled_binding: toggle.reactive_enabled.clone(),
                    callback: toggle.on_change.clone(),
                    binding: toggle.reactive_value.clone(),
                    revision: u64::MAX,
                    story_revision: None,
                    had_local_state: false,
                });
            if !toggle.enabled {
                commands
                    .entity(entity)
                    .insert(bevy::ui::InteractionDisabled);
            }
            finalize_entity_with_placement(
                commands,
                entity,
                base,
                &toggle.unchecked.layout,
                ctx,
                is_authored_root,
                None,
            )
        }
        ScreenNode::Spacer(SpacerNode { size, layout }) => {
            let base = match size {
                None => Node {
                    flex_grow: 1.0 * ctx.weight_scale,
                    flex_shrink: 1.0,
                    flex_basis: Val::Px(0.0),
                    min_width: if ctx.kind == ParentContainerKind::Row {
                        px(0.0)
                    } else {
                        Val::Auto
                    },
                    min_height: if ctx.kind == ParentContainerKind::Column {
                        px(0.0)
                    } else {
                        Val::Auto
                    },
                    ..default()
                },
                Some(px_size) => match ctx.kind {
                    ParentContainerKind::Row | ParentContainerKind::ScrollHorizontal => Node {
                        width: px(*px_size),
                        flex_shrink: 0.0,
                        ..default()
                    },
                    _ => Node {
                        height: px(*px_size),
                        flex_shrink: 0.0,
                        ..default()
                    },
                },
            };
            let split = layout.needs_placement_split();
            let node = build_node_style(base.clone(), layout, ctx, is_authored_root, None, split);
            let entity = commands.spawn((ScreenUiNode, Pickable::IGNORE, node)).id();
            finalize_entity_with_placement(
                commands,
                entity,
                base,
                layout,
                ctx,
                is_authored_root,
                None,
            )
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn attach_reactive_geometry(
    commands: &mut Commands,
    entity: Entity,
    base_node: Node,
    layout: &ScreenLayout,
    parent_ctx: ParentLayoutContext,
    is_authored_root: bool,
    scroll_viewport: Option<Axis>,
    placement_visual: Option<Entity>,
    text_leaf: Option<Entity>,
    button_normal_group: Option<Entity>,
) {
    let slots = [
        (ReactiveGeoSlot::Width, layout.reactive_width.as_deref()),
        (ReactiveGeoSlot::Height, layout.reactive_height.as_deref()),
        (
            ReactiveGeoSlot::PositionX,
            layout.reactive_position_x.as_deref(),
        ),
        (
            ReactiveGeoSlot::PositionY,
            layout.reactive_position_y.as_deref(),
        ),
    ]
    .into_iter()
    .filter_map(|(slot, property)| {
        property
            .filter(|property| !property.dependencies.is_empty())
            .map(|property| (slot, property.clone(), u64::MAX))
    })
    .collect::<Vec<_>>();
    if !slots.is_empty() {
        commands.entity(entity).insert(UiReactiveGeometry {
            base_node,
            layout: layout.clone(),
            parent_ctx,
            is_authored_root,
            scroll_viewport,
            placement_visual,
            text_leaf,
            button_normal_group,
            slots,
        });
    }
}

pub(crate) fn apply_layout_visibility(
    commands: &mut Commands,
    entity: Entity,
    layout: &ScreenLayout,
) {
    commands.entity(entity).insert(if layout.hidden {
        Visibility::Hidden
    } else {
        Visibility::Inherited
    });
    if let Some(signal) = &layout.visible_binding {
        commands.entity(entity).insert(UiVisibilityBinding {
            signal: signal.clone(),
            rendered_revision: u64::MAX,
        });
    }
    if let Some(expression) = &layout.reactive_visibility {
        commands.entity(entity).insert(UiReactiveVisibilityBinding {
            expression: expression.clone(),
            rendered_revision: u64::MAX,
        });
    }
}

pub(crate) fn apply_live_layout_bindings_inner(
    commands: &mut Commands,
    entity: Entity,
    layout: &ScreenLayout,
    visibility: bool,
    attach_geometry: bool,
) {
    if attach_geometry {
        attach_reactive_geometry(
            commands,
            entity,
            Node::default(),
            layout,
            ParentLayoutContext::default(),
            false,
            None,
            None,
            None,
            None,
        );
    }
    if let Some(handler) = layout.on_hover_change.as_deref() {
        commands.entity(entity).insert(handler.clone());
    }
    if let Some(callback) = layout.on_pressed_change.as_deref() {
        commands
            .entity(entity)
            .insert(crate::scene::ui_timers::UiPressCallback(callback.clone()));
    }
    if let Some(factor) = layout.hover_brightness {
        commands
            .entity(entity)
            .insert(crate::scene::ui_visuals::HoverBrightness(factor));
    }
    let mut transform_state = UiTransformState {
        authored_offset: Vec2::from_array(layout.offset),
        authored_rotation: layout.rotation,
        ..default()
    };
    if layout.hover_offset.is_some() {
        let motion = crate::scene::ui_hover::HoverMotion::new(layout);
        transform_state.hover_offset = motion.initial_offset();
        commands.entity(entity).insert(motion);
    } else if let Some(timeline) = &layout.phase_animation {
        commands.entity(entity).insert(UiAnimationPlayer {
            spec: timeline.spec,
            elapsed: 0.0,
            phases: Some(timeline.phases.clone()),
            continuous_rotation: timeline.continuous_rotation,
        });
    } else if let Some(spec) = layout.animation {
        commands.entity(entity).insert(UiAnimationPlayer {
            spec,
            elapsed: 0.0,
            phases: None,
            continuous_rotation: false,
        });
    }
    commands
        .entity(entity)
        .insert((transform_state, transform_state.compose()));

    if visibility {
        apply_layout_visibility(commands, entity, layout);
    }
    if !layout.keyframes.is_empty() {
        commands.entity(entity).insert((
            crate::scene::ui_keyframes::UiKeyframes::new(&layout.keyframes, layout.repeat_keyframes),
            crate::scene::ui_keyframes::Opacity(0.0),
        ));
    } else {
        if let Some(alpha) = layout.opacity {
            commands
                .entity(entity)
                .insert(crate::scene::ui_keyframes::Opacity(alpha));
        }
        if let Some(expression) = &layout.reactive_opacity {
            commands.entity(entity).insert((
                crate::scene::ui_keyframes::Opacity(layout.opacity.unwrap_or(1.0)),
                crate::ui::UiReactiveOpacityBinding {
                    expression: expression.clone(),
                    rendered_revision: u64::MAX,
                },
            ));
        }
    }
}

/// Preloads and collects every blocking `Handle<Image>` and `Handle<Shader>` referenced by
/// `screen` without spawning ECS entities, matching `build_screen_ui_children`'s exact
/// blocking-asset policy (placeholder-backed textures remain non-blocking).
pub(crate) fn collect_blocking_screen_assets(
    asset_server: &AssetServer,
    mut preview_cache: Option<&mut crate::scene::save_preview::SavePreviewCache>,
    screen: &ScreenSpec,
) -> (Vec<Handle<Image>>, Vec<Handle<Shader>>) {
    let mut images = Vec::new();
    let mut shaders = Vec::new();
    collect_blocking_node_assets(
        asset_server,
        preview_cache.as_mut().map(|c| &mut **c),
        &screen.root,
        &mut images,
        &mut shaders,
    );
    (images, shaders)
}

fn collect_blocking_node_assets(
    asset_server: &AssetServer,
    mut preview_cache: Option<&mut crate::scene::save_preview::SavePreviewCache>,
    node: &ScreenNode,
    images: &mut Vec<Handle<Image>>,
    shaders: &mut Vec<Handle<Shader>>,
) {
    let mut push_image = |path: &str| {
        images.push(crate::scene::save_preview::load_image(
            asset_server,
            preview_cache.as_mut().map(|c| &mut **c),
            path,
        ));
    };
    match node {
        ScreenNode::Input(input) => {
            if let Some((track, fill_texture, thumb)) = &input.slider_skin {
                if let Some(track) = track {
                    push_image(&track.path);
                }
                if matches!(input.kind, crate::ui::InputKind::Slider { .. })
                    && let Some(fill) = fill_texture
                {
                    push_image(&fill.path);
                }
                push_image(&thumb.path);
            }
        }
        ScreenNode::Box(ContainerNode { layout, children })
        | ScreenNode::Row(ContainerNode { layout, children })
        | ScreenNode::Column(ContainerNode { layout, children }) => {
            if let Some(tex) = &layout.background_texture {
                push_image(&tex.path);
            }
            drop(push_image);
            for child in children {
                collect_blocking_node_assets(
                    asset_server,
                    preview_cache.as_mut().map(|c| &mut **c),
                    child,
                    images,
                    shaders,
                );
            }
        }
        ScreenNode::Grid(GridNode {
            layout, children, ..
        }) => {
            if let Some(tex) = &layout.background_texture {
                push_image(&tex.path);
            }
            drop(push_image);
            for child in children {
                collect_blocking_node_assets(
                    asset_server,
                    preview_cache.as_mut().map(|c| &mut **c),
                    child,
                    images,
                    shaders,
                );
            }
        }
        ScreenNode::Scrollable(scrollable) => {
            if let Some(tex) = &scrollable.layout.background_texture {
                push_image(&tex.path);
            }
            drop(push_image);
            for child in &scrollable.children {
                collect_blocking_node_assets(
                    asset_server,
                    preview_cache.as_mut().map(|c| &mut **c),
                    child,
                    images,
                    shaders,
                );
            }
        }
        ScreenNode::Text(TextNode { layout, .. }) => {
            if let Some(underline) = &layout.text_underline {
                push_image(&underline.texture.path);
            }
        }
        ScreenNode::Button(button) => {
            if let Some(tex) = &button.background_texture {
                push_image(&tex.path);
            } else if let Some(tex) = &button.layout.background_texture {
                push_image(&tex.path);
            }
            if let Some(tex) = &button.hovered_background_texture {
                push_image(&tex.path);
            }
            drop(push_image);
            for child in &button.children {
                collect_blocking_node_assets(
                    asset_server,
                    preview_cache.as_mut().map(|c| &mut **c),
                    child,
                    images,
                    shaders,
                );
            }
            for content in [&button.hovered_content, &button.pressed_content]
                .into_iter()
                .flatten()
            {
                collect_blocking_node_assets(
                    asset_server,
                    preview_cache.as_mut().map(|c| &mut **c),
                    content,
                    images,
                    shaders,
                );
            }
        }
        ScreenNode::Image(crate::scene::ScreenImageNode {
            texture,
            placeholder,
            layout,
        }) => {
            if placeholder.is_none() {
                push_image(&texture.path);
                if let Some(shader) = &layout.shader {
                    shaders.push(asset_server.load(shader.path.clone()));
                    for path in &shader.textures {
                        push_image(path);
                    }
                }
            }
        }
        ScreenNode::ImageButton(button) => {
            let slot_has_placeholder = |idx: usize| {
                button
                    .placeholders
                    .as_ref()
                    .and_then(|states| states[idx].as_ref())
                    .is_some()
            };
            if !slot_has_placeholder(0) {
                push_image(&button.texture.path);
            }
            if let Some(hovered) = &button.hovered_texture
                && !slot_has_placeholder(1)
            {
                push_image(&hovered.path);
            }
            if let Some(pressed) = &button.pressed_texture
                && !slot_has_placeholder(2)
            {
                push_image(&pressed.path);
            }
        }
        ScreenNode::Toggle(toggle) => {
            if toggle.unchecked.placeholder.is_none() {
                push_image(&toggle.unchecked.texture.path);
            }
            if toggle.checked.placeholder.is_none() {
                push_image(&toggle.checked.texture.path);
            }
        }
        ScreenNode::Bar(_) | ScreenNode::Spacer(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::text::{FontSource, FontVariationTag, FontVariations};

    #[test]
    fn screen_text_font_sets_explicit_wght_variation_and_keeps_handle_fallback() {
        let regular: Handle<Font> = Handle::default();
        let ui_fonts = UiFonts {
            regular: regular.clone(),
            _fonts: vec![regular.clone()],
        };

        let plain = screen_text_font(&ui_fonts, 30.0, &ScreenLayout::default());
        assert_eq!(plain.font, FontSource::Handle(regular.clone()));
        assert_eq!(plain.weight, FontWeight::NORMAL);
        assert_eq!(
            plain.font_variations,
            FontVariations::builder()
                .set(FontVariationTag::WEIGHT, 400.0)
                .build()
        );

        let mut layout = ScreenLayout::default();
        layout.font_family = Some("Source Han Sans SC Regular".to_string());
        let named = screen_text_font(&ui_fonts, 30.0, &layout);
        assert_eq!(
            named.font,
            FontSource::List(vec![
                FontSource::Family("Source Han Sans SC Regular".into()),
                FontSource::Handle(regular),
            ])
        );
        assert_eq!(
            named.font_variations,
            FontVariations::builder()
                .set(FontVariationTag::WEIGHT, 400.0)
                .build()
        );
    }
}
