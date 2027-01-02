//! Model-owned controls. Picking edits transient interaction state, never the
//! script model. Only a callback can accept a proposed value.
use crate::scene::{BTreeMap, OverlayUiState, PointerButton, ScreenUiNode, ScreenUiState, ScreenUiToggle, ScriptRuntimeState, StoredValue, UiFonts, UiModels, color_from_rgba, find_component_ancestor, ui_text_font};
#[cfg(test)]
use crate::scene::{ScreenNode, ScriptRequestId, TermCatalog, TextureCatalog};
use bevy::prelude::*;

use crate::input::{HirakuTextFocus, HirakuTextInput};
use crate::ui::{InputKind, InputNode, UiCallback};
use bevy::picking::pointer::{PointerAction, PointerId, PointerInput};
use bevy::ui_widgets::Button;
use hiraku_script::Value;

/// Transient state belonging to one mounted UI, never to the story snapshot.
#[derive(Component, Default)]
pub(crate) struct UiLocalState(pub(crate) BTreeMap<String, Value>);

#[derive(Component)]
pub(crate) struct ToggleCallback {
    pub(crate) root: Entity,
    pub(crate) enabled: bool,
    pub(crate) enabled_binding: Option<crate::ui::PropertyComputation>,
    pub(crate) callback: Option<UiCallback>,
    pub(crate) binding: Option<crate::ui::PropertyComputation>,
    pub(crate) revision: u64,
    pub(crate) story_revision: Option<hiraku_script::GlobalRevision>,
    pub(crate) had_local_state: bool,
}

/// Refresh only inputs read by this property, never the entire story namespace.
fn refresh_widget_binding(
    binding: &mut crate::ui::PropertyComputation,
    story: Option<&crate::script::story::StoryRuntime>,
    local: Option<&UiLocalState>,
    globals_changed: bool,
    models: &UiModels,
) -> Result<bool, crate::script::ui::UiVmError> {
    let mut changed = false;
    if globals_changed {
        for name in &binding.dependencies {
            let value = if let Some(value) = local.and_then(|local| local.0.get(name)) {
                Some(value.clone())
            } else if let Some(story) = story {
                story.export_global(name).map_err(|error| crate::script::ui::UiVmError::Runtime(error.to_string()))?
            } else {
                None
            };
            if let Some(value) = value
                && binding.globals.get(name) != Some(&value)
            {
                binding.globals.insert(name.clone(), value);
                changed = true;
            }
        }
    }
    Ok(crate::script::ui::refresh_ui_property_models(binding, models) || changed)
}

pub(crate) fn sync_toggles(
    mut commands: Commands,
    evaluator: Local<crate::script::ui::UiPropertyEvaluator>,
    local_states: Query<Ref<UiLocalState>>,
    runtime: Res<ScriptRuntimeState>,
    models: Res<UiModels>,
    mut toggles: Query<(
        Entity,
        &mut ToggleCallback,
        &mut ScreenUiToggle,
        &mut ImageNode,
        &mut Node,
    )>,
) {
    let story = runtime.story();
    let story_revision = story.map(crate::script::story::StoryRuntime::globals_revision);
    for (entity, mut model, mut toggle, mut image, mut node) in &mut toggles {
        let local = local_states.get(model.root).ok();
        let first = model.revision == u64::MAX;
        let globals_changed = first
            || model.story_revision != story_revision
            || model.had_local_state != local.is_some()
            || local.as_ref().is_some_and(|local| local.is_changed());
        if !globals_changed && model.revision == models.revision() {
            continue;
        }
        model.revision = models.revision();
        model.story_revision = story_revision;
        model.had_local_state = local.is_some();
        if let Some(binding) = model.enabled_binding.as_mut() {
            let result = refresh_widget_binding(
                binding, story, local.as_deref(), globals_changed, &models,
            ).and_then(|changed| {
                if first || changed {
                    evaluator.evaluate(binding, &models).map(Some)
                } else {
                    Ok(None)
                }
            });
            match result {
                    Ok(Some(Value::Bool(enabled))) => {
                        if model.enabled != enabled {
                            model.enabled = enabled;
                            if enabled {
                                commands
                                    .entity(entity)
                                    .try_remove::<bevy::ui::InteractionDisabled>();
                            } else {
                                commands
                                    .entity(entity)
                                    .try_insert(bevy::ui::InteractionDisabled);
                            }
                        }
                    }
                    Ok(None) => {}
                    result => {
                        let message = match result {
                            Ok(Some(_)) => crate::script::ui::UiVmError::Invalid("toggle enabled state requires Bool".into()),
                            Ok(None) => unreachable!("unchanged binding handled above"),
                            Err(error) => error,
                        };
                        message.report_property("toggle enabled state failed");
                        model.enabled = false;
                        commands
                            .entity(entity)
                            .try_insert(bevy::ui::InteractionDisabled);
                    }
                }
        }
        let Some(binding) = model.binding.as_mut() else {
            continue;
        };
        let result = refresh_widget_binding(
            binding, story, local.as_deref(), globals_changed, &models,
        ).and_then(|changed| {
            if first || changed {
                evaluator.evaluate(binding, &models).map(Some)
            } else {
                Ok(None)
            }
        });
        match result {
            Ok(Some(Value::Bool(checked))) if checked != toggle.checked => {
                toggle.checked = checked;
                if checked {
                    image.image = toggle.checked_texture.clone();
                    image.texture_atlas = toggle.checked_atlas.clone();
                    image.rect = toggle.checked_rect;
                    *node = toggle.checked_node.clone();
                } else {
                    image.image = toggle.unchecked_texture.clone();
                    image.texture_atlas = toggle.unchecked_atlas.clone();
                    image.rect = toggle.unchecked_rect;
                    *node = toggle.unchecked_node.clone();
                }
            }
            Ok(None | Some(Value::Bool(_))) => {}
            Ok(Some(value)) => crate::script::report_ui_value_error("UI toggle value", "Bool", &value),
            Err(error) => {
                error.report_property("toggle value failed");
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum UiCallbackKind {
    /// Player input; dropped while story input is disabled.
    Input,
    /// Physical boundary crossing; retain the edge if a prior callback suspends.
    Hover(crate::ui::UiNodeOrigin, usize),
    Release,
    /// `.after` timers and `onUpdate`; postponed by gates, never dropped.
    Scheduled,
}

#[derive(Clone, Message)]
pub(crate) struct UiCallbackRequest {
    pub(crate) entity: Entity,
    pub(crate) root: Entity,
    pub(crate) callback: UiCallback,
    pub(crate) arguments: Vec<Value>,
    pub(crate) kind: UiCallbackKind,
}

#[derive(Component)]
pub(crate) struct InputControl {
    entity: Entity,
    pub(crate) root: Entity,
    pub(crate) spec: InputNode,
    label: Entity,
    fill: Option<Entity>,
    thumb: Option<Entity>,
    edit: TextEdit,
    pub(crate) drag: Option<PointerId>,
    proposal: Option<f64>,
    pre_drag_value: Option<f64>,
    rendered_revision: u64,
    rendered_story_revision: Option<hiraku_script::GlobalRevision>,
    had_local_state: bool,
}

#[cfg(test)]
impl InputControl {
    pub(crate) fn test_slider(entity: Entity, enabled: bool) -> Self {
        Self {
            entity,
            root: entity,
            spec: InputNode {
                slider_skin: None,
                kind: InputKind::Slider {
                    min: 0.0,
                    max: 1.0,
                    vertical: false,
                },
                value: StoredValue::Float(0.5),
                enabled,
                reactive_enabled: None,
                layout: crate::ui::ScreenLayout::default(),
                text_size: None,
                text_color: None,
                background: None,
                reactive_value: None,
                on_change: None,
                on_commit: None,
            },
            label: entity,
            fill: None,
            thumb: None,
            edit: TextEdit::default(),
            drag: None,
            proposal: None,
            pre_drag_value: None,
            rendered_revision: u64::MAX,
            rendered_story_revision: None,
            had_local_state: false,
        }
    }
}

#[derive(Default, Debug)]
struct TextEdit {
    text: String,
    cursor: usize,
    select_all: bool,
    preedit: String,
}

impl TextEdit {
    fn set(&mut self, text: &str) {
        if self.text != text {
            self.text = text.to_owned();
            self.cursor = self.cursor.min(text.len());
            while !text.is_char_boundary(self.cursor) {
                self.cursor -= 1;
            }
            self.select_all = false;
        }
    }

    fn apply(&mut self, input: &HirakuTextInput) -> bool {
        let before = self.text.clone();
        let previous = self.text[..self.cursor]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i);
        let next = self.text[self.cursor..]
            .chars()
            .next()
            .map_or(self.cursor, |c| self.cursor + c.len_utf8());
        match input {
            HirakuTextInput::Insert(value) => {
                let value: String = value.chars().filter(|c| !c.is_control()).collect();
                if value.is_empty() {
                    return false;
                }
                if self.select_all {
                    self.text.clear();
                    self.cursor = 0;
                }
                self.text.insert_str(self.cursor, &value);
                self.cursor += value.len();
                self.select_all = false;
                self.preedit.clear();
            }
            HirakuTextInput::Backspace | HirakuTextInput::Delete if self.select_all => {
                self.text.clear();
                self.cursor = 0;
                self.select_all = false;
            }
            HirakuTextInput::Backspace => {
                self.text.replace_range(previous..self.cursor, "");
                self.cursor = previous;
            }
            HirakuTextInput::Delete => {
                self.text.replace_range(self.cursor..next, "");
            }
            HirakuTextInput::Left => {
                self.cursor = previous;
                self.select_all = false;
            }
            HirakuTextInput::Right => {
                self.cursor = next;
                self.select_all = false;
            }
            HirakuTextInput::Home => {
                self.cursor = 0;
                self.select_all = false;
            }
            HirakuTextInput::End => {
                self.cursor = self.text.len();
                self.select_all = false;
            }
            HirakuTextInput::SelectAll => self.select_all = true,
            HirakuTextInput::Preedit(text) => self.preedit = text.clone(),
            HirakuTextInput::Cancel => {
                self.preedit.clear();
                self.select_all = false;
            }
            HirakuTextInput::Submit => {}
        }
        self.text != before
    }
}

fn slider_bar_node(vertical: bool, skinned: bool, length: Val) -> Node {
    let mut bar = Node {
        position_type: PositionType::Absolute,
        left: px(0),
        top: px(0),
        ..default()
    };
    if vertical {
        bar.height = length;
        if skinned {
            bar.left = percent(22);
            bar.width = percent(56);
        } else {
            bar.right = px(0);
        }
    } else {
        bar.width = length;
        if skinned {
            bar.top = percent(22);
            bar.height = percent(56);
        } else {
            bar.bottom = px(0);
        }
    }
    bar
}

pub(crate) fn slider_progress(min: f64, max: f64, value: f64) -> Val {
    let span = max - min;
    let ratio = if span.abs() > f64::EPSILON {
        ((value - min) / span).clamp(0.0, 1.0)
    } else {
        0.0
    };
    percent(ratio as f32 * 100.0)
}

fn committed_slider_value(control: &InputControl) -> Option<f64> {
    match control.spec.value {
        StoredValue::Float(value) => Some(value),
        StoredValue::Int(value) => Some(value as f64),
        StoredValue::UInt(value) => Some(value as f64),
        _ => None,
    }
}

pub(super) fn preserve_slider_drags(world: &mut World, root: Entity, next: &[Entity]) {
    use super::screen_ui::{UiRetiredContent, UiScrollOrigin, UiScrollPath};
    use crate::ui::{HoverHandler, UiNodeOrigin};

    #[derive(PartialEq)]
    struct SliderExactKey<'a> {
        vertical: bool,
        min_bits: u64,
        max_bits: u64,
        scroll_path: &'a UiScrollPath,
        hover: Option<&'a Value>,
        value_site: Option<UiNodeOrigin>,
        on_change: Option<&'a Value>,
        on_commit: Option<&'a Value>,
    }

    struct SliderEntry {
        entity: Entity,
        scroll_path: UiScrollPath,
    }

    fn exact_key<'a>(world: &'a World, entry: &'a SliderEntry) -> Option<SliderExactKey<'a>> {
        let control = world.get::<InputControl>(entry.entity)?;
        let InputKind::Slider {
            min,
            max,
            vertical,
        } = control.spec.kind
        else {
            return None;
        };
        let hover = world
            .get::<HoverHandler>(entry.entity)
            .map(|h| h.callback.callable.as_ref());
        let value_site = control
            .spec
            .reactive_value
            .as_ref()
            .and_then(|p| UiNodeOrigin::of(&p.getter));
        let on_change = control
            .spec
            .on_change
            .as_ref()
            .map(|cb| cb.callable.as_ref());
        let on_commit = control
            .spec
            .on_commit
            .as_ref()
            .map(|cb| cb.callable.as_ref());
        // Require at least one interactive handler and match full callback `Value`s
        // (including closure captures / model identity) so replacing slider A with a
        // distinct slider B constructed by the same factory/site cancels A's drag cleanly
        // instead of transferring A's gesture onto B.
        (on_change.is_some() || on_commit.is_some()).then_some(SliderExactKey {
            vertical,
            min_bits: min.to_bits(),
            max_bits: max.to_bits(),
            scroll_path: &entry.scroll_path,
            hover,
            value_site,
            on_change,
            on_commit,
        })
    }

    fn collect_sliders(
        world: &World,
        roots: &[Entity],
        active_out: &mut Vec<SliderEntry>,
        retired_out: &mut Vec<Entity>,
    ) {
        fn visit(
            world: &World,
            entity: Entity,
            retired_branch: bool,
            path: &mut UiScrollPath,
            siblings: &mut BTreeMap<Option<crate::ui::UiNodeOrigin>, usize>,
            active_out: &mut Vec<SliderEntry>,
            retired_out: &mut Vec<Entity>,
        ) {
            let retired = retired_branch || world.get::<UiRetiredContent>(entity).is_some();
            let scroll = !retired && world.get::<crate::scene::ScreenUiScrollable>(entity).is_some();
            if scroll {
                let origin = world.get::<UiScrollOrigin>(entity).map(|origin| origin.0);
                let occurrence = siblings.entry(origin).or_default();
                path.push((origin, *occurrence));
                *occurrence += 1;
            }
            if let Some(control) = world.get::<InputControl>(entity)
                && matches!(control.spec.kind, InputKind::Slider { .. })
            {
                if retired {
                    retired_out.push(entity);
                } else {
                    active_out.push(SliderEntry {
                        entity,
                        scroll_path: path.clone(),
                    });
                }
            }
            let mut nested = BTreeMap::new();
            if let Some(children) = world.get::<Children>(entity) {
                for child in children.iter() {
                    visit(
                        world,
                        child,
                        retired,
                        path,
                        if scroll { &mut nested } else { &mut *siblings },
                        active_out,
                        retired_out,
                    );
                }
            }
            if scroll {
                path.pop();
            }
        }
        let mut path = Vec::new();
        let mut siblings = BTreeMap::new();
        for &entity in roots {
            visit(
                world,
                entity,
                false,
                &mut path,
                &mut siblings,
                active_out,
                retired_out,
            );
        }
    }

    let previous_roots = world
        .get::<Children>(root)
        .map(|children| children.iter().collect::<Vec<_>>())
        .unwrap_or_default();
    let mut previous_sliders = Vec::new();
    let mut retired_sliders = Vec::new();
    collect_sliders(
        world,
        &previous_roots,
        &mut previous_sliders,
        &mut retired_sliders,
    );

    for retired in retired_sliders {
        if let Some(mut control) = world.get_mut::<InputControl>(retired) {
            control.drag = None;
            control.proposal = None;
            control.pre_drag_value = None;
        }
    }

    let mut active_drags: Vec<(usize, PointerId, Option<f64>, Option<f64>)> = Vec::new();
    for (index, entry) in previous_sliders.iter().enumerate() {
        let Some(mut control) = world.get_mut::<InputControl>(entry.entity) else {
            continue;
        };
        let Some(drag) = control.drag.take() else {
            control.proposal = None;
            control.pre_drag_value = None;
            continue;
        };
        let proposal = control.proposal.take();
        let pre_drag = control
            .pre_drag_value
            .take()
            .or_else(|| committed_slider_value(&control));
        active_drags.push((index, drag, proposal, pre_drag));
    }
    if active_drags.is_empty() {
        return;
    }

    let mut next_sliders = Vec::new();
    let mut ignored_retired = Vec::new();
    collect_sliders(world, next, &mut next_sliders, &mut ignored_retired);

    let mut transfers: Vec<(Entity, PointerId, Option<f64>, Option<f64>)> = Vec::new();
    for (prev_idx, drag, proposal, pre_drag) in active_drags {
        if transfers.iter().any(|(_, claimed_drag, _, _)| *claimed_drag == drag) {
            continue;
        }
        let prev_entry = &previous_sliders[prev_idx];
        let mut matched_target: Option<Entity> = None;

        if let Some(prev_exact) = exact_key(world, prev_entry) {
            let prev_count = previous_sliders
                .iter()
                .filter(|entry| exact_key(world, entry).as_ref() == Some(&prev_exact))
                .count();
            if prev_count == 1 {
                let mut candidates = next_sliders
                    .iter()
                    .filter(|entry| exact_key(world, entry).as_ref() == Some(&prev_exact))
                    .map(|entry| entry.entity);
                if let Some(first) = candidates.next()
                    && candidates.next().is_none()
                {
                    matched_target = Some(first);
                }
            }
        }

        if let Some(target) = matched_target
            && !transfers.iter().any(|(claimed, _, _, _)| *claimed == target)
        {
            transfers.push((target, drag, proposal, pre_drag));
        }
    }

    for (target, drag, proposal, pre_drag) in transfers {
        if let Some(mut control) = world.get_mut::<InputControl>(target) {
            control.drag = Some(drag);
            control.proposal = proposal;
            control.pre_drag_value = pre_drag;
        }
    }
}

pub(super) fn input_base_node(spec: &InputNode) -> Node {
    let vertical = matches!(spec.kind, InputKind::Slider { vertical: true, .. });
    let mut node = Node {
        width: px(if vertical { 48 } else { 320 }),
        height: px(if vertical { 320 } else { 48 }),
        padding: UiRect::axes(px(12), px(6)),
        align_items: AlignItems::Center,
        overflow: Overflow::clip(),
        ..default()
    };
    if spec.slider_skin.is_some() {
        node.overflow = Overflow::visible();
        node.padding = UiRect::ZERO;
    }
    node
}

#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_input(
    commands: &mut Commands,
    root: Entity,
    spec: &InputNode,
    node: Node,
    fonts: &UiFonts,
    assets: &AssetServer,
    mut preview_cache: Option<&mut super::save_preview::SavePreviewCache>,
    image_handles: &mut Vec<Handle<Image>>,
) -> Entity {
    let vertical = matches!(spec.kind, InputKind::Slider { vertical: true, .. });
    let entity = commands
        .spawn((
            ScreenUiNode,
            Button,
            node,
            BackgroundColor(
                spec.background
                    .map(color_from_rgba)
                    .unwrap_or(Color::srgb(0.13, 0.15, 0.20)),
            ),
        ))
        .id();
    let initial_progress = match (&spec.kind, &spec.value) {
        (InputKind::Slider { min, max, .. }, StoredValue::Float(value)) => {
            slider_progress(*min, *max, *value)
        }
        _ => percent(0),
    };
    let initial_label = match (&spec.kind, &spec.value) {
        (InputKind::Checkbox, StoredValue::Bool(value)) => {
            if *value { "[x]" } else { "[ ]" }.to_owned()
        }
        (InputKind::Slider { .. }, StoredValue::Float(value)) if spec.slider_skin.is_none() => {
            format!("{value:.2}")
        }
        (InputKind::TextInput { placeholder }, StoredValue::String(value)) => {
            if value.is_empty() {
                placeholder.clone()
            } else {
                value.clone()
            }
        }
        _ => String::new(),
    };
    let fill = if matches!(spec.kind, InputKind::Slider { .. })
        && spec.slider_skin.as_ref().is_none_or(|(_, fill, _)| fill.is_some())
    {
        Some(
            commands
                .spawn((
                    slider_bar_node(vertical, spec.slider_skin.is_some(), initial_progress),
                    BackgroundColor(Color::srgb(0.22, 0.40, 0.65)),
                    Pickable::IGNORE,
                ))
                .id(),
        )
    } else {
        None
    };
    let label = commands
        .spawn((
            Text::new(initial_label),
            ui_text_font(fonts, spec.text_size.unwrap_or(24.0)),
            TextColor(spec.text_color.map(color_from_rgba).unwrap_or(Color::WHITE)),
            Pickable::IGNORE,
        ))
        .id();
    if let Some(fill) = fill {
        commands.entity(entity).add_child(fill);
    }
    let thumb = spec.slider_skin.as_ref().map(|(track, fill_texture, thumb)| {
        commands.entity(entity).insert(BackgroundColor(Color::NONE));
        commands.entity(label).insert(Visibility::Hidden);
        let mut image = |texture: &crate::ui::ScreenTexture, mode| {
            let handle = super::save_preview::load_image(
                assets,
                preview_cache.as_mut().map(|c| &mut **c),
                &texture.path,
            );
            image_handles.push(handle.clone());
            let mut image = ImageNode::new(handle).with_mode(mode);
            image.rect = texture.rect.map(|r| {
                Rect::from_corners(Vec2::new(r[0], r[1]), Vec2::new(r[0] + r[2], r[1] + r[3]))
            });
            image
        };
        // Only the thumb can extend outside the vertical track's hit area.
        if let Some(track) = track {
            let track = commands.spawn((
                slider_bar_node(vertical, true, percent(100)),
                image(track, NodeImageMode::Stretch),
                Pickable::IGNORE,
            )).id();
            commands.entity(entity).insert_children(0, &[track]);
        }
        if let (Some(fill), Some(texture)) = (fill, fill_texture) {
            commands.entity(fill).insert((
                image(texture, NodeImageMode::Stretch),
                BackgroundColor(Color::NONE),
            ));
        }
        // Horizontal skins historically have a square thumb. A vertical thumb
        // uses its image/atlas region ratio, with width set by the hit area.
        let (width, height, aspect_ratio, mode, center) = if vertical {
            (percent(100), Val::Auto, None, NodeImageMode::Auto, Val2::percent(0, -50))
        } else {
            (Val::Auto, percent(100), Some(1.0), NodeImageMode::Stretch, Val2::percent(-50, 0))
        };
        let thumb = commands
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: if vertical { percent(0) } else { initial_progress },
                    top: if vertical { initial_progress } else { px(0) },
                    width,
                    height,
                    aspect_ratio,
                    ..default()
                },
                UiTransform::from_translation(center),
                image(thumb, mode),
                if vertical { Pickable::default() } else { Pickable::IGNORE },
            ))
            .id();
        commands.entity(entity).add_child(thumb);
        thumb
    });
    commands.entity(entity).add_child(label);
    let text = match &spec.value {
        StoredValue::String(text) => text.clone(),
        _ => String::new(),
    };
    commands.entity(entity).insert(InputControl {
        entity,
        root,
        spec: spec.clone(),
        label,
        fill,
        thumb,
        edit: TextEdit {
            cursor: text.len(),
            text,
            ..default()
        },
        drag: None,
        proposal: None,
        pre_drag_value: None,
        rendered_revision: u64::MAX,
        rendered_story_revision: None,
        had_local_state: false,
    });
    entity
}

/// Whether `.visible(false)` (or a hidden ancestor) currently hides `entity`.
/// Resolved from authored `Visibility` so the answer never lags a frame behind
/// visibility propagation: a hidden control must not accept pointer input.
pub(crate) fn hidden_in_hierarchy<F: bevy::ecs::query::QueryFilter>(
    entity: Entity,
    visibility: &Query<&Visibility, F>,
    parents: &Query<&ChildOf>,
) -> bool {
    for current in std::iter::once(entity).chain(parents.iter_ancestors(entity)) {
        match visibility.get(current) {
            Ok(Visibility::Hidden) => return true,
            Ok(Visibility::Visible) => return false,
            _ => {}
        }
    }
    false
}

fn is_active(root: Entity, screen: &ScreenUiState, overlays: &OverlayUiState) -> bool {
    // Modal screens block interaction with underlying overlays.
    screen.accepts_input(root, overlays)
}

pub(super) fn request(
    output: &mut MessageWriter<UiCallbackRequest>,
    entity: Entity,
    control: &InputControl,
    value: Value,
    commit: bool,
) {
    let callback = if commit {
        &control.spec.on_commit
    } else {
        &control.spec.on_change
    };
    if let Some(callback) = callback {
        output.write(UiCallbackRequest {
            entity,
            root: control.root,
            callback: callback.clone(),
            arguments: vec![value],
            kind: UiCallbackKind::Input,
        });
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn input_events(
    mut presses: MessageReader<PointerPress>,
    mut clicks: MessageReader<PointerClick>,
    mut drags: MessageReader<PointerDrag>,
    mut ends: MessageReader<PointerDragEnd>,
    mut releases: MessageReader<PointerRelease>,
    pointer_inputs: Option<Res<Messages<PointerInput>>>,
    mut pointer_cursor: Local<bevy::ecs::message::MessageCursor<PointerInput>>,
    mut edits: MessageReader<HirakuTextInput>,
    mut focus: ResMut<HirakuTextFocus>,
    screen: Res<ScreenUiState>,
    overlays: Res<OverlayUiState>,
    parents: Query<&ChildOf>,
    mut controls: Query<
        (&mut InputControl, &ComputedNode, &UiGlobalTransform),
        Without<super::screen_ui::UiRetiredContent>,
    >,
    mut output: MessageWriter<UiCallbackRequest>,
    visibility: Query<&Visibility>,
) {
    if focus.0.is_some_and(|entity| {
        hidden_in_hierarchy(entity, &visibility, &parents)
            || controls.get(entity).ok().is_none_or(|(control, _, _)| {
            !control.spec.enabled || !is_active(control.root, &screen, &overlays)
        })
    }) {
        focus.0 = None;
    }
    let mut waiting_for_press = Vec::new();
    for event in presses
        .read()
        .filter(|event| event.button == PointerButton::Primary)
    {
        let target = find_component_ancestor(event.entity, &controls, &parents);
        focus.0 = None;
        let Some(entity) = target else { continue };
        if hidden_in_hierarchy(entity, &visibility, &parents) {
            continue;
        }
        let is_valid_slider_press = controls.get(entity).is_ok_and(|(control, _, _)| {
            control.spec.enabled
                && is_active(control.root, &screen, &overlays)
                && matches!(control.spec.kind, InputKind::Slider { .. })
        });
        if is_valid_slider_press {
            for (mut other, _, _) in &mut controls {
                if other.entity != entity && other.drag == Some(event.pointer.id) {
                    other.drag = None;
                    other.proposal = None;
                    other.pre_drag_value = None;
                }
            }
        }
        let Ok((mut control, computed, transform)) = controls.get_mut(entity) else {
            continue;
        };
        if !control.spec.enabled || !is_active(control.root, &screen, &overlays) {
            continue;
        }
        match control.spec.kind {
            InputKind::TextInput { .. } => {
                focus.0 = Some(entity);
                control.edit.cursor = control.edit.text.len();
            }
            InputKind::Slider { .. } => {
                if control.drag != Some(event.pointer.id) || control.pre_drag_value.is_none() {
                    control.pre_drag_value = committed_slider_value(&control);
                }
                control.drag = Some(event.pointer.id);
                if !waiting_for_press.contains(&event.pointer.id) {
                    waiting_for_press.push(event.pointer.id);
                }
                propose_slider(
                    &mut control,
                    computed,
                    transform,
                    event.pointer.location().position,
                    entity,
                    &mut output,
                );
            }
            InputKind::Checkbox => {}
        }
    }
    for event in clicks
        .read()
        .filter(|event| event.button == PointerButton::Primary)
    {
        let Some(entity) = find_component_ancestor(event.entity, &controls, &parents) else {
            continue;
        };
        let Ok((control, _, _)) = controls.get(entity) else {
            continue;
        };
        if control.spec.enabled
            && is_active(control.root, &screen, &overlays)
            && !hidden_in_hierarchy(entity, &visibility, &parents)
            && matches!(control.spec.kind, InputKind::Checkbox)
            && let StoredValue::Bool(value) = control.spec.value
        {
            request(&mut output, entity, &control, Value::Bool(!value), false);
        }
    }
    let mut handled_drag_pointers = Vec::new();
    for event in drags
        .read()
        .filter(|event| event.button == PointerButton::Primary)
    {
        let Some(entity) = find_component_ancestor(event.entity, &controls, &parents) else {
            continue;
        };
        let Ok((mut control, computed, transform)) = controls.get_mut(entity) else {
            continue;
        };
        if control.drag == Some(event.pointer.id)
            && control.spec.enabled
            && is_active(control.root, &screen, &overlays)
        {
            if !handled_drag_pointers.contains(&event.pointer.id) {
                handled_drag_pointers.push(event.pointer.id);
            }
            propose_slider(
                &mut control,
                computed,
                transform,
                event.pointer.location().position,
                entity,
                &mut output,
            );
        }
    }
    if let Some(pointer_inputs) = pointer_inputs {
        for event in pointer_cursor.read(&pointer_inputs) {
            if matches!(event.action, PointerAction::Press(PointerButton::Primary)) {
                waiting_for_press.retain(|id| *id != event.pointer_id);
                continue;
            }
            if waiting_for_press.contains(&event.pointer_id) {
                continue;
            }
            match event.action {
                PointerAction::Move { .. } => {
                    if handled_drag_pointers.contains(&event.pointer_id) {
                        continue;
                    }
                    for (mut control, computed, transform) in &mut controls {
                        if control.drag == Some(event.pointer_id)
                            && control.spec.enabled
                            && is_active(control.root, &screen, &overlays)
                        {
                            let entity = control.entity;
                            propose_slider(
                                &mut control,
                                computed,
                                transform,
                                event.location.position,
                                entity,
                                &mut output,
                            );
                        }
                    }
                }
                PointerAction::Release(PointerButton::Primary) => {
                    for (mut control, _, _) in &mut controls {
                        if control.drag == Some(event.pointer_id) {
                            control.drag = None;
                            control.pre_drag_value = None;
                            if control.spec.enabled
                                && is_active(control.root, &screen, &overlays)
                                && let Some(value) = control.proposal.take()
                            {
                                request(
                                    &mut output,
                                    control.entity,
                                    &control,
                                    Value::Number(value),
                                    true,
                                );
                            } else {
                                control.proposal = None;
                            }
                        }
                    }
                }
                PointerAction::Cancel => {
                    for (mut control, _, _) in &mut controls {
                        if control.drag == Some(event.pointer_id) {
                            control.drag = None;
                            let had_proposal = control.proposal.take();
                            let pre_drag = control.pre_drag_value.take();
                            if let Some(restored) = pre_drag {
                                control.spec.value = StoredValue::Float(restored);
                                if had_proposal.is_some_and(|proposed| proposed != restored)
                                    && control.spec.enabled
                                    && is_active(control.root, &screen, &overlays)
                                {
                                    request(
                                        &mut output,
                                        control.entity,
                                        &control,
                                        Value::Number(restored),
                                        false,
                                    );
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    for event in ends
        .read()
        .filter(|event| event.button == PointerButton::Primary)
    {
        let Some(entity) = find_component_ancestor(event.entity, &controls, &parents) else {
            continue;
        };
        let Ok((mut control, _, _)) = controls.get_mut(entity) else {
            continue;
        };
        if control.drag == Some(event.pointer.id) {
            control.drag = None;
            control.pre_drag_value = None;
            if control.spec.enabled
                && is_active(control.root, &screen, &overlays)
                && let Some(value) = control.proposal.take()
            {
                request(&mut output, entity, &control, Value::Number(value), true);
            } else {
                control.proposal = None;
            }
        }
    }
    for event in releases
        .read()
        .filter(|event| event.button == PointerButton::Primary)
    {
        // Release can land outside the original track, or without a DragEnd
        // when a user simply clicks. Complete the captured pointer exactly once.
        for (mut control, _, _) in &mut controls {
            if control.drag == Some(event.pointer.id) {
                control.drag = None;
                control.pre_drag_value = None;
                if control.spec.enabled
                    && is_active(control.root, &screen, &overlays)
                    && let Some(value) = control.proposal.take()
                {
                    request(&mut output, control.entity, &control, Value::Number(value), true);
                } else {
                    control.proposal = None;
                }
            }
        }
    }
    for edit in edits.read() {
        let Some(entity) = focus.0 else { continue };
        let Ok((mut control, _, _)) = controls.get_mut(entity) else {
            continue;
        };
        if control.edit.apply(edit) {
            request(
                &mut output,
                entity,
                &control,
                Value::String(control.edit.text.clone()),
                false,
            );
        }
        if matches!(edit, HirakuTextInput::Submit) {
            request(
                &mut output,
                entity,
                &control,
                Value::String(control.edit.text.clone()),
                true,
            );
        }
        if matches!(edit, HirakuTextInput::Cancel) {
            focus.0 = None;
        }
    }
}

fn propose_slider(
    control: &mut InputControl,
    computed: &ComputedNode,
    transform: &UiGlobalTransform,
    position: Vec2,
    entity: Entity,
    output: &mut MessageWriter<UiCallbackRequest>,
) {
    let InputKind::Slider { min, max, vertical } = control.spec.kind else {
        return;
    };
    let Some(inverse) = transform.try_inverse() else {
        return;
    };
    let length = if vertical { computed.size().y } else { computed.size().x };
    if length <= 0.0 {
        return;
    }
    let local = inverse.transform_point2(position / computed.inverse_scale_factor());
    let offset = if vertical { local.y } else { local.x };
    let fraction = (offset / length + 0.5).clamp(0.0, 1.0);
    let value = min + (max - min) * f64::from(fraction);
    if control.proposal != Some(value) {
        control.proposal = Some(value);
        request(output, entity, control, Value::Number(value), false);
    }
}

pub(crate) fn sync_inputs(
    evaluator: Local<crate::script::ui::UiPropertyEvaluator>,
    local_states: Query<Ref<UiLocalState>>,
    mut controls: Query<(Entity, &mut InputControl)>,
    mut texts: Query<&mut Text>,
    mut nodes: Query<&mut Node>,
    runtime: Res<ScriptRuntimeState>,
    models: Res<UiModels>,
    focus: Res<HirakuTextFocus>,
) {
    let story = runtime.story();
    let story_revision = story.map(crate::script::story::StoryRuntime::globals_revision);
    for (entity, mut control) in &mut controls {
        let local = local_states.get(control.root).ok();
        let first = control.rendered_revision == u64::MAX;
        let globals_changed = first
            || control.rendered_story_revision != story_revision
            || control.had_local_state != local.is_some()
            || local.as_ref().is_some_and(|local| local.is_changed());
        let inputs_changed = globals_changed || control.rendered_revision != models.revision();
        if inputs_changed && let Some(binding) = control.spec.reactive_enabled.as_mut() {
            let result = refresh_widget_binding(
                binding, story, local.as_deref(), globals_changed, &models,
            ).and_then(|changed| {
                if first || changed {
                    evaluator.evaluate(binding, &models).map(Some)
                } else {
                    Ok(None)
                }
            });
            match result {
                Ok(Some(Value::Bool(enabled))) => control.spec.enabled = enabled,
                Ok(None) => {}
                Ok(Some(value)) => {
                    crate::script::report_ui_value_error("UI input enabled", "Bool", &value);
                    control.spec.enabled = false;
                }
                Err(error) => {
                    error.report_property("input enabled state failed");
                    control.spec.enabled = false;
                }
            }
        }
        if inputs_changed && let Some(binding) = control.spec.reactive_value.as_mut() {
            let result = refresh_widget_binding(
                binding, story, local.as_deref(), globals_changed, &models,
            ).and_then(|changed| {
                if first || changed {
                    evaluator.evaluate(binding, &models).map(Some)
                } else {
                    Ok(None)
                }
            });
            match result {
                Ok(Some(Value::Bool(value))) if matches!(control.spec.kind, InputKind::Checkbox) => {
                    control.spec.value = StoredValue::Bool(value)
                }
                Ok(Some(Value::Number(value)))
                    if value.is_finite()
                        && matches!(control.spec.kind, InputKind::Slider { .. }) =>
                {
                    control.spec.value = StoredValue::Float(value)
                }
                Ok(Some(Value::String(value)))
                    if matches!(control.spec.kind, InputKind::TextInput { .. }) =>
                {
                    control.spec.value = StoredValue::String(value)
                }
                Ok(None) => {}
                Ok(Some(value)) => {
                    let expected = match &control.spec.kind {
                        InputKind::Checkbox => "Bool",
                        InputKind::Slider { .. } => "finite Float",
                        InputKind::TextInput { .. } => "String",
                    };
                    crate::script::report_ui_value_error("UI input value", expected, &value);
                }
                Err(error) => {
                    error.report_property("input value failed");
                }
            }
        }
        control.rendered_revision = models.revision();
        control.rendered_story_revision = story_revision;
        control.had_local_state = local.is_some();
        let display = match (&control.spec.kind, &control.spec.value) {
            (InputKind::Checkbox, StoredValue::Bool(value)) => {
                if *value { "[x]" } else { "[ ]" }.into()
            }
            (InputKind::Slider { min, max, vertical }, StoredValue::Float(value)) => {
                let progress = slider_progress(*min, *max, *value);
                if let Some(thumb) = control.thumb
                    && let Ok(mut node) = nodes.get_mut(thumb)
                {
                    let offset = if *vertical { node.top } else { node.left };
                    if offset != progress {
                        if *vertical { node.top = progress } else { node.left = progress }
                    }
                }
                if let Some(fill) = control.fill
                    && let Ok(mut node) = nodes.get_mut(fill)
                {
                    let length = if *vertical { node.height } else { node.width };
                    if length != progress {
                        if *vertical { node.height = progress } else { node.width = progress }
                    }
                }
                if control.thumb.is_some() { continue; } // Skins have no numeric label.
                format!("{value:.2}")
            }
            (InputKind::TextInput { placeholder }, StoredValue::String(value)) => {
                let value = value.clone();
                let placeholder = placeholder.clone();
                control.edit.set(&value);
                if value.is_empty() && control.edit.preedit.is_empty() {
                    placeholder
                } else if focus.0 == Some(entity) {
                    let cursor = control.edit.cursor;
                    format!(
                        "{}{}│{}",
                        &value[..cursor],
                        control.edit.preedit,
                        &value[cursor..]
                    )
                } else {
                    value
                }
            }
            _ => String::new(),
        };
        if let Ok(mut text) = texts.get_mut(control.label)
            && text.0 != display
        {
            text.0 = display;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_input_app() -> (App, Entity, Entity) {
        let screen = crate::script::ui::evaluate_ui_component_named_with_args(
            "memory://text_input.hks",
            "box { textInput(\"alice\").onChange { value: String -> () }.onCommit { value: String -> () } }",
            crate::script::ui::UiContext::default(), &TextureCatalog::default(), &TermCatalog::default(), &[StoredValue::Map(BTreeMap::new())],
        ).expect("synthetic text input mounts");
        let ScreenNode::Input(spec) = screen.root_children().first().cloned().expect("one input") else {
            panic!("expected input")
        };
        let mut app = App::new();
        app.init_resource::<ScreenUiState>()
            .init_resource::<OverlayUiState>()
            .init_resource::<HirakuTextFocus>()
            .init_resource::<ScriptRuntimeState>()
            .init_resource::<UiModels>()
            .add_message::<PointerPress>()
            .add_message::<PointerClick>()
            .add_message::<PointerDrag>()
            .add_message::<PointerDragEnd>()
            .add_message::<PointerRelease>()
            .add_message::<HirakuTextInput>()
            .add_message::<UiCallbackRequest>()
            .add_systems(Update, (input_events, sync_inputs).chain());
        let root = app.world_mut().spawn_empty().id();
        app.world_mut().resource_mut::<ScreenUiState>().active_root = Some(root);
        let label = app.world_mut().spawn(Text::default()).id();
        let entity = app
            .world_mut()
            .spawn((
                Node::default(),
                ComputedNode::default(),
                UiGlobalTransform::default(),
            ))
            .id();
        app.world_mut().entity_mut(entity).insert(InputControl {
            entity,
            root,
            spec,
            label,
            fill: None,
            thumb: None,
            edit: TextEdit {
                text: "alice".into(),
                cursor: 5,
                ..default()
            },
            drag: None,
            proposal: None,
            pre_drag_value: None,
            rendered_revision: u64::MAX,
            rendered_story_revision: None,
            had_local_state: false,
        });
        app.world_mut().resource_mut::<HirakuTextFocus>().0 = Some(entity);
        (app, entity, label)
    }

    #[test]
    fn text_edits_are_proposals_and_external_updates_do_not_emit_changes() {
        let (mut app, entity, label) = text_input_app();
        app.update();
        assert!(
            app.world()
                .resource::<Messages<UiCallbackRequest>>()
                .is_empty()
        );
        app.world_mut().write_message(HirakuTextInput::SelectAll);
        app.world_mut()
            .write_message(HirakuTextInput::Insert("bob".into()));
        app.update();
        let changes = app
            .world_mut()
            .resource_mut::<Messages<UiCallbackRequest>>()
            .drain()
            .collect::<Vec<_>>();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].arguments, [Value::String("bob".into())]);
        assert_eq!(
            app.world()
                .get::<InputControl>(entity)
                .expect("input exists")
                .spec
                .value,
            StoredValue::String("alice".into()),
            "proposal must not overwrite model"
        );
        app.world_mut()
            .entity_mut(entity)
            .get_mut::<InputControl>()
            .expect("input exists")
            .spec
            .value = StoredValue::String("bob".into());
        app.update();
        assert!(
            app.world()
                .resource::<Messages<UiCallbackRequest>>()
                .is_empty()
        );
        assert!(
            app.world()
                .get::<Text>(label)
                .expect("label exists")
                .0
                .contains("bob")
        );
        app.world_mut().despawn(entity);
        app.update();
        assert_eq!(app.world().resource::<HirakuTextFocus>().0, None);
    }

    #[test]
    fn ime_preedit_is_transient_and_submit_is_separate_from_change() {
        let (mut app, _, _) = text_input_app();
        app.world_mut()
            .write_message(HirakuTextInput::Preedit("é".into()));
        app.update();
        assert!(
            app.world()
                .resource::<Messages<UiCallbackRequest>>()
                .is_empty()
        );
        app.world_mut().write_message(HirakuTextInput::Submit);
        app.update();
        let requests = app
            .world_mut()
            .resource_mut::<Messages<UiCallbackRequest>>()
            .drain()
            .collect::<Vec<_>>();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].arguments, [Value::String("alice".into())]);
    }

    #[test]
    fn slider_click_without_drag_commits_once_on_release() {
        slider_gesture("", Vec2::new(25.0, 0.0), &[], &[0.75, 0.75]);
    }

    #[test]
    fn hidden_slider_ignores_press_drag_and_release() {
        slider_gesture_with(
            Some(Visibility::Hidden),
            "",
            Vec2::new(25.0, 0.0),
            &[Vec2::new(60.0, 0.0)],
            &[],
        );
        // A hidden ancestor hides the control just like `.visible(false)`.
        slider_gesture_with(
            None,
            "",
            Vec2::new(25.0, 0.0),
            &[Vec2::new(60.0, 0.0)],
            &[],
        );
    }

    fn slider_gesture(modifier: &str, press: Vec2, drags: &[Vec2], expected: &[f64]) {
        slider_gesture_with(Some(Visibility::Inherited), modifier, press, drags, expected);
    }

    /// `visibility: None` hides an ancestor instead of the control itself.
    fn slider_gesture_with(
        visibility: Option<Visibility>,
        modifier: &str,
        press: Vec2,
        drags: &[Vec2],
        expected: &[f64],
    ) {
        use bevy::{
            camera::NormalizedRenderTarget,
            picking::{backend::HitData, pointer::Location},
        };
        let (mut app, entity, _) = text_input_app();
        match visibility {
            Some(visibility) => {
                app.world_mut().entity_mut(entity).insert(visibility);
            }
            None => {
                let parent = app.world_mut().spawn(Visibility::Hidden).id();
                app.world_mut().entity_mut(entity).insert(ChildOf(parent));
            }
        }
        let screen = crate::script::ui::evaluate_ui_component_named_with_args(
            "memory://slider.hks",
            &format!("box {{ slider(0.5, 0.0, 1.0){modifier}.onChange {{ value: Float -> () }}.onCommit {{ value: Float -> () }} }}"),
            crate::script::ui::UiContext::default(), &TextureCatalog::default(), &TermCatalog::default(), &[StoredValue::Map(BTreeMap::new())],
        ).expect("slider mounts");
        let ScreenNode::Input(spec) = screen.root_children().first().cloned().expect("one slider")
        else {
            panic!("expected slider")
        };
        app.world_mut()
            .get_mut::<InputControl>(entity)
            .expect("input exists")
            .spec = spec;
        app.world_mut()
            .get_mut::<ComputedNode>(entity)
            .expect("layout exists")
            .size = Vec2::new(100.0, 48.0);
        let mut location = Location {
            target: NormalizedRenderTarget::None {
                width: 100,
                height: 48,
            },
            position: press,
        };
        let hit = HitData {
            camera: entity,
            depth: 0.0,
            position: None,
            normal: None,
            extra: None,
        };
        let pointer = PointerId::Custom(uuid::Uuid::from_u128(5));
        app.world_mut().write_message(PointerPress {
            entity,
            pointer: Pointer::new(pointer, location.clone()),
            button: PointerButton::Primary,
            hit: hit.clone(),
            count: 1,
        });
        for &position in drags {
            let delta = position - location.position;
            location.position = position;
            app.world_mut().write_message(PointerDrag {
                entity,
                pointer: Pointer::new(pointer, location.clone()),
                button: PointerButton::Primary,
                distance: position - press,
                delta,
            });
        }
        app.world_mut().write_message(PointerRelease {
            entity,
            pointer: Pointer::new(pointer, location),
            button: PointerButton::Primary,
            hit,
        });
        app.update();
        let requests = app
            .world_mut()
            .resource_mut::<Messages<UiCallbackRequest>>()
            .drain()
            .collect::<Vec<_>>();
        assert_eq!(requests.len(), expected.len(), "distinct proposals and one commit");
        for (request, &value) in requests.iter().zip(expected) {
            assert_eq!(request.arguments, [Value::Number(value)]);
        }
        assert_eq!(
            app.world()
                .get::<InputControl>(entity)
                .expect("slider exists")
                .spec
                .value,
            StoredValue::Float(0.5)
        );
        app.update();
        assert!(
            app.world()
                .resource::<Messages<UiCallbackRequest>>()
                .is_empty()
        );
    }

    #[test]
    fn single_frame_pointer_drag_and_raw_move_do_not_duplicate_on_change() {
        use bevy::{
            camera::NormalizedRenderTarget,
            picking::{backend::HitData, pointer::Location},
        };

        let (mut app, entity, _) = text_input_app();
        app.add_message::<PointerInput>();
        let screen = crate::script::ui::evaluate_ui_component_named_with_args(
            "memory://slider_dedup.hks",
            "global var a: Float = 0.0\nglobal var b: Float = 0.0\nbox { slider(0.5, 0.0, 1.0).onChange { v: Float -> a = v }.onCommit { v: Float -> b = v } }",
            crate::script::ui::UiContext::default(),
            &TextureCatalog::default(),
            &TermCatalog::default(),
            &[StoredValue::Map(BTreeMap::new())],
        )
        .expect("slider mounts");
        let ScreenNode::Input(spec) = screen.root_children().first().cloned().expect("one slider")
        else {
            panic!("expected slider")
        };
        let on_change_callable = spec.on_change.as_ref().unwrap().callable.clone();
        let on_commit_callable = spec.on_commit.as_ref().unwrap().callable.clone();
        app.world_mut()
            .get_mut::<InputControl>(entity)
            .unwrap()
            .spec = spec;
        app.world_mut()
            .get_mut::<ComputedNode>(entity)
            .unwrap()
            .size = Vec2::new(100.0, 48.0);

        let target = NormalizedRenderTarget::None {
            width: 100,
            height: 48,
        };
        let hit = HitData {
            camera: entity,
            depth: 0.0,
            position: None,
            normal: None,
            extra: None,
        };
        let pointer = PointerId::Mouse;
        let loc0 = Location {
            target: target.clone(),
            position: Vec2::new(0.0, 0.0),
        };

        app.world_mut().write_message(PointerInput::new(
            pointer,
            loc0.clone(),
            PointerAction::Press(PointerButton::Primary),
        ));
        app.world_mut().write_message(PointerPress {
            entity,
            pointer: Pointer::new(pointer, loc0),
            button: PointerButton::Primary,
            hit,
            count: 1,
        });
        app.update();
        let _ = app
            .world_mut()
            .resource_mut::<Messages<UiCallbackRequest>>()
            .drain()
            .count();

        for (pos, delta) in [
            (Vec2::new(-25.0, 0.0), Vec2::new(-25.0, 0.0)),
            (Vec2::new(25.0, 0.0), Vec2::new(50.0, 0.0)),
        ] {
            let loc = Location {
                target: target.clone(),
                position: pos,
            };
            app.world_mut().write_message(PointerInput::new(
                pointer,
                loc.clone(),
                PointerAction::Move { delta },
            ));
            app.world_mut().write_message(PointerDrag {
                entity,
                pointer: Pointer::new(pointer, loc),
                button: PointerButton::Primary,
                distance: pos,
                delta,
            });
        }
        app.update();

        let callbacks: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<UiCallbackRequest>>()
            .drain()
            .collect();
        assert_eq!(
            callbacks.len(),
            2,
            "two sub-frame moves must emit two onChange proposals, never four replayed callbacks"
        );
        assert_eq!(callbacks[0].callback.callable, on_change_callable);
        assert_eq!(callbacks[0].arguments, [Value::Number(0.25)]);
        assert_eq!(callbacks[1].callback.callable, on_change_callable);
        assert_eq!(callbacks[1].arguments, [Value::Number(0.75)]);
        assert_ne!(callbacks[0].callback.callable, on_commit_callable);
    }

    #[test]
    fn pointer_cancel_aborts_slider_drag_and_restores_pre_drag_value_without_committing() {
        use bevy::{
            camera::NormalizedRenderTarget,
            picking::{backend::HitData, pointer::Location},
        };

        let (mut app, entity, label) = text_input_app();
        app.add_message::<PointerInput>();
        let screen = crate::script::ui::evaluate_ui_component_named_with_args(
            "memory://slider_cancel.hks",
            "global var a: Float = 0.0\nglobal var b: Float = 0.0\nbox { slider(0.4, 0.0, 1.0).onChange { v: Float -> a = v }.onCommit { v: Float -> b = v } }",
            crate::script::ui::UiContext::default(),
            &TextureCatalog::default(),
            &TermCatalog::default(),
            &[StoredValue::Map(BTreeMap::new())],
        )
        .expect("slider mounts");
        let ScreenNode::Input(spec) = screen.root_children().first().cloned().expect("one slider")
        else {
            panic!("expected slider")
        };
        let on_change_callable = spec.on_change.as_ref().unwrap().callable.clone();
        let on_commit_callable = spec.on_commit.as_ref().unwrap().callable.clone();
        app.world_mut()
            .get_mut::<InputControl>(entity)
            .unwrap()
            .spec = spec;
        app.world_mut()
            .get_mut::<ComputedNode>(entity)
            .unwrap()
            .size = Vec2::new(100.0, 48.0);
        app.update();
        assert_eq!(app.world().get::<Text>(label).unwrap().0, "0.40");

        let target = NormalizedRenderTarget::None {
            width: 100,
            height: 48,
        };
        let hit = HitData {
            camera: entity,
            depth: 0.0,
            position: None,
            normal: None,
            extra: None,
        };
        let pointer = PointerId::Mouse;
        let press_loc = Location {
            target: target.clone(),
            position: Vec2::new(30.0, 0.0), // 0.80
        };
        app.world_mut().write_message(PointerInput::new(
            pointer,
            press_loc.clone(),
            PointerAction::Press(PointerButton::Primary),
        ));
        app.world_mut().write_message(PointerPress {
            entity,
            pointer: Pointer::new(pointer, press_loc.clone()),
            button: PointerButton::Primary,
            hit,
            count: 1,
        });
        app.update();

        let initial_requests: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<UiCallbackRequest>>()
            .drain()
            .collect();
        assert_eq!(initial_requests.len(), 1);
        assert_eq!(initial_requests[0].callback.callable, on_change_callable);
        app.world_mut()
            .get_mut::<InputControl>(entity)
            .unwrap()
            .spec
            .value = StoredValue::Float(0.8);
        app.update();
        assert_eq!(app.world().get::<Text>(label).unwrap().0, "0.80");

        app.world_mut().write_message(PointerInput::new(
            pointer,
            press_loc.clone(),
            PointerAction::Cancel,
        ));
        app.world_mut().write_message(PointerDragEnd {
            entity,
            pointer: Pointer::new(pointer, press_loc),
            button: PointerButton::Primary,
            distance: Vec2::new(30.0, 0.0),
        });
        app.update();

        let control = app.world().get::<InputControl>(entity).unwrap();
        assert_eq!(control.drag, None);
        assert_eq!(control.spec.value, StoredValue::Float(0.4));
        assert_eq!(app.world().get::<Text>(label).unwrap().0, "0.40");

        let cancel_requests: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<UiCallbackRequest>>()
            .drain()
            .collect();
        assert!(
            cancel_requests
                .iter()
                .all(|req| req.callback.callable != on_commit_callable),
            "PointerAction::Cancel must never invoke onCommit"
        );
        assert_eq!(cancel_requests.len(), 1);
        assert_eq!(cancel_requests[0].callback.callable, on_change_callable);
        assert_eq!(cancel_requests[0].arguments, [Value::Number(0.4)]);
    }
    #[test]
    fn unicode_edits_and_preedit_do_not_corrupt_text() {
        let mut edit = TextEdit::default();
        assert!(edit.apply(&HirakuTextInput::Insert("aliceé🙂".into())));
        assert!(!edit.apply(&HirakuTextInput::Preedit("bob".into())));
        assert_eq!(edit.text, "aliceé🙂");
        assert!(edit.apply(&HirakuTextInput::Backspace));
        assert_eq!(edit.text, "aliceé");
        edit.apply(&HirakuTextInput::Left);
        edit.apply(&HirakuTextInput::Delete);
        assert_eq!(edit.text, "alice");
        edit.apply(&HirakuTextInput::SelectAll);
        edit.apply(&HirakuTextInput::Insert("bob".into()));
        assert_eq!(edit.text, "bob");
        assert_eq!(edit.cursor, 3);
    }

    #[test]
    fn reactive_inputs_follow_alias_mutation_local_override_and_new_sessions() {
        use crate::script::{story::{StoryRuntime, StoryRuntimeEvent}};

        let make_story = |name: &str| {
            let code = crate::script::story::compile_story_bytecode(
                "memory://widgets.hks",
                &format!(r#"
                    struct Ring {{ next: Ring? }}
                    global let unread = Ring.{{ next: null }}
                    unread.next = unread
                    global let player = .{{ name: "{name}" }}
                    delay().time(1s).await()
                    let alias = player
                    alias.name = "bob"
                    delay().time(1s).await()
                "#),
            ).expect("story compiles");
            let mut story = StoryRuntime::new(code).expect("story initializes");
            let Some(StoryRuntimeEvent::TaskEffect { instance, .. }) =
                story.step().expect("initialize globals") else { panic!("first delay effect") };
            story.bind_effect_request(ScriptRequestId(999), instance).expect("bind first delay");
            assert!(story.step().expect("await first delay").is_none());
            story
        };
        let (mut app, entity, label) = text_input_app();
        let root_dir = std::env::temp_dir().join(format!(
            "hiraku-bound-input-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&root_dir).unwrap();
        std::fs::write(
            root_dir.join("widgets.hks"),
            "global let player = .{ name: \"alice\" }",
        )
        .unwrap();
        std::fs::write(
            root_dir.join("bound_input.hks"),
            "let .{ player } = @widgets\nglobal fn main() -> UiNode { box { textInput(player.name) } }",
        )
        .unwrap();
        let vfs = crate::vfs::HdpVfs::new_with_config(&root_dir, "settings.hson", "widgets.hks");
        let screen = crate::script::ui::evaluate_ui_project_with_args(
            &vfs,
            "bound_input::main",
            crate::script::ui::UiContext::default(),
            &TextureCatalog::default(),
            &TermCatalog::default(),
            &[],
        )
        .expect("bound input mounts");
        let _ = std::fs::remove_dir_all(&root_dir);
        let ScreenNode::Input(spec) = screen.root_children().first().cloned().expect("input") else {
            panic!("expected input")
        };
        app.world_mut().get_mut::<InputControl>(entity).unwrap().spec = spec;
        app.world_mut().resource_mut::<ScriptRuntimeState>().start_story(make_story("alice"));
        let rendered = |app: &App| {
            app.world().get::<Text>(label).unwrap().0.replace('│', "")
        };
        app.update();
        assert_eq!(rendered(&app), "alice");
        {
            let mut runtime = app.world_mut().resource_mut::<ScriptRuntimeState>();
            let story = runtime.story_mut().unwrap();
            let revision = story.globals_revision();
            story.consume_response(ScriptRequestId(999), &crate::script::story::ScriptResponse::Continue).expect("advance");
            assert!(matches!(
                story.step().expect("mutate through alias"),
                Some(StoryRuntimeEvent::TaskEffect { .. })
            ));
            assert_ne!(story.globals_revision(), revision);
        }
        app.update();
        assert_eq!(rendered(&app), "bob");
        let root = app.world().get::<InputControl>(entity).unwrap().root;
        for name in ["clara", "dora"] {
            app.world_mut().entity_mut(root).insert(UiLocalState(BTreeMap::from([(
                "widgets.player".into(),
                Value::Map(hiraku_script::IndexMap::from([("name".into(), Value::String(name.into()))])),
            )])));
            app.update();
            assert_eq!(rendered(&app), name);
        }
        app.world_mut().entity_mut(root).remove::<UiLocalState>();
        app.update();
        assert_eq!(rendered(&app), "bob");
        app.world_mut().resource_mut::<ScriptRuntimeState>().start_story(make_story("erin"));
        app.update();
        assert_eq!(rendered(&app), "erin");
        assert!(
            app.world().resource::<Messages<UiCallbackRequest>>().is_empty(),
            "external updates never emit edit proposals"
        );
    }
}
