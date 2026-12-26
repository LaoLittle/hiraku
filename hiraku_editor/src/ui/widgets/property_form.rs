use super::property_input::{
    MountedInput, is_mounted_input_active, reconcile_inputs, update_input_binding,
};
use super::*;
use crate::model::{DurationUnit, PointKind, ValueSourceMode};
use bevy::{input_focus::InputFocus, text::EditableText};
use hiraku_engine::authoring::AssetHint;
use std::{collections::HashMap, fmt::Debug, hash::Hash};

pub trait PropertyKey: Clone + Eq + Hash + Debug + Send + Sync + 'static {}
impl<K: Clone + Eq + Hash + Debug + Send + Sync + 'static> PropertyKey for K {}

#[derive(Clone, Debug)]
pub struct PropertyForm<K> {
    pub sections: Vec<PropertySection<K>>,
}
#[derive(Clone, Debug)]
pub struct PropertySection<K> {
    pub id: &'static str,
    pub title: Option<String>,
    pub collapsible: Option<bool>,
    pub rows: Vec<PropertyRow<K>>,
}
#[derive(Clone, Debug)]
pub struct PropertyRow<K> {
    pub key: K,
    pub label: String,
    pub control: PropertyControl,
    pub state: PropertyState,
    pub quick_picks: Vec<QuickPickItem>,
    pub notice: Option<InlineNoticeSpec>,
}
#[derive(Component, Clone, Debug)]
pub struct PropertyState {
    pub enabled: bool,
    pub read_only: bool,
    pub pinned_unset: bool,
    pub validation: ValidationState,
    pub help_text: Option<String>,
}
impl Default for PropertyState {
    fn default() -> Self {
        Self {
            enabled: true,
            read_only: false,
            pinned_unset: false,
            validation: ValidationState::Valid,
            help_text: None,
        }
    }
}
#[derive(Component, Clone, Debug, Default, PartialEq, Eq)]
pub struct AutocompleteContext {
    pub scope: String,
    pub suggestions: Vec<String>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoolToggleStyle {
    Checkbox,
    PillSwitch,
}
#[derive(Clone, Debug)]
pub enum PropertyControl {
    Text {
        value: String,
        mono: bool,
        placeholder: String,
        autocomplete: Option<AutocompleteContext>,
    },
    MultilineText {
        value: String,
        max_visible_lines: usize,
        placeholder: String,
    },
    Number {
        raw_text: String,
        allow_float: bool,
        min: Option<f64>,
        max: Option<f64>,
        step: Option<f64>,
    },
    BoolToggle {
        checked: bool,
        style: BoolToggleStyle,
    },
    SegmentedEnum {
        selected: String,
        options: Vec<SegmentOption>,
    },
    NullableToggle {
        is_null_or_omitted: bool,
        active_label: String,
        null_label: String,
    },
    Picker {
        current: String,
        placeholder: String,
        kind: PickerKind,
    },
    DurationField {
        magnitude: String,
        unit: DurationUnit,
    },
    Point2DField {
        kind: PointKind,
        x: String,
        y: String,
    },
    RgbaColorField {
        channels: [String; 4],
        has_alpha: bool,
        is_byte_range: bool,
        preview: [f32; 4],
        channel_mask: u8,
    },
    ExprOrLiteral {
        mode: ValueSourceMode,
        inner: Box<PropertyControl>,
        raw_expr: String,
    },
    ReadOnly {
        text: String,
        mono: bool,
    },
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PickerKind {
    Asset(AssetHint),
    ProfileKey,
    SaveSlot,
    ScriptModule { include_ui: bool },
    UiScreen { allow_roles: bool },
    TrackedHandle { builder_type: String },
    ProjectFunction { return_filter: Option<Vec<String>> },
    TaskProducer,
    EnumVariants { enum_names: Vec<String> },
}

#[derive(Component, Clone, Debug)]
pub struct PropertyBinding<K: Send + Sync + 'static> {
    pub form_root: Entity,
    pub form_generation: u64,
    pub key: K,
}
#[derive(EntityEvent, Clone, Debug)]
pub struct PropertyEdited<K: Send + Sync + 'static> {
    #[event_target]
    pub entity: Entity,
    pub source_control: Entity,
    pub form_generation: u64,
    pub key: K,
    pub edit: PropertyEdit,
    pub committed: bool,
    pub cancelled: bool,
}
#[derive(EntityEvent, Clone, Debug)]
pub struct PropertyPickerRequested<K: Send + Sync + 'static> {
    #[event_target]
    pub entity: Entity,
    pub anchor: Entity,
    pub key: K,
    pub kind: PickerKind,
    pub current: String,
}
#[derive(Clone, Debug, PartialEq)]
pub enum PropertyEdit {
    Text(String),
    Bool(bool),
    Select(String),
    NullableSet(bool),
    SourceMode(ValueSourceMode),
    DurationUnit(DurationUnit),
    PointKind(PointKind),
    PointAxis { is_y: bool, text: String },
    RgbaChannel { index: usize, text: String },
    RgbaPreset([f32; 4]),
    RgbaMasked { rgba: [f32; 4], changed_mask: u8 },
    QuickPick(String),
    ResetOptional,
}

#[derive(Component)]
pub struct PropertyFormState<K: PropertyKey> {
    pub sections: HashMap<&'static str, SectionParts>,
    pub rows: HashMap<K, Entity>,
    pub form_generation: u64,
}
impl<K: PropertyKey> Default for PropertyFormState<K> {
    fn default() -> Self {
        Self {
            sections: HashMap::new(),
            rows: HashMap::new(),
            form_generation: 0,
        }
    }
}

#[derive(Component)]
struct MountedRow {
    control: PropertyControl,
    inputs: Vec<MountedInput>,
    notice: Option<Entity>,
    quick: Option<Entity>,
    items: Vec<QuickPickItem>,
}

fn same_shape(a: &PropertyControl, b: &PropertyControl) -> bool {
    use PropertyControl::*;
    match (a, b) {
        (
            ExprOrLiteral {
                mode: m, inner: i, ..
            },
            ExprOrLiteral {
                mode: n, inner: j, ..
            },
        ) => m == n && same_shape(i, j),
        (
            RgbaColorField {
                has_alpha: a,
                channel_mask: ma,
                ..
            },
            RgbaColorField {
                has_alpha: b,
                channel_mask: mb,
                ..
            },
        ) => a == b && ma == mb,
        _ => std::mem::discriminant(a) == std::mem::discriminant(b),
    }
}

fn is_pending_target_active(world: &World, target: Entity, focused: Option<Entity>) -> bool {
    if focused == Some(target) || is_scalar_input_active(world, target) {
        return true;
    }
    world.get_resource::<OverlayStack>().is_some_and(|stack| {
        stack.entries.iter().any(|entry| {
            world
                .get::<Overlay>(entry.entity)
                .is_some_and(|ov| ov.anchor == target)
        })
    })
}

fn active_entity_in_row(world: &World, row_entity: Entity, focus: Option<Entity>) -> Option<Entity> {
    if let Some(f) = focus
        && is_within(world, f, row_entity)
    {
        return Some(f);
    }
    world
        .get::<MountedRow>(row_entity)
        .and_then(|mounted| mounted.inputs.iter().find_map(|inp| is_mounted_input_active(world, inp)))
}

type Retry = Box<dyn FnOnce(&mut World) + Send + Sync>;
#[derive(Component)]
pub(super) struct PendingForm {
    focus: Entity,
    retry: Retry,
}
pub(super) fn retry_after_blur(
    forms: Query<(Entity, &PendingForm)>,
    focus: Res<InputFocus>,
    mut commands: Commands,
) {
    let focused = focus.get();
    for (root, pending) in &forms {
        let target = pending.focus;
        if focused != Some(target) {
            commands.queue(move |world: &mut World| {
                let cur_focus = world.get_resource::<InputFocus>().and_then(InputFocus::get);
                if is_pending_target_active(world, target, cur_focus) {
                    return;
                }
                if let Ok(mut entity) = world.get_entity_mut(root)
                    && let Some(pending) = entity.take::<PendingForm>()
                {
                    (pending.retry)(world);
                }
            });
        }
    }
}

fn order(world: &mut World, parent: Entity, children: &[Entity]) {
    if world
        .get::<Children>(parent)
        .is_none_or(|current| current.as_ref() != children)
    {
        world.entity_mut(parent).replace_children(children);
    }
}

/// The root owns its section children. Keys are unique across the entire form.
/// Entity observers bind each control, so no per-key plugin registration is needed.
pub fn mount_or_reconcile_property_form<K: PropertyKey>(
    world: &mut World,
    form_root: Entity,
    form_generation: u64,
    form: PropertyForm<K>,
) {
    let focus = world
        .get_resource::<InputFocus>()
        .and_then(InputFocus::get)
        .filter(|e| world.get::<EditableText>(*e).is_some());
    let mut old = world
        .entity_mut(form_root)
        .take::<PropertyFormState<K>>()
        .unwrap_or_default();
    world.entity_mut(form_root).remove::<PendingForm>();
    let mut state = PropertyFormState {
        form_generation,
        ..default()
    };
    let mut sections = vec![];
    let mut deferred_target = None;
    for section in &form.sections {
        let parts = old.sections.remove(section.id).unwrap_or_else(|| {
            spawn_collapsible_section(
                world,
                form_root,
                section.id,
                "",
                section.collapsible.unwrap_or(true),
            )
        });
        world.get_mut::<Text>(parts.title).unwrap().0 = section.title.clone().unwrap_or_default();
        let collapsible = section.collapsible.is_some();
        world.get_mut::<Node>(parts.header).unwrap().display =
            visible(collapsible || section.title.is_some());
        world.get_mut::<Node>(parts.arrow).unwrap().display = visible(collapsible);
        set_disabled(world, parts.header, !collapsible);
        if !collapsible {
            world
                .get_mut::<CollapsibleSection>(parts.root)
                .unwrap()
                .expanded = true;
            world.get_mut::<Node>(parts.body).unwrap().display = Display::Flex;
        }
        sections.push(parts.root);
        state.sections.insert(section.id, parts);
        let mut rows = vec![];
        for spec in &section.rows {
            let mut existing = old.rows.remove(&spec.key);
            let mut postpone = false;
            if let Some(e) = existing
                && !same_shape(&world.get::<MountedRow>(e).unwrap().control, &spec.control)
            {
                if let Some(active) = active_entity_in_row(world, e, focus) {
                    postpone = true;
                    deferred_target = Some(active);
                } else {
                    world.despawn(e);
                    existing = None;
                }
            }
            let row = existing
                .map(|e| *world.get::<FormRow>(e).unwrap())
                .unwrap_or_else(|| {
                    spawn_form_row(
                        world,
                        parts.body,
                        &spec.label,
                        FormRowLayout::Horizontal,
                        None,
                        true,
                        &spec.state.validation,
                    )
                });
            let binding = PropertyBinding {
                form_root,
                form_generation,
                key: spec.key.clone(),
            };
            refresh_row(world, row, spec, binding, postpone);
            rows.push(row.root);
            state.rows.insert(spec.key.clone(), row.root);
        }
        order(world, parts.body, &rows);
    }
    for (key, e) in old.rows {
        if let Some(active) = active_entity_in_row(world, e, focus) {
            deferred_target = Some(active);
            world.entity_mut(form_root).add_child(e);
            sections.push(e);
            state.rows.insert(key, e);
        } else {
            world.despawn(e);
        }
    }
    for parts in old.sections.into_values() {
        world.despawn(parts.root);
    }
    order(world, form_root, &sections);
    world.entity_mut(form_root).insert(state);
    if let Some(active) = deferred_target {
        world.entity_mut(form_root).insert(PendingForm {
            focus: active,
            retry: Box::new(move |world| {
                mount_or_reconcile_property_form(world, form_root, form_generation, form)
            }),
        });
    }
}

fn refresh_row<K: PropertyKey>(
    world: &mut World,
    row: FormRow,
    spec: &PropertyRow<K>,
    binding: PropertyBinding<K>,
    postpone: bool,
) {
    let mut mounted = world
        .entity_mut(row.root)
        .take::<MountedRow>()
        .unwrap_or_else(|| MountedRow {
            control: spec.control.clone(),
            inputs: vec![],
            notice: None,
            quick: None,
            items: vec![],
        });
    world
        .get_mut::<Text>(row.label)
        .unwrap()
        .0
        .clone_from(&spec.label);
    world.get_mut::<Text>(row.description).unwrap().0 =
        spec.state.help_text.clone().unwrap_or_default();
    let mut state = spec.state.clone();
    if state.validation == ValidationState::Valid {
        state.validation = match &spec.control {
            PropertyControl::Number {
                raw_text,
                allow_float,
                min,
                max,
                ..
            } => validate_number_raw(raw_text, *allow_float, *min, *max),
            PropertyControl::DurationField { magnitude, .. } => {
                validate_number_raw(magnitude, true, Some(0.0), None)
            }
            PropertyControl::Point2DField { x, y, .. } => {
                let vx = validate_number_raw(x, true, None, None);
                if vx != ValidationState::Valid {
                    vx
                } else {
                    validate_number_raw(y, true, None, None)
                }
            }
            PropertyControl::RgbaColorField {
                channels,
                has_alpha,
                is_byte_range,
                channel_mask,
                ..
            } => {
                let max = if *is_byte_range { 255.0 } else { 1.0 };
                channels
                    .iter()
                    .enumerate()
                    .take(if *has_alpha { 4 } else { 3 })
                    .filter(|(idx, _)| (*channel_mask & (1u8 << *idx)) != 0)
                    .map(|(_, c)| validate_number_raw(c, !*is_byte_range, Some(0.0), Some(max)))
                    .find(|v| *v != ValidationState::Valid)
                    .unwrap_or(ValidationState::Valid)
            }
            _ => ValidationState::Valid,
        };
    }
    update_validation(world, row, &state.validation);
    if !postpone {
        reconcile_inputs(
            world,
            row.control,
            &spec.control,
            &state,
            &binding,
            &mut mounted.inputs,
        );
        mounted.control = spec.control.clone();
    } else {
        for input in &mounted.inputs {
            update_input_binding(world, input, &binding);
        }
    }
    if mounted.quick.is_some() && mounted.items != spec.quick_picks {
        world.despawn(mounted.quick.take().unwrap());
    }
    if !spec.quick_picks.is_empty() {
        let group = *mounted.quick.get_or_insert_with(|| {
            let group = spawn_quick_pick_chips(world, row.root, &spec.quick_picks);
            world
                .entity_mut(group)
                .observe(property_input::quick_pick::<K>);
            group
        });
        world.entity_mut(group).insert(binding.clone());
        for e in world.get::<Children>(group).unwrap().to_vec() {
            set_disabled(world, e, !state.enabled || state.read_only);
        }
    }
    mounted.items.clone_from(&spec.quick_picks);
    if mounted
        .notice
        .and_then(|e| world.get::<InlineNoticeSpec>(e))
        != spec.notice.as_ref()
    {
        if let Some(e) = mounted.notice.take() {
            world.despawn(e);
        }
        mounted.notice = spec
            .notice
            .clone()
            .map(|notice| spawn_inline_notice(world, row.root, notice));
    }
    world.entity_mut(row.root).insert((mounted, state, binding));
}
