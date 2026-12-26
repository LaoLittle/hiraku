//! Tier-5 Safe Read-Only / Jump-to-Source Fallback Drawer (Astra Architecture Review §9.1, §10.2, §13).
//!
//! Protects unregistered external plugin `custom_drawer` widgets, unresolved schema references,
//! and complex uneditable expressions by rendering a read-only source preview badge and a
//! `Jump to Source` action button — NEVER spawning an editable text field that could destructively
//! flatten or overwrite authored source code!

use bevy::{prelude::*, ui::InteractionDisabled, ui_widgets::Activate};
use hiraku_petals::{
    BorderToken, Icon, PetalsPalette, PillBadgeSpec, PillTone, SMALL_SIZE, SurfaceToken,
    TextToken, WidgetStyle,
    controls::helpers::{button, frame, glyph, horizontal, label, widget_font},
    paint_widget_styles, spawn_pill_badge,
};

use crate::model::universal_inspector::ReadValue;

use super::super::context::{
    UniversalControlBinding, UniversalJumpToSourceRequested, UniversalRowSpec, UniversalTooltip,
    format_literal_for_display,
};
use super::super::registry::FallbackReason;

/// Marker component placed on a mounted Tier-5 safe fallback container so tests and hosts can
/// inspect the exact [`FallbackReason`] and confirm source protection.
#[derive(Component, Clone, Debug, PartialEq, Eq)]
pub struct Tier5SafeFallbackWidget {
    pub reason: FallbackReason,
    pub preview_text: String,
}

/// Marker placed on the `Jump to Source` button inside a [`Tier5SafeFallbackWidget`].
#[derive(Component, Default, Clone, Copy, Debug)]
pub struct Tier5JumpToSourceButton;

#[derive(Component, Clone, Debug)]
struct MountedFallbackParts {
    container: Entity,
    preview_label: Entity,
    reason_badge: Entity,
    jump_btn: Entity,
}

pub fn mount_or_reconcile_tier5_fallback(
    world: &mut World,
    slot: Entity,
    reason: &FallbackReason,
    spec: &UniversalRowSpec,
    binding: &UniversalControlBinding,
) {
    let preview_text = summarize_readonly_value(&spec.snapshot.value);
    let (badge_text, tooltip_text) = match reason {
        FallbackReason::UnregisteredCustomDrawer(id) => (
            format!("Plugin Drawer: {id}"),
            format!(
                "Custom drawer `{id}` is not registered in this editor; shown read-only so plugin source is never overwritten."
            ),
        ),
        FallbackReason::UnresolvedSchema(schema_id) => (
            format!("Unresolved: {schema_id}"),
            format!(
                "Schema `{schema_id}` is not loaded; shown read-only to protect authored source."
            ),
        ),
        FallbackReason::ComplexUneditableExpression(msg) => (
            "Read-Only Expr".to_string(),
            format!("Complex source expression protected from destructive rewrite: {msg}"),
        ),
    };

    let palette = world
        .get_resource::<PetalsPalette>()
        .copied()
        .unwrap_or_default();

    let parts = if let Some(existing) = world.get::<MountedFallbackParts>(slot).cloned()
        && world.get_entity(existing.container).is_ok()
    {
        existing
    } else {
        let container = world
            .spawn((
                ChildOf(slot),
                Node {
                    flex_grow: 1.0,
                    min_width: px(0.0),
                    flex_wrap: FlexWrap::Wrap,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    ..frame()
                },
                WidgetStyle::frame(SurfaceToken::Card, BorderToken::Card),
            ))
            .id();

        let left = world
            .spawn((
                ChildOf(container),
                Node {
                    flex_grow: 1.0,
                    min_width: px(0.0),
                    flex_wrap: FlexWrap::Wrap,
                    ..horizontal()
                },
            ))
            .id();
        glyph(world, left, Icon::Lock, TextToken::Muted);
        let preview_label = label(world, left, &preview_text, TextToken::Primary);
        let preview_font = widget_font(world, true, SMALL_SIZE);
        world.entity_mut(preview_label).insert(preview_font);

        let reason_badge = spawn_pill_badge(
            world,
            left,
            PillBadgeSpec {
                label: badge_text.clone(),
                icon: None,
                tone: PillTone::Warning,
                mono: true,
            },
        );

        let jump_btn = button(world, container, false, false);
        world
            .entity_mut(jump_btn)
            .insert((
                Tier5JumpToSourceButton,
                UniversalTooltip("Jump to exact source location".into()),
            ));
        glyph(world, jump_btn, Icon::FileCode, TextToken::Accent);
        let jump_lbl = label(world, jump_btn, "Source", TextToken::Accent);
        let jump_font = widget_font(world, false, SMALL_SIZE);
        world.entity_mut(jump_lbl).insert(jump_font);

        world.entity_mut(jump_btn).observe(
            |ev: On<Activate>,
             q: Query<&UniversalControlBinding, Without<InteractionDisabled>>,
             mut commands: Commands| {
                if let Ok(b) = q.get(ev.entity) {
                    commands.trigger(UniversalJumpToSourceRequested {
                        entity: b.form_root,
                        address: b.address.clone(),
                        anchor: b.anchor.clone(),
                    });
                }
            },
        );

        let created = MountedFallbackParts {
            container,
            preview_label,
            reason_badge,
            jump_btn,
        };
        world.entity_mut(slot).insert(created.clone());
        created
    };

    if let Some(mut txt) = world.get_mut::<Text>(parts.preview_label) {
        txt.0.clone_from(&preview_text);
    }
    if let Some(children) = world.get::<Children>(parts.reason_badge).map(|c| c.to_vec()) {
        for ch in children {
            if let Some(mut t) = world.get_mut::<Text>(ch) {
                t.0.clone_from(&badge_text);
            }
        }
    }
    world.entity_mut(parts.container).insert((
        Tier5SafeFallbackWidget {
            reason: reason.clone(),
            preview_text,
        },
        UniversalTooltip(tooltip_text),
    ));
    world.entity_mut(parts.jump_btn).insert(binding.clone());
    paint_widget_styles(world, parts.container, &palette);
}

fn summarize_readonly_value(value: &ReadValue) -> String {
    match value {
        ReadValue::Literal {
            raw_spelling: Some(raw),
            ..
        } if !raw.trim().is_empty() => raw.clone(),
        ReadValue::Literal { value: lit, .. } => {
            format_literal_for_display(lit, hiraku_schema::ExpressionMode::Immediate)
        }
        ReadValue::Driven { expr_source, .. } => format!("fx({expr_source})"),
        ReadValue::Composite { channels } => {
            let parts: Vec<String> = channels
                .iter()
                .map(|ch| match ch {
                    crate::model::universal_inspector::ChannelRead::Literal {
                        raw_spelling,
                        ..
                    } => raw_spelling.clone(),
                    crate::model::universal_inspector::ChannelRead::Driven {
                        expr_source, ..
                    } => format!("fx:{expr_source}"),
                    crate::model::universal_inspector::ChannelRead::Omitted { .. } => "_".into(),
                    crate::model::universal_inspector::ChannelRead::Mixed => "—".into(),
                    crate::model::universal_inspector::ChannelRead::Invalid { raw_text } => {
                        raw_text.clone()
                    }
                })
                .collect();
            format!("({})", parts.join(", "))
        }
        ReadValue::Omitted {
            effective_default: Some(def),
        } => format!(
            "default({})",
            format_literal_for_display(def, hiraku_schema::ExpressionMode::Immediate)
        ),
        ReadValue::Omitted {
            effective_default: None,
        } => "<unset>".into(),
        ReadValue::Mixed => "—".into(),
        ReadValue::Invalid { raw_text, message } => {
            if !raw_text.trim().is_empty() {
                raw_text.clone()
            } else {
                format!("<{message}>")
            }
        }
    }
}
