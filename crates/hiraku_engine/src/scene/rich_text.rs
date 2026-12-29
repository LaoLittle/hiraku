//! Ruby uses ordinary Bevy text spans and glyph layout, not a second camera.
use crate::ui::{PropertyComputation, UiModels};
use bevy::text::LineHeight;
use hiraku_text::{Document as RichText, Ruby};

fn span_color(document: &RichText, index: u32, fallback: TextColor) -> TextColor {
    document
        .styles
        .get(index as usize)
        .copied()
        .and_then(|style| style.color)
        .map_or(fallback, |[r, g, b, a]| {
            TextColor(Color::srgba_u8(r, g, b, a))
        })
}

const SMALLCAPS_LOWER_SCALE: f32 = 0.8;

fn span_font(document: &RichText, index: usize, ch: char, font: &TextFont) -> TextFont {
    let mut font = font.clone();
    if let Some(&style) = document.styles.get(index) {
        if let Some(family) = document.family(style) {
            font = crate::fonts::with_family_fallback(font, family);
        }
        if style.bold {
            font.weight = bevy::text::FontWeight::BOLD;
        }
        if style.italic {
            font.style = bevy::text::FontStyle::Italic;
        }
        let mut scale = style.size_scale();
        if style.smallcaps && ch.is_lowercase() {
            scale *= SMALLCAPS_LOWER_SCALE;
        }
        if (scale - 1.0).abs() > f32::EPSILON {
            font.font_size = font.font_size * scale;
        }
    }
    crate::fonts::with_explicit_weight_variation(font)
}

fn ruby_font(document: &RichText, range: &Ruby, base: &TextFont) -> TextFont {
    let mut font = base.clone();
    let style = document
        .styles
        .get(range.start as usize)
        .copied()
        .unwrap_or_default();
    if let Some(family) = document.family(style) {
        font = crate::fonts::with_family_fallback(font, family);
    }
    font.font_size = base.font_size * (0.5 * style.size_scale());
    crate::fonts::with_explicit_weight_variation(font)
}
use bevy::math::Affine2;
use bevy::prelude::*;

#[derive(Component)]
pub(crate) struct RichTextSource {
    pub(crate) source: String,
    count: Option<u32>,
    expression: Option<PropertyComputation>,
    revision: u64,
    rendered: Option<String>,
    document: RichText,
    spans: Vec<Entity>,
    labels: Vec<Entity>,
    previous_count: u32,
    plain: bool,
}

impl RichTextSource {
    pub(crate) fn new(source: String, layout: &crate::ui::ScreenLayout) -> Self {
        Self {
            source,
            count: layout.text_reveal,
            expression: layout.reactive_text_reveal.clone(),
            revision: u64::MAX,
            rendered: None,
            document: RichText::default(),
            spans: Vec::new(),
            labels: Vec::new(),
            previous_count: 0,
            plain: false,
        }
    }
}

#[derive(Component)]
pub(crate) struct RubyLabel {
    root: Entity,
    range: Ruby,
    positioned: bool,
}

#[derive(Component, Default)]
pub(crate) struct RichGlyphs {
    glyphs: Vec<bevy::text::PositionedGlyph>,
    decorations: Vec<bevy::text::RunGeometry>,
    scale: f32,
    shown: Option<u32>,
    decorations_shown: Option<u32>,
    wipe: Option<crate::render::text_wipe::TextWipe>,
}

/// Preserve the complete shaped layout, exposing only revealed glyphs to the
/// renderer. Bevy's TextShadow does not respect per-span alpha, so alpha alone
/// would reveal the shadows of hidden letters. This also avoids reshaping on
/// every typewriter tick and keeps line breaks fixed throughout the reveal.
pub(crate) fn reveal_glyphs(
    mut commands: Commands,
    dialogue: Option<Res<super::DialogueState>>,
    preferences: Option<Res<super::UserSettings>>,
    rem_size: Option<Res<bevy::text::RemSize>>,
    canvas: Option<Res<crate::HirakuCanvas>>,
    mut roots: Query<(
        Entity,
        &RichTextSource,
        Option<&TextFont>,
        &mut bevy::text::TextLayoutInfo,
        &mut RichGlyphs,
    )>,
) {
    let viewport = canvas
        .as_ref()
        .map_or(Vec2::new(1920.0, 1080.0), |c| c.size.as_vec2());
    let rem = rem_size.as_deref().copied().unwrap_or_default();
    for (entity, rich, root_font, mut layout, mut cache) in &mut roots {
        let shaped = layout.is_changed();
        if shaped {
            cache.glyphs.clone_from(&layout.glyphs);
            cache.decorations.clone_from(&layout.run_geometry);
            cache.scale = layout.scale_factor;

            let base_font_px = root_font
                .map_or_else(|| TextFont::default().font_size, |f| f.font_size)
                .eval(viewport, rem);
            let section_dy = |section_index: u32| -> f32 {
                if section_index == 0 {
                    return 0.0;
                }
                let em_offset = rich
                    .document
                    .styles
                    .get((section_index - 1) as usize)
                    .map_or(0.0, |style| style.baseline_em());
                base_font_px * em_offset * layout.scale_factor
            };
            for glyph in &mut cache.glyphs {
                let dy = section_dy(glyph.section_index);
                if dy != 0.0 {
                    glyph.position.y += dy;
                }
            }
            for run in &mut cache.decorations {
                let dy = section_dy(run.section_index);
                if dy != 0.0 {
                    run.bounds.min.y += dy;
                    run.bounds.max.y += dy;
                    run.strikethrough_y += dy;
                    run.underline_y += dy;
                }
            }
        }
        let progress = dialogue.as_ref().and_then(|state| {
            if state.effect.mode != super::dialogue::DialogueTextEffectMode::Wipe
                || !rich
                    .expression
                    .as_ref()
                    .is_some_and(|expression| expression.dependencies.contains("dialogue"))
            {
                return None;
            }
            let reveal = state.reveal.as_ref()?;
            if reveal.next_index >= reveal.total_chars || reveal.interval <= 0.0 {
                return None;
            }
            let sub = match preferences.as_deref() {
                // Same clock as the whole-character typewriter, including the
                // reader's text-speed preference.
                Some(preferences) => reveal.sub_character_progress(preferences)?,
                None => (reveal.accumulator / reveal.interval).clamp(0.0, 1.0),
            };
            if reveal.next_index == rich.previous_count as usize {
                return Some(sub);
            }
            let total_sections = cache
                .glyphs
                .iter()
                .map(|glyph| glyph.section_index)
                .max()
                .unwrap_or(0);
            if rich.previous_count < total_sections && reveal.total_chars > 0 {
                let ratio = total_sections as f32 / reveal.total_chars as f32;
                let exact = (reveal.next_index as f32 + sub) * ratio;
                return Some(exact.fract().clamp(0.0, 1.0));
            }
            None
        });
        let wipe = progress.map(|progress| {
            crate::render::text_wipe::TextWipe(
                cache
                    .glyphs
                    .iter()
                    .filter(|glyph| glyph.section_index == rich.previous_count + 1)
                    .map(|glyph| crate::render::text_wipe::GlyphWipe {
                        rect: glyph.atlas_info.rect,
                        position: glyph.position,
                        progress,
                    })
                    .collect(),
            )
        });
        let shown = rich
            .previous_count
            .saturating_add(u32::from(wipe.is_some()));
        let wipe_changed = cache.wipe != wipe;
        if wipe_changed {
            if let Some(wipe) = &wipe {
                commands.entity(entity).try_insert(wipe.clone());
            } else {
                commands
                    .entity(entity)
                    .remove::<crate::render::text_wipe::TextWipe>();
            }
            cache.wipe = wipe;
        }
        if shaped
            || cache.shown != Some(shown)
            || cache.decorations_shown != Some(rich.previous_count)
        {
            layout.glyphs = cache
                .glyphs
                .iter()
                .filter(|glyph| glyph.section_index <= shown)
                .cloned()
                .collect();
            layout.run_geometry = cache
                .decorations
                .iter()
                .filter(|run| run.section_index <= rich.previous_count)
                .cloned()
                .collect();
            cache.shown = Some(shown);
            cache.decorations_shown = Some(rich.previous_count);
        } else if wipe_changed {
            layout.set_changed();
        }
    }
}

pub(crate) fn update(
    evaluator: Local<crate::script::ui::UiPropertyEvaluator>,
    mut commands: Commands,
    mut redraw: crate::redraw::Redraw,
    models: Res<UiModels>,
    parents: Query<&ChildOf>,
    locals: Query<&super::widgets::UiLocalState>,
    retained: Query<(), With<super::screen_ui::RetainedProjection>>,
    mut roots: Query<(
        Entity,
        &mut RichTextSource,
        Ref<TextFont>,
        Ref<TextColor>,
        Option<&LineHeight>,
        Option<Ref<TextShadow>>,
        Option<&mut Text>,
        Option<&crate::ui::UiReactiveTextBinding>,
        Has<crate::ui::UiTextBinding>,
    )>,
) {
    for (entity, mut rich, font, color, line_height, shadow, mut root_text, text_binding, template) in &mut roots {
        // A blocking structural expression may capture the body of page A
        // while `.reveal(dialogue.revealedCharacters)` is live. Never apply
        // page B's cursor to A while waiting to install B. A live body and its
        // cursor, on the other hand, can both update on the mounted entity.
        let old_page = !template && !retained.is_empty()
            && rich.expression.as_ref().is_some_and(|expr| {
                expr.dependencies.contains("dialogue")
                    && !text_binding.is_some_and(|b| b.expression.dependencies.contains("dialogue"))
                    && matches!((expr.globals.get("dialogue"), models.get("dialogue.text")),
                        (Some(hiraku_script::Value::Map(page)), Some(crate::state::StoredValue::String(current)))
                        if matches!(page.get("text"), Some(hiraku_script::Value::String(previous)) if previous != current))
            })
            && parents.iter_ancestors(entity).any(|root| retained.contains(root));
        if !old_page && let Some(mut expression) = rich.expression.take() {
            let local_changed =
                super::screen_ui::refresh_local_binding(entity, &mut expression, &parents, &locals);
            if rich.revision != models.revision() || local_changed {
                let models_changed =
                    crate::script::ui::refresh_ui_property_models(&mut expression, &models);
                let evaluate = rich.revision == u64::MAX || local_changed || models_changed;
                rich.revision = models.revision();
                if evaluate {
                    use hiraku_script::native::FromHksValue;
                    match evaluator
                        .evaluate(&expression, &models)
                        .and_then(|value| i64::from_hks_value(&value)
                            .map_err(|error| crate::script::ui::UiVmError::Invalid(error.to_string())))
                        .and_then(|value| {
                            u32::try_from(value).map_err(|_| {
                                crate::script::ui::UiVmError::Invalid("reveal count must fit a nonnegative 32-bit integer".into())
                            })
                        }) {
                        Ok(count) => rich.count = Some(count),
                        Err(error) => error.report_property("rich text reveal failed"),
                    }
                }
            }
            rich.expression = Some(expression);
        }
        if rich.rendered.as_ref() != Some(&rich.source) {
            let document = match hiraku_text::parse(&rich.source) {
                Ok(value) => value,
                Err(error) => {
                    crate::script::emit_script_diagnostic("invalid rich text", &error.to_string());
                    // Keep malformed text readable, never panic in a UI system.
                    RichText::plain(rich.source.clone())
                }
            };
            let plain = root_text.is_some()
                && rich.count.is_none()
                && rich.expression.is_none()
                && document.ruby.is_empty()
                && document.layout_breaks.is_empty()
                && document
                    .styles
                    .iter()
                    .all(|style| *style == hiraku_text::TextStyle::default());
            let append = plain == rich.plain
                && document.text.starts_with(&rich.document.text)
                && document.ruby.starts_with(&rich.document.ruby)
                && document.families.starts_with(&rich.document.families)
                && document.layout_breaks == rich.document.layout_breaks
                && rich.document.returns_before(rich.spans.len()) == 0
                && document.styles.starts_with(&rich.document.styles);
            if !append {
                for child in std::mem::take(&mut rich.spans)
                    .into_iter()
                    .chain(std::mem::take(&mut rich.labels))
                {
                    commands.entity(child).try_despawn();
                }
                rich.previous_count = 0;
            }
            if let Some(text) = root_text.as_deref_mut() {
                if document.text.is_empty() && !document.layout_breaks.is_empty() {
                    text.0 = "\n".repeat(document.returns_before(0) as usize);
                } else if plain {
                    text.0.clone_from(&document.text);
                } else {
                    text.0.clear();
                }
            }
            let old_len = if plain {
                document.styles.len()
            } else {
                rich.spans.len()
            };
            for (index, ch) in document.text.chars().enumerate().skip(old_len) {
                let index = index as u32;
                // Word joiners keep a ruby base on one line without entering
                // the stored text or the dialogue character counter.
                let joined = document
                    .ruby
                    .iter()
                    .any(|r| r.start <= index && index + 1 < r.end);
                let span_height = match line_height {
                    Some(height @ LineHeight::Px(_)) => *height,
                    _ if document.ruby.iter().any(|r| r.start <= index && index < r.end) => {
                        LineHeight::RelativeToFont(1.8)
                    }
                    _ => LineHeight::default(),
                };
                let before = document.returns_before(index as usize) as usize;
                let after = if index as usize + 1 == document.styles.len() {
                    document.returns_before(document.styles.len()) as usize
                } else {
                    0
                };
                // Layout returns share a glyph section with their adjacent
                // character; they do not delay reveal, speech or ruby.
                let style = document.styles[index as usize];
                let mut text = String::with_capacity(
                    before + ch.len_utf8() + usize::from(joined) * 3 + after,
                );
                text.extend(std::iter::repeat_n('\n', before));
                if style.smallcaps && ch.is_lowercase() {
                    text.extend(ch.to_uppercase());
                } else {
                    text.push(ch);
                }
                if joined {
                    text.push('\u{2060}');
                }
                text.extend(std::iter::repeat_n('\n', after));
                let span = commands
                    .spawn((
                        TextSpan::new(text),
                        Pickable::IGNORE,
                        span_font(&document, index as usize, ch, &font),
                        span_color(&document, index, *color),
                        span_height,
                    ))
                    .id();
                commands.entity(entity).add_child(span);
                if style.strike {
                    commands.entity(span).insert(bevy::text::Strikethrough);
                }
                if style.underline {
                    commands.entity(span).insert(bevy::text::Underline);
                }
                if style.overline {
                    commands
                        .entity(span)
                        .insert(crate::render::text_wipe::TextOverline);
                }
                if let Some([r, g, b, a]) = style.highlight {
                    commands
                        .entity(span)
                        .insert(bevy::text::TextBackgroundColor(Color::srgba_u8(r, g, b, a)));
                }
                rich.spans.push(span);
            }
            for range in document.ruby.iter().skip(rich.labels.len()) {
                let label = commands
                    .spawn((
                        RubyLabel {
                            root: entity,
                            range: range.clone(),
                            positioned: false,
                        },
                        Node {
                            position_type: PositionType::Absolute,
                            flex_shrink: 0.0,
                            ..default()
                        },
                        Text::new(range.reading.clone()),
                        ruby_font(&document, range, &font),
                        span_color(&document, range.start, *color),
                        TextLayout::new(Justify::Left, bevy::text::LineBreak::NoWrap),
                        shadow.as_deref().copied().unwrap_or_default(),
                        Visibility::Hidden,
                        Pickable::IGNORE,
                    ))
                    .id();
                let parent = parents.get(entity).map_or(entity, ChildOf::parent);
                commands.entity(parent).add_child(label);
                rich.labels.push(label);
            }
            rich.document = document;
            rich.plain = plain;
            rich.rendered = Some(rich.source.clone());
            redraw.request();
        }
        if font.is_changed()
            || color.is_changed()
            || shadow.as_ref().is_some_and(|s| s.is_changed())
        {
            for ((index, ch), &span) in rich.document.text.chars().enumerate().zip(&rich.spans) {
                commands.entity(span).try_insert((
                    span_font(&rich.document, index, ch, &font),
                    span_color(&rich.document, index as u32, *color),
                ));
            }
            for (&label, range) in rich.labels.iter().zip(&rich.document.ruby) {
                commands.entity(label).try_insert((
                    ruby_font(&rich.document, range, &font),
                    span_color(&rich.document, range.start, *color),
                    shadow.as_deref().copied().unwrap_or_default(),
                ));
            }
            redraw.request();
        }
        let count = rich.count.map_or(rich.document.styles.len(), |n| {
            (n as usize).min(rich.document.styles.len())
        }) as u32;
        if count != rich.previous_count {
            rich.previous_count = count;
            redraw.request();
        }
    }
}

/// Positions come from the font shaper, not guessed character widths. A label
/// remains hidden until its new Node position has passed through UI layout.
pub(crate) fn position_ruby(
    mut redraw: crate::redraw::Redraw,
    roots: Query<(
        &RichTextSource,
        &RichGlyphs,
        Option<&UiGlobalTransform>,
        Option<&ChildOf>,
        Option<&ComputedNode>,
    )>,
    transforms: Query<(&UiGlobalTransform, &ComputedNode)>,
    mut labels: Query<(
        &mut RubyLabel,
        &bevy::text::TextLayoutInfo,
        &mut Node,
        &mut Visibility,
    )>,
) {
    for (mut label, reading, mut node, mut visibility) in &mut labels {
        let Ok((rich, layout, root_transform, parent, root_node)) = roots.get(label.root) else {
            continue;
        };
        let mut min = Vec2::splat(f32::INFINITY);
        let mut max = Vec2::splat(f32::NEG_INFINITY);
        for glyph in &layout.glyphs {
            if glyph.section_index > label.range.start && glyph.section_index <= label.range.end {
                let half = glyph.atlas_info.rect.size() * 0.5;
                min = min.min((glyph.position - half) / layout.scale);
                max = max.max((glyph.position + half) / layout.scale);
            }
        }
        if !min.is_finite() || reading.size.x <= 0.0 {
            continue;
        }
        // Glyph positions and both text sizes are physical pixels, while Node
        // insets are logical. Convert the reading with its own scale factor so
        // annotations stay centered on high-DPI targets.
        let reading_size = reading.size
            / [reading.scale_factor, layout.scale]
                .into_iter()
                .find(|scale| *scale > 0.0 && scale.is_finite())
                .unwrap_or(1.0);
        let offset = root_transform
            .zip(parent)
            .and_then(|(root, parent)| {
                transforms
                    .get(parent.parent())
                    .ok()
                    .map(|(parent, parent_node)| {
                        let relative = Affine2::from(*parent).inverse() * Affine2::from(*root);
                        (relative.translation
                            + (parent_node.size()
                                - root_node.map_or(Vec2::ZERO, ComputedNode::size))
                                * 0.5)
                            / layout.scale
                    })
            })
            .unwrap_or(Vec2::ZERO);
        let left = px(offset.x + (min.x + max.x - reading_size.x) * 0.5);
        let top = px(offset.y + min.y - reading_size.y);
        let moved = node.left != left || node.top != top;
        if moved {
            node.left = left;
            node.top = top;
            label.positioned = false;
        } else {
            label.positioned = true;
        }
        let visible = label.positioned && rich.previous_count > label.range.start;
        let next = if visible {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        if *visibility != next {
            *visibility = next;
            redraw.request();
        }
        if moved {
            redraw.request();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_replacement_does_not_retype_captured_text_with_the_next_cursor() {
        use crate::{state::StoredValue, ui::ScreenNode};
        let page = |body: &str, cursor| StoredValue::Map(std::collections::BTreeMap::from([
            ("text".into(), StoredValue::String(body.into())),
            ("revealedCharacters".into(), StoredValue::Int(cursor)),
        ]));
        let captured = |body: &str, cursor| {
            let screen = crate::script::ui::evaluate_ui_component_named_with_args(
                "memory://printer.hks",
                r##"                fn body(source: String) -> UiNode { text("#strong[" + source + "]") }
                box { body(dialogue.text).reveal(dialogue.revealedCharacters) }"##,
                crate::UiContext::new(std::collections::BTreeMap::from([("dialogue".into(), page(body, cursor))])),
                &Default::default(), &Default::default(), &[StoredValue::Map(Default::default())],
            ).unwrap();
            let ScreenNode::Text(t) = &screen.root_children()[0] else { panic!("expected printer") };
            (Text::default(), TextFont::default(), TextColor::WHITE, RichTextSource::new(t.text.clone(), &t.layout))
        };
        let mut app = App::new();
        app.init_resource::<UiModels>().add_systems(Update, update);
        let root = app.world_mut().spawn_empty().id();
        let old = app.world_mut().spawn((ChildOf(root), captured("Alice", 5))).id();
        app.world_mut().resource_mut::<UiModels>().set("dialogue", page("Alice", 5));
        app.update();
        app.world_mut().entity_mut(root).insert(super::super::screen_ui::RetainedProjection);
        for cursor in [0, 1, 2] {
            app.world_mut().resource_mut::<UiModels>().set("dialogue", page("Bob", cursor));
            app.update();
            let rich = app.world().get::<RichTextSource>(old).unwrap();
            assert_eq!((&*rich.document.text, rich.previous_count), ("Alice", 5));
        }
        app.world_mut().despawn(old);
        app.world_mut().entity_mut(root).remove::<super::super::screen_ui::RetainedProjection>();
        let new = app.world_mut().spawn((ChildOf(root), captured("Bob", 2))).id();
        app.update();
        let rich = app.world().get::<RichTextSource>(new).unwrap();
        assert_eq!((&*rich.document.text, rich.previous_count), ("Bob", 2));
    }

    #[test]
    fn inline_family_reaches_glyphs_and_ruby_and_invalidates_on_rename() {
        use bevy::text::FontSource;

        let mut app = App::new();
        app.init_resource::<UiModels>().add_systems(Update, update);
        let root = app
            .world_mut()
            .spawn((
                RichTextSource::new(String::new(), &crate::ui::ScreenLayout::default()),
                Text::default(),
                TextFont::default().with_family("Root"),
                TextColor::WHITE,
            ))
            .id();
        for name in ["First", "Second"] {
            app.world_mut()
                .get_mut::<RichTextSource>(root)
                .unwrap()
                .source = format!(r#"#family("{name}")[#ruby("じ")[字]]!"#);
            app.update();
            let world = app.world();
            let source = world.get::<RichTextSource>(root).unwrap();
            for entity in [source.spans[0], source.labels[0]] {
                assert_eq!(
                    world.get::<TextFont>(entity).unwrap().font,
                    FontSource::Family(name.into())
                );
            }
            assert_eq!(
                world.get::<TextFont>(source.spans[1]).unwrap().font,
                FontSource::Family("Root".into())
            );
        }
    }

    #[test]
    fn ruby_keeps_base_glyphs_in_the_shaped_ui_layout() {
        use bevy::app::{HierarchyPropagatePlugin, PropagateSet};
        use bevy::ui::{ComputedUiRenderTargetInfo, ComputedUiTargetCamera, UiSystems};
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            bevy::text::TextPlugin,
        ))
        .init_resource::<Assets<Image>>()
        .init_resource::<bevy::ui::UiScale>()
        .init_resource::<bevy::ui::ui_surface::UiSurface>()
        .init_resource::<UiModels>()
        .add_plugins(HierarchyPropagatePlugin::<ComputedUiTargetCamera>::new(
            PostUpdate,
        ))
        .add_plugins(HierarchyPropagatePlugin::<ComputedUiRenderTargetInfo>::new(
            PostUpdate,
        ))
        .configure_sets(
            PostUpdate,
            (
                UiSystems::Prepare,
                UiSystems::Propagate,
                UiSystems::Content,
                UiSystems::Layout,
            )
                .chain(),
        )
        .configure_sets(
            PostUpdate,
            PropagateSet::<ComputedUiTargetCamera>::default().in_set(UiSystems::Propagate),
        )
        .configure_sets(
            PostUpdate,
            PropagateSet::<ComputedUiRenderTargetInfo>::default().in_set(UiSystems::Propagate),
        )
        .add_systems(Update, update)
        .add_systems(
            PostUpdate,
            (
                bevy::ui::update::propagate_ui_target_cameras.in_set(UiSystems::Prepare),
                bevy::ui::widget::measure_text_system
                    .in_set(UiSystems::Content)
                    .after(bevy::text::detect_text_needs_rerender)
                    .after(bevy::text::load_font_assets_into_font_collection),
                bevy::ui::ui_layout_system.in_set(UiSystems::Layout),
                bevy::ui::widget::text_system.after(UiSystems::Layout),
                (reveal_glyphs, position_ruby)
                    .chain()
                    .after(bevy::ui::widget::text_system),
            ),
        );
        app.world_mut().spawn((
            Camera2d,
            Camera {
                computed: bevy::camera::ComputedCameraValues {
                    target_info: Some(bevy::camera::RenderTargetInfo {
                        physical_size: UVec2::new(1920, 1080),
                        scale_factor: 1.0,
                    }),
                    ..default()
                },
                ..default()
            },
        ));
        let wrapper = app
            .world_mut()
            .spawn(Node {
                width: px(1200),
                ..default()
            })
            .id();
        let root = app
            .world_mut()
            .spawn((
                Node {
                    width: percent(100),
                    ..default()
                },
                ChildOf(wrapper),
                Text::new(""),
                TextFont::from_font_size(40.0),
                TextColor::WHITE,
                RichTextSource::new(
                    r#"#ruby("A-lis")[Alice] and #ruby("Bob")[Robert]"#.into(),
                    &crate::ui::ScreenLayout::default(),
                ),
                RichGlyphs::default(),
            ))
            .id();
        for _ in 0..8 {
            app.update();
        }
        let world = app.world();
        let rich = world.get::<RichTextSource>(root).expect("rich source");
        let layout = world
            .get::<bevy::text::TextLayoutInfo>(root)
            .expect("base layout");
        assert_eq!(rich.document.text, "Alice and Robert");
        assert!(!layout.glyphs.is_empty(), "base glyphs must not disappear");
        assert!(layout.glyphs.iter().any(|glyph| glyph.section_index <= 5));
        assert!(layout.glyphs.iter().any(|glyph| glyph.section_index >= 11));
        assert!(
            world
                .get::<ComputedNode>(root)
                .expect("base bounds")
                .size()
                .y
                > 0.0
        );
        for &label in &rich.labels {
            assert!(
                !world
                    .get::<bevy::text::TextLayoutInfo>(label)
                    .expect("reading layout")
                    .glyphs
                    .is_empty()
            );
        }
    }

    #[test]
    fn append_keeps_existing_entities_and_style_changes_reach_children() {
        let mut app = App::new();
        app.init_resource::<UiModels>().add_systems(Update, update);
        let root = app
            .world_mut()
            .spawn((
                RichTextSource::new(
                    "#ruby(\"reader\")[Alice]".into(),
                    &crate::ui::ScreenLayout::default(),
                ),
                TextFont::default(),
                TextColor::WHITE,
            ))
            .id();
        app.update();
        let source = app
            .world()
            .get::<RichTextSource>(root)
            .expect("rich source");
        let spans = source.spans.clone();
        let labels = source.labels.clone();
        assert_eq!(spans.len(), 5);
        assert_eq!(labels.len(), 1);
        app.world_mut()
            .get_mut::<RichTextSource>(root)
            .expect("rich source")
            .source
            .push_str(" and Bob");
        app.update();
        let source = app
            .world()
            .get::<RichTextSource>(root)
            .expect("appended source");
        assert!(source.spans.starts_with(&spans));
        assert_eq!(source.labels, labels);
        app.world_mut()
            .get_mut::<TextFont>(root)
            .expect("root font")
            .font_size = bevy::text::FontSize::Px(40.0);
        app.update();
        assert_eq!(
            app.world()
                .get::<TextFont>(spans[0])
                .expect("base font")
                .font_size,
            bevy::text::FontSize::Px(40.0)
        );
        assert_eq!(
            app.world()
                .get::<TextFont>(labels[0])
                .expect("reading font")
                .font_size,
            bevy::text::FontSize::Px(20.0)
        );
        app.world_mut()
            .get_mut::<RichTextSource>(root)
            .expect("rich source")
            .source = "#color(\"#ff0000\")[Bob]".into();
        app.update();
        assert!(
            spans
                .into_iter()
                .chain(labels)
                .all(|entity| app.world().get_entity(entity).is_err())
        );
        let colored = app
            .world()
            .get::<RichTextSource>(root)
            .expect("colored source")
            .spans[0];
        app.world_mut()
            .get_mut::<TextColor>(root)
            .expect("root color")
            .0 = Color::BLACK;
        app.update();
        assert_eq!(
            app.world()
                .get::<TextColor>(colored)
                .expect("explicit color")
                .0,
            Color::srgba_u8(255, 0, 0, 255)
        );
    }

    fn glyph(section_index: u32) -> bevy::text::PositionedGlyph {
        bevy::text::PositionedGlyph {
            position: Vec2::new(section_index as f32 * 20.0, 30.0),
            atlas_info: bevy::text::GlyphAtlasInfo {
                texture: Handle::<Image>::default().id(),
                rect: Rect::from_corners(Vec2::ZERO, Vec2::splat(10.0)),
                offset: Vec2::ZERO,
                is_alpha_mask: true,
            },
            section_index,
            line_index: 0,
        }
    }

    #[test]
    fn ruby_position_is_independent_of_target_scale_factor() {
        let place = |scale: f32| {
            let mut app = App::new();
            app.add_systems(Update, position_ruby);
            let mut base = glyph(1);
            base.position *= scale;
            base.atlas_info.rect = Rect::from_corners(Vec2::ZERO, Vec2::splat(10.0 * scale));
            let mut source = RichTextSource::new("A".into(), &crate::ui::ScreenLayout::default());
            source.previous_count = 1;
            let root = app
                .world_mut()
                .spawn((
                    source,
                    RichGlyphs {
                        glyphs: vec![base],
                        scale,
                        ..default()
                    },
                ))
                .id();
            let label = app
                .world_mut()
                .spawn((
                    RubyLabel {
                        root,
                        range: Ruby { start: 0, end: 1, reading: "a".into() },
                        positioned: false,
                    },
                    bevy::text::TextLayoutInfo {
                        scale_factor: scale,
                        size: Vec2::new(8.0, 6.0) * scale,
                        ..default()
                    },
                    Node::default(),
                    Visibility::Hidden,
                ))
                .id();
            app.update();
            app.update();
            let node = app.world().get::<Node>(label).expect("label node");
            assert_eq!(
                *app.world().get::<Visibility>(label).unwrap(),
                Visibility::Inherited,
                "a settled label becomes visible"
            );
            (node.left, node.top)
        };
        let logical = place(1.0);
        // Glyph at x=20 (10 wide), y=30: reading 8x6 centered above it.
        assert_eq!(logical, (px(16.0), px(19.0)));
        for scale in [1.25, 1.5, 2.0] {
            assert_eq!(place(scale), logical, "scale factor {scale}");
        }
    }

    #[test]
    fn reveal_retains_full_layout_between_ticks_and_after_a_reshape() {
        let mut app = App::new();
        app.add_systems(PostUpdate, reveal_glyphs);
        let root = app
            .world_mut()
            .spawn((
                RichTextSource::new("Alice".into(), &crate::ui::ScreenLayout::default()),
                bevy::text::TextLayoutInfo {
                    glyphs: (1..=5).map(glyph).collect(),
                    run_geometry: (1..=5)
                        .map(|section_index| bevy::text::RunGeometry {
                            section_index,
                            ..default()
                        })
                        .collect(),
                    ..default()
                },
                RichGlyphs::default(),
            ))
            .id();
        for count in [0, 1, 3, 5, 2, 5] {
            app.world_mut()
                .get_mut::<RichTextSource>(root)
                .expect("source")
                .previous_count = count;
            app.update();
            assert_eq!(
                app.world()
                    .get::<bevy::text::TextLayoutInfo>(root)
                    .expect("layout")
                    .glyphs
                    .len(),
                count as usize
            );
            assert_eq!(
                app.world()
                    .get::<bevy::text::TextLayoutInfo>(root)
                    .expect("layout")
                    .run_geometry
                    .len(),
                count as usize
            );
            assert_eq!(
                app.world()
                    .get::<RichGlyphs>(root)
                    .expect("full cache")
                    .glyphs
                    .len(),
                5
            );
        }
        app.world_mut()
            .get_mut::<bevy::text::TextLayoutInfo>(root)
            .expect("layout")
            .glyphs = (1..=8).map(glyph).collect();
        app.update();
        assert_eq!(
            app.world()
                .get::<RichGlyphs>(root)
                .expect("reshaped cache")
                .glyphs
                .len(),
            8
        );
        assert_eq!(
            app.world()
                .get::<bevy::text::TextLayoutInfo>(root)
                .expect("visible layout")
                .glyphs
                .len(),
            5
        );
    }

    #[test]
    fn inline_highlight_overline_smallcaps_size_scale_and_baseline_offset_wire_cleanly() {
        use std::num::NonZeroU16;

        let mut app = App::new();
        app.init_resource::<UiModels>()
            .add_systems(Update, update)
            .add_systems(PostUpdate, (reveal_glyphs, position_ruby).chain());

        let mut doc = RichText::plain("Hi2x");
        // 'H': capital inside smallcaps + highlight + overline (stays uppercase 'H' at 1.0 * 40 = 40px)
        doc.styles[0].smallcaps = true;
        doc.styles[0].highlight = Some([255, 235, 130, 160]);
        doc.styles[0].overline = true;
        // 'i': lowercase inside smallcaps (uppercased to 'I' at 0.8 * 40 = 32px)
        doc.styles[1].smallcaps = true;
        // '2': superscript (`size_scale_permille = 700` -> 28px, `baseline_permille = -350` -> -14px)
        doc.styles[2].size_scale_permille = NonZeroU16::new(700);
        doc.styles[2].baseline_permille = -350;
        // 'x': subscript with ruby (`size_scale_permille = 700` -> 28px, `baseline_permille = +200` -> +8px)
        doc.styles[3].size_scale_permille = NonZeroU16::new(700);
        doc.styles[3].baseline_permille = 200;
        doc.ruby.push(Ruby {
            start: 3,
            end: 4,
            reading: "sub".into(),
        });

        let markup = doc.to_markup();
        let root = app
            .world_mut()
            .spawn((
                RichTextSource::new(markup, &crate::ui::ScreenLayout::default()),
                Text::default(),
                TextFont::from_font_size(40.0),
                TextColor::WHITE,
                bevy::text::TextLayoutInfo::default(),
                RichGlyphs::default(),
            ))
            .id();

        app.update();

        let spans = app.world().get::<RichTextSource>(root).unwrap().spans.clone();
        let labels = app.world().get::<RichTextSource>(root).unwrap().labels.clone();
        assert_eq!(spans.len(), 4);
        assert_eq!(labels.len(), 1);

        // Verify span 0 ('H'): smallcaps capital keeps 40px, has TextBackgroundColor & TextOverline
        assert_eq!(app.world().get::<TextSpan>(spans[0]).unwrap().0, "H");
        assert_eq!(
            app.world().get::<TextFont>(spans[0]).unwrap().font_size,
            bevy::text::FontSize::Px(40.0)
        );
        assert_eq!(
            app.world()
                .get::<bevy::text::TextBackgroundColor>(spans[0])
                .unwrap()
                .0,
            Color::srgba_u8(255, 235, 130, 160)
        );
        assert!(
            app.world()
                .get::<crate::render::text_wipe::TextOverline>(spans[0])
                .is_some()
        );

        // Verify span 1 ('i' -> "I"): smallcaps lowercase uppercases glyph text and scales to 32px
        assert_eq!(app.world().get::<TextSpan>(spans[1]).unwrap().0, "I");
        let bevy::text::FontSize::Px(sc_px) =
            app.world().get::<TextFont>(spans[1]).unwrap().font_size
        else {
            panic!("expected Px");
        };
        assert!((sc_px - 32.0).abs() < 1e-4, "expected 32.0px, got {sc_px}");
        // Original document.text preserves lowercase 'i' for dialogue/TTS/serialization
        assert_eq!(app.world().get::<RichTextSource>(root).unwrap().document.text, "Hi2x");

        // Verify span 2 ('2' superscript) & span 3 ('x' subscript) font sizes (0.7 * 40 = 28px)
        // and ruby reading font size (0.5 * 0.7 * 40 = 14px)
        for &sp in &[spans[2], spans[3]] {
            let bevy::text::FontSize::Px(px_val) =
                app.world().get::<TextFont>(sp).unwrap().font_size
            else {
                panic!("expected Px");
            };
            assert!((px_val - 28.0).abs() < 1e-4, "expected 28.0px, got {px_val}");
        }
        let bevy::text::FontSize::Px(ruby_px) =
            app.world().get::<TextFont>(labels[0]).unwrap().font_size
        else {
            panic!("expected Px");
        };
        assert!((ruby_px - 14.0).abs() < 1e-4, "expected 14.0px, got {ruby_px}");

        // Simulate shaped TextLayoutInfo at scale_factor = 1.5 (all glyphs initially at y = 45.0 physical = 30.0 logical)
        // alongside active Wipe reveal on character 3 ('2', section_index = 3) so we prove TextWipe & RubyLabel stay aligned!
        {
            use crate::{state::StoredValue, ui::ScreenNode};
            let screen = crate::script::ui::evaluate_ui_component_named_with_args(
                "memory://printer_wipe.hks",
                r#"box { text("x").reveal(dialogue.revealedCharacters) }"#,
                crate::UiContext::new(std::collections::BTreeMap::from([(
                    "dialogue".into(),
                    StoredValue::Map(std::collections::BTreeMap::from([(
                        "revealedCharacters".into(),
                        StoredValue::Int(2),
                    )])),
                )])),
                &Default::default(),
                &Default::default(),
                &[StoredValue::Map(Default::default())],
            )
            .unwrap();
            let ScreenNode::Text(t) = &screen.root_children()[0] else {
                panic!("expected text node");
            };
            let reveal_expr = t.layout.reactive_text_reveal.clone().expect("reveal expr");

            let mut dialogue_state = crate::scene::DialogueState::default();
            dialogue_state.effect.mode = crate::scene::dialogue::DialogueTextEffectMode::Wipe;
            dialogue_state.reveal = Some(crate::scene::dialogue::DialogueRevealState {
                spans: Vec::new(),
                total_chars: 4,
                next_index: 2,
                accumulator: 0.05,
                interval: 0.1,
                fade_seconds: 0.0,
                animation_id: None,
            });
            app.world_mut().insert_resource(dialogue_state);

            let mut rich = app.world_mut().get_mut::<RichTextSource>(root).unwrap();
            rich.count = Some(2);
            rich.previous_count = 2;
            rich.expression = Some(reveal_expr);

            let mut layout = app
                .world_mut()
                .get_mut::<bevy::text::TextLayoutInfo>(root)
                .unwrap();
            layout.scale_factor = 1.5;
            layout.glyphs = (1..=4)
                .map(|section_index| {
                    let mut g = glyph(section_index);
                    g.position = Vec2::new(section_index as f32 * 30.0, 45.0);
                    g
                })
                .collect();
            layout.run_geometry = (1..=4)
                .map(|section_index| bevy::text::RunGeometry {
                    section_index,
                    bounds: Rect::new(0.0, 30.0, 20.0, 60.0),
                    strikethrough_y: 45.0,
                    strikethrough_thickness: 2.0,
                    underline_y: 58.0,
                    underline_thickness: 2.0,
                })
                .collect();
        }

        app.update();

        // Check baseline offsets in RichGlyphs cache (physical pixels, scale = 1.5, base = 40px):
        // - section 1 ('H') & section 2 ('I'): dy = 0 -> y = 45.0
        // - section 3 ('2', -0.35em): dy = 40 * -0.35 * 1.5 = -21.0 -> y = 24.0
        // - section 4 ('x', +0.20em): dy = 40 * +0.20 * 1.5 = +12.0 -> y = 57.0
        let cache = app.world().get::<RichGlyphs>(root).unwrap();
        assert!((cache.glyphs[0].position.y - 45.0).abs() < 1e-4);
        assert!((cache.glyphs[1].position.y - 45.0).abs() < 1e-4);
        assert!((cache.glyphs[2].position.y - 24.0).abs() < 1e-4);
        assert!((cache.glyphs[3].position.y - 57.0).abs() < 1e-4);
        assert!((cache.decorations[2].bounds.min.y - 9.0).abs() < 1e-4);
        assert!((cache.decorations[3].underline_y - 70.0).abs() < 1e-4);

        // Verify TextWipe on section 3 ('2') uses the exact shifted y = 24.0 so extract_wipes matches!
        let wipe = app
            .world()
            .get::<crate::render::text_wipe::TextWipe>(root)
            .expect("active wipe on superscript glyph");
        assert_eq!(wipe.0.len(), 1);
        assert!((wipe.0[0].position.y - 24.0).abs() < 1e-4);
    }

    #[test]
    fn span_and_ruby_fonts_carry_explicit_wght_variations_and_preserve_bundled_handle_fallback() {
        use bevy::text::{FontSource, FontVariationTag, FontVariations};

        let regular_handle: Handle<Font> = Handle::default();
        let ui_fonts = crate::scene::UiFonts {
            regular: regular_handle.clone(),
            _fonts: vec![regular_handle.clone()],
        };
        let root_font = crate::scene::ui_text_font(&ui_fonts, 32.0);
        assert_eq!(
            root_font.font_variations,
            FontVariations::builder()
                .set(FontVariationTag::WEIGHT, 400.0)
                .build()
        );

        let doc = hiraku_text::parse(r#"A#strong[B]#family("思源黑体")[#ruby("じ")[字]]"#)
            .expect("parse rich text");

        let normal_span = span_font(&doc, 0, 'A', &root_font);
        assert_eq!(normal_span.weight, bevy::text::FontWeight::NORMAL);
        assert_eq!(
            normal_span.font_variations,
            FontVariations::builder()
                .set(FontVariationTag::WEIGHT, 400.0)
                .build()
        );

        let bold_span = span_font(&doc, 1, 'B', &root_font);
        assert_eq!(bold_span.weight, bevy::text::FontWeight::BOLD);
        assert_eq!(
            bold_span.font_variations,
            FontVariations::builder()
                .set(FontVariationTag::WEIGHT, 700.0)
                .build()
        );

        let fam_span = span_font(&doc, 2, '字', &root_font);
        assert_eq!(
            fam_span.font,
            FontSource::List(vec![
                FontSource::Family("思源黑体".into()),
                FontSource::Handle(regular_handle.clone()),
            ])
        );
        assert_eq!(
            fam_span.font_variations,
            FontVariations::builder()
                .set(FontVariationTag::WEIGHT, 400.0)
                .build()
        );

        let ruby = ruby_font(&doc, &doc.ruby[0], &root_font);
        assert_eq!(
            ruby.font,
            FontSource::List(vec![
                FontSource::Family("思源黑体".into()),
                FontSource::Handle(regular_handle),
            ])
        );
        assert_eq!(
            ruby.font_variations,
            FontVariations::builder()
                .set(FontVariationTag::WEIGHT, 400.0)
                .build()
        );
    }
}
