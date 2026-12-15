//! Navigation selects a live control, not a cursor coordinate. Confirmation is
//! resolved before pacing and root-level advance handlers see the action.
use bevy::{ecs::{query::QueryData, system::SystemParam}, picking::hover::PickingInteraction, prelude::*, ui::{CalculatedClip, ComputedStackIndex, ComputedUiRenderTargetInfo, InteractionDisabled}};
use bevy::ui_widgets::Button;
use hiraku_script::Value;
use crate::{input::{FocusCommand, HirakuAction, HirakuActionInput, HirakuPointerInput, HirakuScrollInput, HirakuTextFocus}, state::StoredValue, ui::{InputKind, OverlayUiState, ScreenUiButton, ScreenUiImageButton, ScreenUiState, ScreenUiToggle}};
use super::{RuntimeMenuButton, SceneChoiceState, SceneSharedState, ScriptResponseMessage, ScriptRuntimeState, choice::ChoiceButton, ui_timers::UiPressCallback, widgets::{InputControl, ToggleCallback, UiCallbackKind, UiCallbackRequest}};

#[derive(Resource, Default, PartialEq, Clone, Copy)]
pub(crate) struct Selection {
    pub(super) target: Option<Entity>,
    held: bool,
    slider: Option<f64>,
}

impl Selection {
    pub(super) fn captured(&self) -> Option<Entity> { self.target.filter(|_| self.held || self.slider.is_some()) }
}

/// Recomposition replaces child entities even when the same control is still on
/// screen. Rebind only to an unambiguous authored action in the *same* mount.
pub(super) fn remap(world: &mut World, root: Entity, next: &[Entity]) {
    let Some(focused) = world.get_resource::<Selection>().and_then(|s| s.target) else { return };
    #[derive(PartialEq)]
    struct Key<'a> {
        kind: u8,
        root: Entity,
        value: Option<&'a StoredValue>,
        action: Option<&'a Value>,
        hover: Option<(crate::ui::UiNodeOrigin, usize)>,
    }
    fn key(world: &World, e: Entity) -> Option<Key<'_>> {
        let (kind, root, value, handler) = if let Some(b) = world.get::<ScreenUiButton>(e) {
            (0, b.root, b.value.as_ref(), None)
        } else if let Some(b) = world.get::<ScreenUiImageButton>(e) {
            (1, b.root, b.value.as_ref(), None)
        } else if let Some(b) = world.get::<ToggleCallback>(e) {
            (2, b.root, None, b.callback.as_ref())
        } else if let Some(b) = world.get::<InputControl>(e) {
            let kind = match b.spec.kind { InputKind::Checkbox => 3, InputKind::TextInput { .. } => 4, InputKind::Slider { .. } => 5 };
            (kind, b.root, None, b.spec.on_change.as_ref().or(b.spec.on_commit.as_ref()))
        } else { return None; };
        let action = handler.or_else(|| world.get::<RuntimeMenuButton>(e).map(|b| &b.callback))
            .or_else(|| world.get::<UiPressCallback>(e).map(|b| &b.0)).map(|cb| cb.callable.as_ref());
        let hover = world.get::<crate::ui::HoverHandler>(e).map(|h| (h.site, h.occurrence));
        (value.is_some() || action.is_some() || hover.is_some()).then_some(Key { kind, root, value, action, hover })
    }
    fn visit(world: &World, entity: Entity, identity: &Key, found: &mut Option<Entity>) -> bool {
        if key(world, entity).as_ref() == Some(identity) && found.replace(entity).is_some() { return false; }
        world.get::<Children>(entity).is_none_or(|children| children.iter().all(|e| visit(world, e, identity, found)))
    }
    let Some(identity) = key(world, focused).filter(|k| k.root == root) else { return };
    let mut found = None;
    if next.iter().all(|&e| visit(world, e, &identity, &mut found)) && let Some(target) = found {
        world.resource_mut::<Selection>().target = Some(target);
    }
}

pub(super) fn interaction(selection: Option<&Selection>, entity: Entity, physical: PickingInteraction) -> PickingInteraction {
    match selection.filter(|s| s.target.is_some()) {
        Some(s) if s.target == Some(entity) => if s.held { PickingInteraction::Pressed } else { PickingInteraction::Hovered },
        Some(_) if physical == PickingInteraction::Hovered => PickingInteraction::None,
        _ => physical,
    }
}

#[derive(QueryData)]
struct Control {
    entity: Entity,
    geometry: &'static ComputedNode,
    transform: &'static UiGlobalTransform,
    order: &'static ComputedStackIndex,
    viewport: &'static ComputedUiRenderTargetInfo,
    visible: Option<&'static InheritedVisibility>,
    clip: Option<&'static CalculatedClip>,
    pick: Option<&'static Pickable>,
    physical: Option<&'static PickingInteraction>,
    button: Option<&'static ScreenUiButton>,
    image: Option<&'static ScreenUiImageButton>,
    click: Option<&'static RuntimeMenuButton>,
    press: Has<UiPressCallback>,
    input: Option<&'static InputControl>,
    toggle: Option<(&'static ScreenUiToggle, &'static ToggleCallback)>,
    choice: Option<&'static ChoiceButton>,
}

#[derive(Component)]
pub(super) struct HorizontalFocus;

#[derive(SystemParam)]
pub(crate) struct Controls<'w, 's> {
    targets: Query<'w, 's, Control, (With<Button>, Without<InteractionDisabled>)>,
    horizontal_roots: Query<'w, 's, (), With<HorizontalFocus>>,
    ancestors: Query<'w, 's, (Option<&'static ChildOf>, &'static Node, Has<InteractionDisabled>, Option<&'static super::ui_keyframes::Opacity>)>,
    choices: Res<'w, SceneChoiceState>,
    overlays: Res<'w, OverlayUiState>,
    scene: Res<'w, SceneSharedState>,
    runtime: Res<'w, ScriptRuntimeState>,
    dependencies: Option<Res<'w, crate::dependencies::ScriptDependencies>>,
    preparing: Option<Res<'w, super::PendingScriptCommands>>,
    exit: Option<Res<'w, crate::runtime_control::ExitDrain>>,
}

#[derive(Clone, Copy)]
pub(crate) struct Candidate { entity: Entity, order: u32, position: Vec2, hovered: bool }

impl Controls<'_, '_> {
    fn candidate(&self, control: &ControlItem<'_, '_>, screen: &ScreenUiState) -> Option<Candidate> {
        if control.geometry.is_empty() || control.visible.is_some_and(|v| !v.get())
            || control.pick.is_some_and(|p| !p.is_hoverable) { return None; }
        let root = if let Some(b) = control.button {
            if !b.enabled || !(control.click.is_some() || control.press || b.value.is_some() && screen.active_root == Some(b.root) && screen.waiting.is_some()) { return None; }
            Some(b.root)
        } else if let Some(b) = control.image {
            if !b.enabled || !(control.click.is_some() || control.press || b.value.is_some() && screen.active_root == Some(b.root) && screen.waiting.is_some()) { return None; }
            Some(b.root)
        } else if let Some((_, toggle)) = control.toggle {
            if !toggle.enabled || toggle.callback.is_none() { return None; } Some(toggle.root)
        } else if let Some(input) = control.input {
            if !input.spec.enabled || match input.spec.kind {
                InputKind::TextInput { .. } => false,
                InputKind::Checkbox => input.spec.on_change.is_none(),
                InputKind::Slider { .. } => input.spec.on_change.is_none() && input.spec.on_commit.is_none(),
            } { return None; }
            Some(input.root)
        } else if control.choice.is_some() && self.choices.waiting.is_some() { None }
        else { return None; };
        if root.map_or_else(|| screen.interface_hidden || screen.active_root.is_some() || screen.pending_root.is_some()
            || screen.closing_root.is_some() || !screen.stack.is_empty(), |root| !screen.accepts_input(root, &self.overlays)) { return None; }
        let mut entity = control.entity;
        while let Ok((parent, node, disabled, opacity)) = self.ancestors.get(entity) {
            if node.display == Display::None || disabled || opacity.is_some_and(|o| o.0 <= 0.) { return None; }
            if entity != control.entity && let Ok(parent) = self.targets.get(entity)
                && (parent.button.is_some_and(|b| !b.enabled) || parent.image.is_some_and(|b| !b.enabled)
                    || parent.toggle.is_some_and(|(_, b)| !b.enabled) || parent.input.is_some_and(|b| !b.spec.enabled)) {
                return None;
            }
            let Some(parent) = parent else { break }; entity = parent.parent();
        }
        // Intersect the transformed rectangle with the viewport and inherited
        // scroll clips. Partially visible rows remain reachable.
        let transform = control.transform.affine();
        let half = transform.matrix2.abs() * (control.geometry.size() * 0.5);
        let mut bounds = Rect::from_center_half_size(transform.translation, half)
            .intersect(Rect::from_corners(Vec2::ZERO, control.viewport.physical_size().as_vec2()));
        if let Some(clip) = control.clip {
            for part in clip.rects()? {
                let to_world = part.world_to_clip_local.inverse();
                bounds = bounds.intersect(Rect::from_center_half_size(to_world.transform_point2(part.rect.center()), to_world.matrix2.abs() * part.rect.half_size()));
            }
        }
        if bounds.is_empty() { return None; }
        Some(Candidate { entity: control.entity, order: control.order.0, position: bounds.center(),
            hovered: control.physical.is_some_and(|p| *p != PickingInteraction::None) })
    }
}

/// Only the two rendered horizontal links traverse this row. The list is
/// already in stack/document order and excludes disabled and clipped controls.
fn row_destination(candidates: &[Candidate], current: Option<Candidate>, direction: FocusCommand) -> Option<Entity> {
    let Some(current) = current else { return candidates.first().map(|c| c.entity) };
    let next = match direction {
        FocusCommand::Left => candidates.iter().rev().find(|c| c.order < current.order),
        FocusCommand::Right => candidates.iter().find(|c| c.order > current.order),
        _ => None,
    };
    Some(next.unwrap_or(&current).entity)
}

fn destination(candidates: &[Candidate], current: Option<Candidate>, direction: FocusCommand) -> Option<Entity> {
    use FocusCommand::*;
    let reverse = matches!(direction, Previous | Up | Left);
    let edge = || if reverse { candidates.last() } else { candidates.first() };
    let Some(current) = current else { return edge().map(|c| c.entity); };
    let selected = match direction {
        Next => candidates.iter().find(|c| c.order > current.order).or_else(edge),
        Previous => candidates.iter().rev().find(|c| c.order < current.order).or_else(edge),
        Left | Right | Up | Down => {
            let axis = match direction { Left => Vec2::NEG_X, Right => Vec2::X, Up => Vec2::NEG_Y, _ => Vec2::Y };
            candidates.iter().filter_map(|c| {
                let delta = c.position - current.position;
                let forward = delta.dot(axis);
                // Penalize perpendicular displacement: prefer the same row or column.
                (forward > 0.5).then(|| ((forward * forward + 4. * delta.perp_dot(axis).powi(2)), c))
            }).min_by(|a,b| a.0.total_cmp(&b.0).then_with(|| a.1.order.cmp(&b.1.order))).map(|p| p.1)
        }
        _ => None,
    };
    selected.map(|c| c.entity).or_else(|| {
        // A one-dimensional menu still accepts both arrow axes, just as
        // Tab/Shift-Tab traverse the original ordered links.
        let adjacent = if reverse { candidates.iter().rev().find(|c| c.order < current.order) }
            else { candidates.iter().find(|c| c.order > current.order) };
        adjacent.or_else(edge).map(|c| c.entity)
    })
}

fn slider_value(input: &InputControl, default: f64) -> f64 {
    match input.spec.value {
        StoredValue::Float(n) => n,
        StoredValue::Int(n) => n as f64,
        StoredValue::UInt(n) => n as f64,
        _ => default,
    }
}

pub(crate) fn route(
    mut input: MessageMutator<HirakuActionInput>, mut pointers: MessageReader<HirakuPointerInput>,
    mut scroll: MessageReader<HirakuScrollInput>, controls: Controls, mut screen: ResMut<ScreenUiState>,
    mut text: ResMut<HirakuTextFocus>, mut selection: ResMut<Selection>, mut candidates: Local<Vec<Candidate>>,
    mut callbacks: MessageWriter<UiCallbackRequest>, mut responses: MessageWriter<ScriptResponseMessage>,
    mut redraw: crate::redraw::Redraw,
) {
    use FocusCommand::*;
    let old = *selection;
    let mut next = old;
    let pointer = !pointers.is_empty() || !scroll.is_empty();
    pointers.clear(); scroll.clear();
    // Pointer activity relinquishes keyboard hover and any ongoing slider
    // edit. Commit only to a control which is still admitted.
    if old.target.is_none() && input.is_empty() { return; }
    let admitted = controls.scene.0.input_mode.enabled && !controls.runtime.restore_pending
        && !controls.runtime.is_failed() && !controls.dependencies.as_ref().is_some_and(|d| d.loading)
        && !controls.preparing.as_ref().is_some_and(|p| p.is_preparing())
        && !controls.exit.as_ref().is_some_and(|e| e.is_pending())
        && !controls.runtime.story().is_some_and(|s| s.blocks_ui_input()) && crate::storage::storage_ready();
    let live = |entity, screen: &ScreenUiState| controls.targets.get(entity).ok().and_then(|c| controls.candidate(&c, screen));
    if pointer {
        if admitted && let (Some(entity), Some(value)) = (old.target, old.slider)
            && live(entity, &screen).is_some() && let Ok(t) = controls.targets.get(entity) && let Some(input) = t.input {
            super::widgets::request(&mut callbacks, entity, input, Value::Number(value), true);
        }
        next = Selection::default();
    }
    let stale = next.target.is_some_and(|e| !admitted || live(e, &screen).is_none());
    if stale { next = Selection::default(); }
    for action in input.read() {
        let HirakuAction::Focus(command) = action.0 else { continue };
        if command == Release { next.held = false; continue; }
        if let Some(field) = text.0 {
            if !matches!(command, Next | Previous) || !admitted { continue; }
            next = Selection { target: Some(field), ..default() };
            text.0 = None;
        }
        if !admitted {
            if command == Confirm && !stale { action.0 = HirakuAction::NextDialogue; }
            continue;
        }
        if command == Confirm && stale && next.target.is_none() { continue; }
        if let Some(entity) = next.target
            && let Ok(target) = controls.targets.get(entity) && let Some(input) = target.input
            && let InputKind::Slider { min, max, vertical } = input.spec.kind
            && matches!((vertical, command), (true, Up | Down) | (false, Left | Right))
        {
            let delta = (max - min) / 100.;
            let previous = next.slider.unwrap_or_else(|| slider_value(input, min));
            let value = (previous + if matches!(command, Right | Down) { delta } else { -delta }).clamp(min, max);
            if value != previous {
                next.slider = Some(value);
                super::widgets::request(&mut callbacks, entity, input, Value::Number(value), false);
            }
            continue;
        }
        let current = next.target.and_then(|e| live(e, &screen));
        let row = screen.active_root.is_some_and(|root| controls.horizontal_roots.contains(root));
        let hovered = || controls.targets.iter().filter(|t| t.physical.is_some_and(|p| *p != PickingInteraction::None))
            .filter_map(|t| controls.candidate(&t, &screen)).max_by_key(|c| c.order);
        if command != Confirm {
            candidates.clear();
            candidates.extend(controls.targets.iter().filter_map(|t| controls.candidate(&t, &screen)));
            candidates.sort_unstable_by_key(|c| c.order);
            let origin = current.or_else(|| candidates.iter().rev().find(|c| c.hovered).copied());
            let target = if row && !matches!(command, Next | Previous) {
                row_destination(&candidates, origin, command)
            } else { destination(&candidates, origin, command) };
            if let (Some(value), Some(entity)) = (next.slider, next.target) && let Ok(t) = controls.targets.get(entity) && let Some(input) = t.input {
                super::widgets::request(&mut callbacks, entity, input, Value::Number(value), true);
            }
            next = Selection { target, ..default() };
            continue;
        }
        let candidate = current.or_else(hovered).or_else(|| {
            if !row { return None; }
            controls.targets.iter().filter_map(|t| controls.candidate(&t, &screen)).min_by_key(|c| c.order)
        });
        let Some(candidate) = candidate else { action.0 = HirakuAction::NextDialogue; continue; };
        let entity = candidate.entity;
        next.target = Some(entity);
        let Ok(target) = controls.targets.get(entity) else { continue; };
        next.held = true;
        if let Some(choice) = target.choice { action.0 = HirakuAction::Choice(choice.index); }
        else if let Some(input) = target.input {
            match input.spec.kind {
                InputKind::TextInput { .. } => text.0 = Some(entity),
                InputKind::Checkbox => if let StoredValue::Bool(value) = input.spec.value {
                    super::widgets::request(&mut callbacks, entity, input, Value::Bool(!value), false);
                },
                InputKind::Slider { min, .. } => {
                    let value = next.slider.take().unwrap_or_else(|| slider_value(input, min));
                    super::widgets::request(&mut callbacks, entity, input, Value::Number(value), true);
                }
            }
        } else if let Some((toggle, handler)) = target.toggle && let Some(callback) = &handler.callback {
            callbacks.write(UiCallbackRequest { entity, root: handler.root, callback: callback.clone(), arguments: vec![Value::Bool(!toggle.checked)], kind: UiCallbackKind::Input });
        } else if let Some(button) = target.click && let Some(root) = button.screen_root {
            callbacks.write(UiCallbackRequest { entity, root, callback: button.callback.clone(), arguments: vec![], kind: UiCallbackKind::Input });
        }
        if let Some((root, value)) = target.button.and_then(|b| b.value.as_ref().map(|v| (b.root,v))).or_else(|| target.image.and_then(|b| b.value.as_ref().map(|v| (b.root,v))))
            && Some(root) == screen.active_root {
            super::screen_ui::respond_to_button(value, &controls.runtime, &mut screen, &mut responses);
        }
    }
    if next != old { *selection = next; redraw.request(); }
}

#[derive(Component)]
pub(crate) struct KeyboardOutline;

/// Picking only adds its interaction component once a pointer hits a node. A
/// keyboard-only target must also participate in the existing visual systems.
pub(crate) fn invalidate_visuals(mut commands: Commands, selection: Res<Selection>,
    mut old: Local<Selection>, mut physical: Query<(Entity, &mut PickingInteraction)>,
    widgets: Query<(Option<&ScreenUiButton>, Option<&ScreenUiImageButton>, Option<&super::screen_ui::UiButtonContent>,
        Has<super::ui_visuals::HoverBrightness>, Has<super::ui_hover::HoverMotion>, Has<ChoiceButton>), With<Button>>,
    outlines: Query<Has<KeyboardOutline>, With<Outline>>,
) {
    if !selection.is_changed() || (old.target, old.held) == (selection.target, selection.held) { return; }
    if old.target.is_none() != selection.target.is_none() {
        // Switching input devices also changes the appearance under a stationary pointer.
        for (entity, mut p) in &mut physical {
            if *p != PickingInteraction::None || Some(entity) == old.target || Some(entity) == selection.target { p.set_changed(); }
        }
    } else {
        for entity in [old.target, selection.target].into_iter().flatten() {
            if let Ok((_, mut interaction)) = physical.get_mut(entity) { interaction.set_changed(); }
        }
    }
    if let Some(entity) = old.target && Some(entity) != selection.target && outlines.get(entity).is_ok_and(|owned| owned) {
        commands.entity(entity).remove::<(Outline, KeyboardOutline)>();
    }
    if let Some(entity) = selection.target {
        if !physical.contains(entity) { commands.entity(entity).try_insert(PickingInteraction::None); }
        // A control without an authored hover treatment still needs a visible
        // keyboard cursor. Never overwrite an existing host-provided outline.
        let has_visual = widgets.get(entity).is_ok_and(|(button, image, content, bright, motion, choice)| {
            bright || motion || choice || content.is_some_and(|c| c.hovered.is_some())
                || button.is_some_and(|b| b.hover_scale != 1.0 || b.hovered_texture.is_some()
                    || b.hovered_background != b.normal_background || b.hovered_text_color != b.normal_text_color)
                || image.is_some_and(|b| b.hover_scale != 1.0 || b.hovered_texture.is_some()
                    || b.hovered_rect.is_some() || b.hovered_node.is_some())
        });
        if !has_visual && !outlines.contains(entity) {
            commands.entity(entity).insert((Outline::new(px(2), px(0), Color::WHITE), KeyboardOutline));
        }
    }
    *old = *selection;
}

#[cfg(test)]
mod row_tests {
    use super::*;
    #[test]
    fn horizontal_focus_respects_ends_and_ignores_vertical_motion() {
        let items = [1, 3, 4].map(|order| Candidate { entity: Entity::from_bits(order as u64), order, position: Vec2::ZERO, hovered: false });
        let destination = |index: Option<usize>, command| row_destination(&items, index.map(|i| items[i]), command);
        use FocusCommand::*;
        assert_eq!(destination(None, Right), Some(items[0].entity));
        assert_eq!(destination(Some(0), Left), Some(items[0].entity));
        assert_eq!(destination(Some(1), Right), Some(items[2].entity));
        assert_eq!(destination(Some(2), Right), Some(items[2].entity));
        assert_eq!(destination(Some(1), Up), Some(items[1].entity));
        assert_eq!(destination(Some(1), Down), Some(items[1].entity));
    }
}
