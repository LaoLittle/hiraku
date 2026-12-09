//! Virtual actor deadlines, not rendered poses. Fade ownership is per actor:
//! replacing one selected member must not dismiss an entire hide-all operation.
use super::{Duration, E, FRAME, ScriptRequestId, Wake};
use crate::{script::animation::AnimationSpec, state::SceneSnapshot};
use std::collections::{BTreeMap, HashMap};

type Pending = BTreeMap<ScriptRequestId, Wake>;
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(super) enum Channel { Placement, Motion, Tint, Blur, ColorGrade }
#[derive(Default)]
struct Actor {
    target: Option<([f32; 2], f32, f32)>,
    hide: Option<(ScriptRequestId, Duration)>,
}
#[derive(Default)]
pub(super) struct Actors(HashMap<String, Actor>);

impl Actors {
    pub(super) fn restore(&mut self, scene: &SceneSnapshot) {
        self.0.clear();
        self.0.extend(scene.character_positions.keys().map(|id| (id.clone(), Actor::default())));
    }

    pub(super) fn cancel_hide(&mut self, id: ScriptRequestId) {
        for state in self.0.values_mut() {
            if state.hide.is_some_and(|(owner, _)| owner == id) { state.hide = None; }
        }
    }

    fn release_unowned_hides(&self, pending: &mut Pending, now: Duration) {
        for (id, wake) in pending {
            if matches!(wake, Wake::Hiding(_)) && !self.0.values().any(|s| s.hide.is_some_and(|(owner, _)| owner == *id)) {
                *wake = Wake::At(now);
            }
        }
    }

    pub(super) fn advance(&mut self, now: Duration, pending: &mut Pending, scene: &mut SceneSnapshot) {
        self.0.retain(|id, actor| {
            if actor.hide.is_none_or(|(_, deadline)| deadline > now) { return true; }
            for wake in pending.values_mut() {
                if matches!(wake, Wake::Actor { actor, .. } if actor == id) { *wake = Wake::At(now); }
            }
            scene.character_positions.remove(id);
            scene.character_rotations.remove(id);
            false
        });
    }

    pub(super) fn command(&mut self, effect: &E, request: Option<ScriptRequestId>, now: Duration, pending: &mut Pending, scene: &mut SceneSnapshot) -> Option<Wake> {
        if let E::HideCharacter { actor_id, duration, .. } = effect {
            let owner = request.expect("actor hides are scheduled effects");
            let deadline = now + *duration;
            let mut selected = false;
            for (id, state) in &mut self.0 {
                if actor_id.as_ref().is_none_or(|actor| actor == id) {
                    state.hide = Some((owner, deadline));
                    selected = true;
                }
            }
            if duration.is_zero() { self.advance(now, pending, scene); }
            self.release_unowned_hides(pending, now);
            return Some(if selected && !duration.is_zero() { Wake::Hiding(deadline) } else { Wake::At(now + FRAME) });
        }
        let (id, lane, animation, replace) = match effect {
            E::ShowCharacter { actor_id, character_name, position, scale, rotation, placement_animation, .. } => {
                let target = (*position, *scale, *rotation);
                let state = if let Some(state) = self.0.get_mut(actor_id) { state }
                    else { self.0.entry(actor_id.clone()).or_default() };
                let replace = state.target.replace(target) != Some(target);
                let exiting = state.hide.take().is_some();
                if exiting { self.release_unowned_hides(pending, now); }
                if let Some(value) = scene.character_positions.get_mut(actor_id) { *value = *position; }
                else { scene.character_positions.insert(actor_id.clone(), *position); }
                if let Some(value) = scene.character_rotations.get_mut(actor_id) { *value = *rotation; }
                else { scene.character_rotations.insert(actor_id.clone(), *rotation); }
                if scene.character_catalog_names.get(actor_id) != Some(character_name) {
                    scene.character_catalog_names.insert(actor_id.clone(), character_name.clone());
                }
                (actor_id, Channel::Placement, placement_animation.as_ref(), replace)
            }
            E::ActorMotion { actor_id, transition, .. } => (actor_id, Channel::Motion, Some(&transition.animation), true),
            E::ActorTint { actor_id, animation, .. } => (actor_id, Channel::Tint, Some(animation), true),
            E::ActorColorGrade { actor_id, animation, .. } => (actor_id, Channel::ColorGrade, Some(animation), true),
            E::ActorBlur { actor_id, animation, .. } => (actor_id, Channel::Blur, Some(animation), true),
            E::StopActorMotion { actor_id } => (actor_id, Channel::Motion, None, true),
            _ => return None,
        };
        if !self.0.contains_key(id) { return Some(Wake::At(now + FRAME)); }
        let mut existing = None;
        for wake in pending.values_mut() {
            if let Wake::Actor { actor, channel, deadline } = wake && actor == id && *channel == lane {
                if replace { *wake = Wake::At(now); } else { existing = Some(*deadline); }
            }
        }
        let Some(spec) = animation else { return Some(Wake::At(now + FRAME)); };
        // A show to the same placement joins the trajectory; replacing an
        // expression or an interrupted alpha fade does not restart movement.
        let deadline = existing.unwrap_or_else(|| deadline(now, spec));
        Some(Wake::Actor { actor: id.clone(), channel: lane, deadline })
    }
}

fn deadline(now: Duration, spec: &AnimationSpec) -> Option<Duration> {
    (!spec.repeat).then(|| now + Duration::from_secs_f64(spec.seconds).max(FRAME))
}
