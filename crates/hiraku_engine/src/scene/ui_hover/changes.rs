//! Observe physical UI hits without making decorative rectangles consume clicks.
use bevy::{ecs::system::SystemParam, picking::{backend::PointerHits, pointer::{PointerAction, PointerId, PointerInput}}, prelude::*};
use std::collections::{HashMap, HashSet};
use crate::ui::{HoverHandler, OverlayUiState, ScreenUiButton, ScreenUiImageButton, ScreenUiRoot, ScreenUiState, UiModels, UiNodeOrigin};
use crate::scene::widgets::{InputControl, ToggleCallback, UiCallbackKind, UiCallbackRequest, UiLocalState};

// (mount, linked callback site, occurrence at that site), not Bevy entity IDs:
// structural recomposition replaces all children while retaining the mount.
type HoverKey = (Entity, UiNodeOrigin, usize);

/// Toggle artwork shares one pick target; only the displayed image observes it.
#[derive(Component)]
pub(crate) struct ToggleVisual { target: Entity, checked: Option<bool> }

pub(crate) fn attach_toggle_visuals(commands: &mut Commands, target: Entity, handlers: &[Option<Box<HoverHandler>>; 2]) {
    let shared = matches!((&handlers[0], &handlers[1]), (Some(a), Some(b))
        if (a.site, a.occurrence) == (b.site, b.occurrence));
    for (i, handler) in handlers.iter().enumerate().take(if shared { 1 } else { 2 }) {
        if let Some(handler) = handler.as_deref() {
            commands.spawn((ChildOf(target), handler.clone(), ToggleVisual { target, checked: (!shared).then_some(i == 1) }));
        }
    }
}

#[derive(Clone, Copy)]
struct Pick {
    entity: Entity,
    order: f32,
    depth: f32,
    normalized: Option<Vec2>,
}

impl Pick {
    fn rank(&self, index: usize) -> (std::cmp::Reverse<bevy::math::FloatOrd>, bevy::math::FloatOrd, usize) {
        (std::cmp::Reverse(bevy::math::FloatOrd(self.order)), bevy::math::FloatOrd(self.depth), index)
    }
}

#[derive(Default)]
pub(crate) struct HoverEdges {
    previous: HashSet<HoverKey>,
    current: HashSet<HoverKey>,
    hovered: HashSet<Entity>,
    entries: Vec<(Entity, Entity)>,
    hits: HashMap<PointerId, Vec<Pick>>,
}

#[derive(SystemParam)]
pub(crate) struct HoverScene<'w, 's> {
    screens: Res<'w, ScreenUiState>,
    overlays: Res<'w, OverlayUiState>,
    focus: Option<Res<'w, crate::scene::focus::Selection>>,
    shared: Option<Res<'w, crate::state::SceneSharedState>>,
    runtime: Option<Res<'w, crate::script::story::ScriptRuntimeState>>,
    parents: Query<'w, 's, &'static ChildOf>,
    roots: Query<'w, 's, (), With<ScreenUiRoot>>,
    controls: Query<'w, 's, (Option<&'static ScreenUiButton>, Option<&'static ScreenUiImageButton>, Option<&'static ToggleCallback>, Option<&'static InputControl>)>,
    toggles: Query<'w, 's, &'static crate::ui::ScreenUiToggle>,
    children: Query<'w, 's, &'static Children>,
    geometry: Query<'w, 's, (&'static ComputedNode, &'static UiGlobalTransform)>,
    models: Res<'w, UiModels>,
    locals: Query<'w, 's, &'static UiLocalState>,
    evaluator: Local<'s, crate::script::ui::UiPropertyEvaluator>,
}

impl HoverScene<'_, '_> {
    fn hit_point(&self, mut hit: Entity, normalized: Vec2) -> Option<Vec2> {
        loop {
            if let Ok((node, transform)) = self.geometry.get(hit) {
                return Some(transform.transform_point2(normalized * node.size()));
            }
            // Text section hits refer to their containing layout node.
            hit = self.parents.get(hit).ok()?.parent();
        }
    }

    fn mask_contains(&self, target: Entity, mask: &[Rect], point: Vec2) -> bool {
        let Ok((node, transform)) = self.geometry.get(target) else { return false };
        let Some(inverse) = transform.try_inverse() else { return false };
        let local = inverse.transform_point2(point) + node.size() * 0.5;
        if !local.cmpge(Vec2::ZERO).all() || !local.cmplt(node.size()).all() { return false; }
        let logical = local * node.inverse_scale_factor();
        mask.iter().any(|rect| logical.cmpge(rect.min).all() && logical.cmplt(rect.max).all())
    }
}

pub(crate) fn dispatch(
    mut raw: MessageReader<PointerHits>,
    mut input: MessageReader<PointerInput>,
    pointers: Query<&PointerId>,
    pickable: Query<&Pickable>,
    mut handlers: Query<(Entity, &mut HoverHandler, Option<&ToggleVisual>)>,
    scene: HoverScene,
    mut edges: Local<HoverEdges>,
    mut output: MessageWriter<UiCallbackRequest>,
) {
    let HoverEdges { previous, current, hovered, entries, hits } = &mut *edges;
    if handlers.is_empty() {
        raw.clear(); input.clear(); previous.clear(); hits.clear();
        return;
    }
    // The UI picking backend reports clipped, transformed rectangles including
    // Pickable::IGNORE. Use its hits before hover-map filtering/capture: an
    // ignored container may observe its own rect without intercepting input
    // or duplicating a click on a button ancestor. A pressed/captured pointer
    // which physically leaves the rect must still deliver an exit.
    hits.retain(|id, _| pointers.iter().any(|pointer| pointer == id));
    for pointer in &pointers { hits.entry(*pointer).or_default().clear(); }
    for event in raw.read() {
        if let Some(picks) = hits.get_mut(&event.pointer) {
            picks.extend(event.picks.iter().map(|&(entity, ref hit)| Pick {
                entity, order: event.order, depth: hit.depth, normalized: hit.position.map(|p| p.truncate()),
            }));
        }
    }
    for event in input.read() {
        if matches!(event.action, PointerAction::Cancel) && let Some(picks) = hits.get_mut(&event.pointer_id) {
            picks.clear();
        }
    }
    hovered.clear();
    let mut visit = |hit: Entity, normalized: Option<Vec2>| {
        let mut point = None;
        let mut observe = |entity, target| {
            if let Ok((_, handler, _)) = handlers.get(entity)
                && !hovered.contains(&entity)
                && handler.mask.as_deref().is_none_or(|mask| {
                    point.get_or_insert_with(|| normalized.and_then(|p| scene.hit_point(hit, p)))
                        .is_some_and(|p| scene.mask_contains(target, mask, p))
                })
            {
                hovered.insert(entity);
            }
        };
        let mut entity = hit;
        loop {
            observe(entity, entity);
            if scene.toggles.contains(entity) && let Ok(children) = scene.children.get(entity) {
                for child in children.iter() { observe(child, entity); }
            }
            let Ok(parent) = scene.parents.get(entity) else { break };
            entity = parent.parent();
        }
    };
    let focused = scene.focus.as_deref().and_then(|s| s.target);
    if let Some(target) = focused { visit(target, Some(Vec2::ZERO)); }
    for picks in hits.values().filter(|_| focused.is_none()) {
        // Only the nearest blocker matters. Match Bevy's descending camera
        // order, ascending depth and stable submission order for tied hits.
        let blocker = picks.iter().enumerate()
            .filter(|(_, p)| pickable.get(p.entity).map_or(true, |policy| policy.should_block_lower))
            .map(|(i, p)| p.rank(i)).min();
        for (i, pick) in picks.iter().enumerate() {
            if blocker.is_some_and(|limit| pick.rank(i) > limit) { continue; }
            let hit = pick.entity;
            let policy = pickable.get(hit).ok();
            if handlers.contains(hit) || policy.is_none_or(|policy| policy.is_hoverable) {
                visit(hit, pick.normalized);
            }
        }
    }
    current.clear();
    let accepts_input = scene.shared.as_ref().is_none_or(|shared| shared.0.input_mode.enabled)
        && !scene.runtime.as_ref().and_then(|runtime| runtime.story()).is_some_and(|story| story.blocks_ui_input());
    for (entity, mut handler, visual) in &mut handlers {
        let target = visual.map_or(entity, |v| v.target);
        let mut owner = target;
        let mut enabled = visual.is_none_or(|v| v.checked.is_none_or(|checked|
            scene.toggles.get(target).is_ok_and(|toggle| toggle.checked == checked)));
        while !scene.roots.contains(owner) {
            if let Ok((button, image, toggle, input)) = scene.controls.get(owner) {
                enabled &= button.is_none_or(|c| c.enabled) && image.is_none_or(|c| c.enabled)
                    && toggle.is_none_or(|c| c.enabled) && input.is_none_or(|c| c.spec.enabled);
            }
            let Ok(parent) = scene.parents.get(owner) else { break };
            owner = parent.parent();
        }
        let key = (owner, handler.site, handler.occurrence);
        let was = previous.contains(&key);
        if !accepts_input || !scene.screens.accepts_input(owner, &scene.overlays) {
            // A covered mount cannot dispatch input. Compare again when it is
            // admitted, rather than replaying an enter or dropping its exit.
            if was { current.insert(key); }
            continue;
        }
        if let Some(binding) = handler.reactive_enabled.as_deref_mut() {
            let local = crate::scene::screen_ui::refresh_local_binding(entity, binding, &scene.parents, &scene.locals);
            let model = scene.models.is_changed() && crate::script::ui::refresh_ui_property_models(binding, &scene.models);
            if local || model {
                handler.enabled = match scene.evaluator.evaluate(binding, &scene.models) {
                    Ok(hiraku_script::Value::Bool(value)) => value,
                    Ok(value) => {
                        crate::script::report_ui_value_error("UI hover enabled", "Bool", &value);
                        false
                    }
                    Err(error) => { error.report_property("hover enabled expression failed"); false }
                };
            }
        }
        let now = enabled && handler.enabled && hovered.contains(&entity);
        if now { current.insert(key); }
        if now && !was { entries.push((entity, owner)); }
        if was && !now { emit(&mut output, entity, owner, &handler, false); }
    }
    // Exit the old region before entering the next one (e.g. sibling tooltips).
    for (entity, owner) in entries.drain(..) {
        if let Ok((_, handler, _)) = handlers.get(entity) { emit(&mut output, entity, owner, handler, true); }
    }
    std::mem::swap(previous, current);
}

fn emit(output: &mut MessageWriter<UiCallbackRequest>, entity: Entity, root: Entity, handler: &HoverHandler, hovered: bool) {
    output.write(UiCallbackRequest { entity, root, callback: handler.callback.clone(),
        arguments: vec![hiraku_script::Value::Bool(hovered)], kind: UiCallbackKind::Hover(handler.site, handler.occurrence) });
}
