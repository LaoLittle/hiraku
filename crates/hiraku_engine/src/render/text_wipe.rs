use bevy::{
    math::Affine2,
    prelude::*,
    render::{Extract, ExtractSchedule, RenderApp},
    sprite::BorderRect,
    ui::{CalculatedClip, ComputedNode, ComputedStackIndex, ComputedUiTargetCamera, ResolvedBorderRadius, UiGlobalTransform},
    ui_render::{
        ExtractedGlyph, ExtractedUiItem, ExtractedUiNode, ExtractedUiNodes, NodeType, UiCameraMap,
        stack_z_offsets,
    },
};

/// Marks a `TextSpan` that should render an overline stroke above its shaped run bounds.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TextOverline;

pub(crate) fn overline_rect(run: &bevy::text::RunGeometry) -> (Vec2, Vec2) {
    let thickness = run.underline_thickness.max(1.0);
    let center = Vec2::new(run.bounds.center().x, run.bounds.min.y + 0.5 * thickness);
    let size = Vec2::new(run.bounds.size().x, thickness);
    (center, size)
}

#[derive(Clone, PartialEq)]
pub(crate) struct GlyphWipe {
    pub rect: Rect,
    pub position: Vec2,
    pub progress: f32,
}

#[derive(Component, Clone, Default, PartialEq)]
pub(crate) struct TextWipe(pub Vec<GlyphWipe>);

pub(crate) fn register(app: &mut App) {
    if let Some(render) = app.get_sub_app_mut(RenderApp) {
        render.add_systems(
            ExtractSchedule,
            (
                extract_wipes
                    .after(bevy::ui_render::extract_text_sections)
                    .after(bevy::ui_render::extract_text_shadows),
                extract_overlines
                    .after(bevy::ui_render::extract_text_decorations)
                    .after(bevy::ui_render::extract_text_shadows),
            ),
        );
    }
}

fn feather_width(width: f32, scale_factor: f32) -> f32 {
    let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    (width * 0.2).clamp(1.0 * scale, 12.0 * scale)
}

fn coverage(x: f32, width: f32, progress: f32, scale_factor: f32) -> f32 {
    let feather = feather_width(width, scale_factor);
    let edge = (width + feather) * progress.clamp(0.0, 1.0) - feather * 0.5;
    let t = ((x - edge + feather * 0.5) / feather).clamp(0.0, 1.0);
    1.0 - t * t * (3.0 - 2.0 * t)
}

fn slice(glyph: &ExtractedGlyph, left: f32, right: f32, alpha: f32) -> ExtractedGlyph {
    let mut color = glyph.color;
    color.alpha *= alpha;
    ExtractedGlyph {
        color,
        translation: glyph.translation + Vec2::new((left + right - glyph.rect.width()) * 0.5, 0.0),
        rect: Rect::new(
            glyph.rect.min.x + left,
            glyph.rect.min.y,
            glyph.rect.min.x + right,
            glyph.rect.max.y,
        ),
    }
}

fn wipe_glyph(
    glyph: &ExtractedGlyph,
    progress: f32,
    scale_factor: f32,
    output: &mut Vec<ExtractedGlyph>,
) {
    let width = glyph.rect.width();
    if width <= 0.0 || progress <= 0.0 {
        return;
    }
    if progress >= 1.0 {
        output.push(slice(glyph, 0.0, width, 1.0));
        return;
    }
    let feather = feather_width(width, scale_factor);
    let edge = (width + feather) * progress - feather * 0.5;
    let start = (edge - feather * 0.5).clamp(0.0, width);
    let end = (edge + feather * 0.5).clamp(0.0, width);
    if start > 0.0 {
        output.push(slice(glyph, 0.0, start, 1.0));
    }
    let bands = ((end - start) * 2.0).ceil().clamp(1.0, 32.0) as u32;
    for index in 0..bands {
        let left = start + (end - start) * index as f32 / bands as f32;
        let right = start + (end - start) * (index + 1) as f32 / bands as f32;
        if right > left {
            output.push(slice(
                glyph,
                left,
                right,
                coverage((left + right) * 0.5, width, progress, scale_factor),
            ));
        }
    }
}

fn extract_wipes(
    wipes: Extract<Query<(Entity, &TextWipe, Option<&ComputedNode>)>>,
    mut nodes: ResMut<ExtractedUiNodes>,
) {
    for (entity, wipe, computed) in &wipes {
        let scale_factor = computed
            .map(ComputedNode::inverse_scale_factor)
            .filter(|inv| inv.is_finite() && *inv > 0.0)
            .map_or(1.0, |inv| 1.0 / inv);
        let entity: bevy::render::sync_world::MainEntity = entity.into();
        if !nodes.changed.contains(&entity) {
            continue;
        }
        let Some((_, batches)) = nodes.uinodes.get_mut(&entity) else {
            continue;
        };
        for (_, node) in batches.iter_mut() {
            let ExtractedUiItem::Glyphs { glyphs } = &mut node.item else {
                continue;
            };
            if !glyphs.iter().any(|glyph| {
                wipe.0
                    .iter()
                    .any(|w| w.rect == glyph.rect && w.position == glyph.translation)
            }) {
                continue;
            }
            let mut output = Vec::with_capacity(glyphs.len() + 32);
            for glyph in std::mem::take(glyphs) {
                if let Some(w) = wipe
                    .0
                    .iter()
                    .find(|w| w.rect == glyph.rect && w.position == glyph.translation)
                {
                    wipe_glyph(&glyph, w.progress, scale_factor, &mut output);
                } else {
                    output.push(glyph);
                }
            }
            *glyphs = output;
        }
    }
}

fn extract_overlines(
    mut commands: Commands,
    extracted_uinodes: ResMut<ExtractedUiNodes>,
    uinode_query: Extract<
        Query<(
            Entity,
            &ComputedNode,
            &ComputedStackIndex,
            &bevy::text::ComputedTextBlock,
            &UiGlobalTransform,
            &InheritedVisibility,
            Option<&CalculatedClip>,
            &ComputedUiTargetCamera,
            &bevy::text::TextLayoutInfo,
            Option<&TextShadow>,
        )>,
    >,
    overlines: Extract<Query<&TextColor, With<TextOverline>>>,
    camera_map: Extract<UiCameraMap>,
) {
    if overlines.is_empty() {
        return;
    }
    let extracted_uinodes = extracted_uinodes.into_inner();
    let mut camera_mapper = camera_map.get_mapper();

    for (
        entity,
        uinode,
        stack_index,
        computed_block,
        global_transform,
        inherited_visibility,
        maybe_clip,
        camera,
        text_layout_info,
        maybe_shadow,
    ) in extracted_uinodes
        .changed
        .iter()
        .flat_map(|main_entity| uinode_query.get(main_entity.entity()).ok())
    {
        if !inherited_visibility.get() || uinode.is_empty() {
            continue;
        }
        let Some(extracted_camera_entity) = camera_mapper.map(camera) else {
            continue;
        };
        let base_transform =
            Affine2::from(*global_transform) * Affine2::from_translation(uinode.content_box().min);

        for run in &text_layout_info.run_geometry {
            let Some(section_entity) = computed_block
                .entities()
                .get(run.section_index as usize)
                .map(|t| t.entity)
            else {
                continue;
            };
            let Ok(text_color) = overlines.get(section_entity) else {
                continue;
            };
            let (overline_pos, overline_size) = overline_rect(run);
            if overline_size.x <= 0.0 || overline_size.y <= 0.0 {
                continue;
            }

            if let Some(shadow) = maybe_shadow {
                let shadow_offset = shadow.offset / uinode.inverse_scale_factor();
                extracted_uinodes
                    .uinodes
                    .entry(entity.into())
                    .or_insert_with(|| (extracted_camera_entity, Default::default()))
                    .1
                    .insert(
                        commands.spawn_empty().id(),
                        ExtractedUiNode {
                            z_order: stack_index.0 as f32 + stack_z_offsets::TEXT,
                            clip: maybe_clip.cloned(),
                            image: AssetId::default(),
                            transform: base_transform
                                * Affine2::from_translation(shadow_offset + overline_pos),
                            item: ExtractedUiItem::Node {
                                color: shadow.color.into(),
                                rect: Rect {
                                    min: Vec2::ZERO,
                                    max: overline_size,
                                },
                                atlas_scaling: None,
                                flip_x: false,
                                flip_y: false,
                                border: BorderRect::ZERO,
                                border_radius: ResolvedBorderRadius::ZERO,
                                node_type: NodeType::Rect,
                            },
                        },
                    );
            }

            extracted_uinodes
                .uinodes
                .entry(entity.into())
                .or_insert_with(|| (extracted_camera_entity, Default::default()))
                .1
                .insert(
                    commands.spawn_empty().id(),
                    ExtractedUiNode {
                        z_order: stack_index.0 as f32 + stack_z_offsets::TEXT_STRIKETHROUGH,
                        clip: maybe_clip.cloned(),
                        image: AssetId::default(),
                        transform: base_transform * Affine2::from_translation(overline_pos),
                        item: ExtractedUiItem::Node {
                            color: text_color.0.to_linear(),
                            rect: Rect {
                                min: Vec2::ZERO,
                                max: overline_size,
                            },
                            atlas_scaling: None,
                            flip_x: false,
                            flip_y: false,
                            border: BorderRect::ZERO,
                            border_radius: ResolvedBorderRadius::ZERO,
                            node_type: NodeType::Rect,
                        },
                    },
                );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overline_rect_places_stroke_along_top_edge_of_run_bounds() {
        let run = bevy::text::RunGeometry {
            section_index: 1,
            bounds: Rect::new(10.0, 4.0, 50.0, 34.0),
            strikethrough_y: 19.0,
            strikethrough_thickness: 2.0,
            underline_y: 32.0,
            underline_thickness: 2.0,
        };
        let (center, size) = overline_rect(&run);
        assert_eq!(center, Vec2::new(30.0, 5.0));
        assert_eq!(size, Vec2::new(40.0, 2.0));
    }

    #[test]
    fn wipe_splits_one_glyph_and_preserves_atlas_geometry_and_tint() {
        let glyph = ExtractedGlyph {
            color: LinearRgba::new(0.2, 0.4, 0.8, 0.6),
            translation: Vec2::new(50.0, 60.0),
            rect: Rect::new(100.0, 200.0, 120.0, 230.0),
        };
        let mut output = Vec::new();
        wipe_glyph(&glyph, 0.5, 1.0, &mut output);
        assert!(
            output
                .iter()
                .any(|g| g.color.alpha > 0.0 && g.color.alpha < 0.6)
        );
        assert!(output.iter().any(|g| g.color.alpha == 0.6));
        for g in &output {
            assert_eq!(g.color.red, glyph.color.red);
            assert_eq!(g.color.green, glyph.color.green);
            assert_eq!(g.color.blue, glyph.color.blue);
            assert_eq!(g.rect.height(), glyph.rect.height());
            assert!(
                (g.translation.x
                    - g.rect.center().x
                    - (glyph.translation.x - glyph.rect.center().x))
                    .abs()
                    < 1e-5
            );
        }
        assert_eq!(coverage(10.0, 20.0, 0.5, 1.0), 0.5);
        assert_eq!(coverage(0.0, 20.0, 0.0, 1.0), 0.0);
        assert_eq!(coverage(20.0, 20.0, 1.0, 1.0), 1.0);
        // Logical feather clamp scales proportionally with render_scale so a
        // 100-logical-px glyph has the same logical feather width (12 logical px) at 1x and 2x.
        assert!((feather_width(100.0, 1.0) - 12.0).abs() < 1e-5);
        assert!((feather_width(200.0, 2.0) / 2.0 - 12.0).abs() < 1e-5);
        assert!((feather_width(400.0, 4.0) / 4.0 - 12.0).abs() < 1e-5);
        output.clear();
        wipe_glyph(&glyph, 0.0, 1.0, &mut output);
        assert!(output.is_empty());
        wipe_glyph(&glyph, 1.0, 1.0, &mut output);
        assert_eq!(output.len(), 1);
        assert_eq!(output[0].rect, glyph.rect);
        assert_eq!(output[0].color, glyph.color);
    }
}
