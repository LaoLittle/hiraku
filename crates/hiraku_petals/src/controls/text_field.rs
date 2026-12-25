//! Single-line and multi-line text inputs with placeholder synchronization and focus-aware commits.

use bevy::{
    input_focus::{InputFocus, tab_navigation::TabIndex},
    prelude::*,
    text::{EditableText, LineBreak, TextCursorStyle, TextEditChange},
    ui_widgets::TextInput,
};

use super::helpers::{frame, label, visible, widget_font};
use crate::theme::{BODY_SIZE, GAP, TextToken, WidgetStyle};

/// Tracks last committed value and pending programmatic seeds to avoid echo loops.
#[derive(Component, Clone, Debug, Default)]
pub struct FieldSync {
    pub last_committed: String,
    pub pending_seed: Option<String>,
}

/// Emitted on a text field entity when user edits produce a new value while focused.
#[derive(EntityEvent, Clone, Debug)]
pub struct TextFieldCommitted {
    #[event_target]
    pub entity: Entity,
    pub value: String,
}

/// Links a text field to its placeholder overlay entity.
#[derive(Component, Clone, Copy)]
pub struct TextField {
    pub placeholder: Entity,
}

/// Seeds an unfocused text field without disrupting line limits or font settings.
pub fn seed_text_field(
    editable: &mut EditableText,
    sync: &mut FieldSync,
    new_value: impl Into<String>,
) {
    let value = new_value.into();
    if editable.is_composing() {
        return;
    }
    if editable.value().to_string() != value {
        editable.pending_edits.clear();
        editable.pending_paste = None;
        editable.editor_mut().set_text(&value);
        sync.pending_seed = Some(value.clone());
    }
    sync.last_committed = value;
}

/// Returns `Some(current)` only when a focused, non-composing edit changed the field's text.
pub fn should_emit_text_edit(
    target: Entity,
    editable: &EditableText,
    sync: &mut FieldSync,
    focus: &InputFocus,
) -> Option<String> {
    if editable.is_composing() {
        return None;
    }
    let current = editable.value().to_string();
    if sync.pending_seed.take().as_ref() == Some(&current)
        || focus.get() != Some(target)
        || current == sync.last_committed
    {
        return None;
    }
    sync.last_committed.clone_from(&current);
    Some(current)
}

/// Spawns a single-line text input under `parent`.
pub fn spawn_text_field(
    world: &mut World,
    parent: Entity,
    initial: &str,
    placeholder: &str,
    mono: bool,
) -> Entity {
    spawn_input(world, parent, initial, placeholder, mono, None)
}

/// Spawns a wrapping multi-line text input under `parent`.
pub fn spawn_multiline_text_field(
    world: &mut World,
    parent: Entity,
    initial: &str,
    placeholder: &str,
    max_visible_lines: usize,
) -> Entity {
    spawn_input(
        world,
        parent,
        initial,
        placeholder,
        false,
        Some(max_visible_lines),
    )
}

/// Low-level input spawner shared by single-line and multi-line text fields.
pub fn spawn_input(
    world: &mut World,
    parent: Entity,
    initial: &str,
    placeholder: &str,
    mono: bool,
    lines: Option<usize>,
) -> Entity {
    let mut editable = EditableText::new(initial);
    editable.allow_newlines = lines.is_some();
    editable.visible_lines = Some(lines.unwrap_or(1).max(1) as f32);
    let font = widget_font(world, mono, BODY_SIZE);
    let input = world
        .spawn((
            ChildOf(parent),
            Node {
                flex_grow: 1.,
                min_width: px(32),
                min_height: px(26),
                overflow: Overflow::clip(),
                ..frame()
            },
            TextInput,
            editable,
            TextCursorStyle::default(),
            font,
            TextLayout {
                linebreak: if lines.is_some() {
                    LineBreak::WordOrCharacter
                } else {
                    LineBreak::NoWrap
                },
                ..default()
            },
            TabIndex(0),
            FieldSync {
                last_committed: initial.into(),
                pending_seed: None,
            },
            WidgetStyle {
                text: Some(TextToken::Primary),
                ..WidgetStyle::input_field(!initial.is_empty())
            },
        ))
        .observe(on_change)
        .id();
    let hint = label(world, input, placeholder, TextToken::Placeholder);
    world.entity_mut(hint).insert(Node {
        position_type: PositionType::Absolute,
        left: px(GAP),
        top: px(4),
        display: visible(initial.is_empty()),
        ..default()
    });
    world
        .entity_mut(input)
        .insert(TextField { placeholder: hint });
    input
}

fn on_change(
    ev: On<TextEditChange>,
    mut fields: Query<(&EditableText, &mut FieldSync)>,
    focus: Res<InputFocus>,
    mut commands: Commands,
) {
    let target = ev.event_target();
    if let Ok((text, mut sync)) = fields.get_mut(target)
        && let Some(value) = should_emit_text_edit(target, text, &mut sync, &focus)
    {
        commands.trigger(TextFieldCommitted {
            entity: target,
            value,
        });
    }
}

/// Keeps placeholder nodes hidden whenever their paired [`EditableText`] is non-empty.
pub fn sync_placeholders(
    fields: Query<(&EditableText, &TextField), Changed<EditableText>>,
    mut nodes: Query<&mut Node>,
) {
    for (text, field) in &fields {
        if let Ok(mut node) = nodes.get_mut(field.placeholder) {
            node.display = visible(text.value().to_string().is_empty());
        }
    }
}
