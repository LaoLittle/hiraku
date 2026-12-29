//! Multi-contact recognition runs in host sample order, before virtual picking can turn a release into a click.
use super::{HirakuPointerId, HirakuPointerInput, HirakuPointerPhase};
use crate::scene::widgets::{UiCallbackKind, UiCallbackRequest};
use crate::script::story::{RuntimeGeneration, ScriptRuntimeState};
use crate::ui::{OverlayUiState, ScreenSpec, ScreenUiState, UiCallback};
use bevy::{ecs::system::SystemParam, prelude::*};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Gesture { TwoTap, ThreePress, Swipe(Swipe) }

pub(crate) use super::stroke::Direction as Swipe;

const DIRECTIONS: [Swipe; 4] = [Swipe::Up, Swipe::Down, Swipe::Left, Swipe::Right];

/// A stroke belongs to the UI that accepted its initial contact. A direction
/// change beyond the dead zone invalidates the stroke without producing a click.
#[derive(Clone)]
pub(super) struct Stroke {
    owners: [Option<Entity>; 4],
    path: super::stroke::CardinalStroke,
    ambiguous: bool,
    pub(super) captured: bool,
}

impl Stroke {
    pub(super) fn update(&mut self, delta: Vec2, canvas_height: u32) {
        if self.ambiguous || self.owners.iter().all(Option::is_none) { return; }
        self.path.update(delta, super::stroke::CardinalStroke::threshold(canvas_height));
        if let Some(direction) = self.path.direction() {
            self.captured |= self.owners[direction as usize].is_some();
        }
    }

    pub(super) fn cancel(&mut self) { self.ambiguous = true; }
}

#[derive(Component)]
struct Handlers {
    two: Option<UiCallback>,
    three: Option<UiCallback>,
    swipes: Option<Box<[Option<UiCallback>; 4]>>,
}

impl Handlers {
    fn get(&self, gesture: Gesture) -> Option<&UiCallback> {
        match gesture {
            Gesture::TwoTap => self.two.as_ref(),
            Gesture::ThreePress => self.three.as_ref(),
            Gesture::Swipe(direction) => self.swipes.as_ref()?[direction as usize].as_ref(),
        }
    }
}

pub(crate) fn mount(commands: &mut Commands, root: Entity, screen: &ScreenSpec) {
    if screen.on_two_finger_tap.is_some() || screen.on_three_finger_press.is_some() || screen.on_swipe.is_some() {
        commands.entity(root).try_insert(Handlers {
            two: screen.on_two_finger_tap.clone(), three: screen.on_three_finger_press.clone(),
            swipes: screen.on_swipe.clone(),
        });
    } else {
        commands.entity(root).try_remove::<Handlers>();
    }
}

#[derive(Default)]
struct Contacts {
    down: Vec<u64>,
    starts: u8,
    two_owner: Option<Entity>,
    three_seen: bool,
    canceled: bool,
    captured: bool,
}

#[derive(Default)]
pub(super) struct Decision {
    pub(super) consume: bool,
    pub(super) capture_started: bool,
    fire: Option<(Gesture, Entity)>,
}

impl Contacts {
    fn reset(&mut self) {
        self.down.clear();
        self.starts = 0;
        self.two_owner = None;
        self.three_seen = false;
        self.canceled = false;
        self.captured = false;
    }

    fn sample(&mut self, id: u64, phase: HirakuPointerPhase, mut owner: impl FnMut(Gesture) -> Option<Entity>) -> Decision {
        let mut decision = Decision::default();
        let was_captured = self.captured;
        match phase {
            HirakuPointerPhase::Press if !self.down.contains(&id) => {
                self.down.push(id);
                self.starts = self.starts.saturating_add(1);
                if self.starts == 2 && !self.canceled {
                    self.two_owner = owner(Gesture::TwoTap);
                    self.captured |= self.two_owner.is_some();
                } else {
                    self.two_owner = None;
                }
                if self.down.len() == 3 && !self.canceled && !self.three_seen {
                    self.three_seen = true;
                    if let Some(root) = owner(Gesture::ThreePress) {
                        decision.fire = Some((Gesture::ThreePress, root));
                        self.captured = true;
                    }
                }
            }
            HirakuPointerPhase::Release | HirakuPointerPhase::Cancel => {
                let Some(index) = self.down.iter().position(|&down| down == id) else {
                    // An orphaned release (e.g. after session replacement) is not a click.
                    return Decision { consume: true, ..default() };
                };
                self.down.swap_remove(index);
                self.canceled |= phase == HirakuPointerPhase::Cancel;
                if self.down.is_empty() {
                    if !self.canceled && let Some(root) = self.two_owner && owner(Gesture::TwoTap) == Some(root) {
                        decision.fire = Some((Gesture::TwoTap, root));
                    }
                    decision.consume = self.captured;
                    self.reset();
                    return decision;
                }
            }
            _ => {}
        }
        decision.consume = self.captured;
        decision.capture_started = self.captured && !was_captured;
        decision
    }
}

#[derive(SystemParam)]
pub(crate) struct MultiTouch<'w, 's> {
    contacts: Local<'s, Contacts>,
    generation: Local<'s, Option<RuntimeGeneration>>,
    runtime: Option<Res<'w, ScriptRuntimeState>>,
    targets: Targets<'w, 's>,
}

#[derive(SystemParam)]
struct Targets<'w, 's> {
    screens: Option<Res<'w, ScreenUiState>>,
    overlays: Option<Res<'w, OverlayUiState>>,
    roots: Query<'w, 's, (&'static Handlers, Option<&'static GlobalZIndex>, Option<&'static Node>, Option<&'static InheritedVisibility>)>,
}

impl Targets<'_, '_> {
    fn owner(&self, gesture: Gesture) -> Option<Entity> {
        let screens = self.screens.as_ref()?;
        let overlays = self.overlays.as_ref()?;
        if screens.interface_hidden || screens.closing_root.is_some() || screens.is_transitioning() { return None; }
        let eligible = |root| {
            let (handlers, layer, node, visible) = self.roots.get(root).ok()?;
            handlers.get(gesture)?;
            if node.is_some_and(|n| n.display == Display::None) || visible.is_some_and(|v| !v.get()) { return None; }
            Some(layer.map_or(0, |z| z.0))
        };
        let modal = screens.active_root.and_then(|root| Some((eligible(root)?, "", root)));
        let overlay = overlays.roots.iter().filter_map(|(name, &root)| {
            screens.accepts_input(root, overlays).then_some(())?;
            Some((eligible(root)?, name.as_str(), root))
        }).max();
        modal.into_iter().chain(overlay).max().map(|(_, _, root)| root)
    }

    fn fire(&self, gesture: Gesture, root: Entity, commands: &mut Commands) {
        let callback = self.roots.get(root).expect("selected root").0.get(gesture).expect("selected handler");
        commands.write_message(UiCallbackRequest { entity: root, root, callback: callback.clone(), arguments: Vec::new(), kind: UiCallbackKind::Input });
    }
}

impl MultiTouch<'_, '_> {
    pub(super) fn active_ids(&self) -> &[u64] { &self.contacts.down }

    pub(super) fn reset(&mut self, mut cancel: impl FnMut(u64)) {
        for &id in &self.contacts.down { cancel(id); }
        self.contacts.reset();
    }

    pub(super) fn synchronize(&mut self, cancel: impl FnMut(u64)) {
        let generation = self.runtime.as_ref().map(|runtime| runtime.generation());
        if *self.generation != generation {
            self.reset(cancel);
            *self.generation = generation;
        }
    }

    pub(super) fn begin_stroke(&self) -> Stroke {
        Stroke {
            owners: DIRECTIONS.map(|direction| self.targets.owner(Gesture::Swipe(direction))),
            path: Default::default(),
            ambiguous: self.active_ids().len() != 1,
            captured: false,
        }
    }

    pub(super) fn end_stroke(&self, stroke: &Stroke, commands: &mut Commands) {
        if !stroke.ambiguous && let Some(direction) = stroke.path.direction()
            && let Some(root) = stroke.owners[direction as usize]
            && self.targets.owner(Gesture::Swipe(direction)) == Some(root)
        {
            self.targets.fire(Gesture::Swipe(direction), root, commands);
        }
    }

    pub(super) fn sample(&mut self, sample: &HirakuPointerInput, commands: &mut Commands) -> Decision {
        let HirakuPointerId::Touch(id) = sample.pointer else { return Decision::default() };
        let decision = self.contacts.sample(id, sample.phase, |gesture| self.targets.owner(gesture));
        if let Some((gesture, root)) = decision.fire {
            self.targets.fire(gesture, root, commands);
        }
        decision
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use HirakuPointerPhase::*;

    #[test]
    fn two_overlapping_contacts_fire_only_on_final_release() {
        let root = Entity::PLACEHOLDER;
        let mut contacts = Contacts::default();
        for (id, phase, consume) in [(9, Press, false), (2, Press, true), (9, Move, true), (2, Release, true)] {
            let d = contacts.sample(id, phase, |_| Some(root));
            assert_eq!(d.consume, consume);
            assert!(d.fire.is_none());
        }
        let d = contacts.sample(9, Release, |_| Some(root));
        assert!(d.consume);
        assert_eq!(d.fire, Some((Gesture::TwoTap, root)));
        assert!(!contacts.sample(2, Press, |_| Some(root)).consume);
    }

    #[test]
    fn third_down_is_immediate_and_exclusive_until_all_up() {
        let mut contacts = Contacts::default();
        let root = Entity::PLACEHOLDER;
        let events = [(0, Press), (1, Press), (2, Press), (2, Press), (2, Release),
            (3, Press), (0, Release), (1, Release), (3, Release)];
        for (index, (finger, phase)) in events.into_iter().enumerate() {
            let d = contacts.sample(finger, phase, |_| Some(root));
            assert_eq!(d.fire, (index == 2).then_some((Gesture::ThreePress, root)));
        }
    }

    #[test]
    fn canceled_replaced_and_nonoverlapping_pairs_do_not_tap() {
        let sequences: &[&[_]] = &[
            &[(0, Press), (1, Press), (0, Cancel), (1, Release)],
            &[(0, Press), (1, Press), (0, Release), (2, Press), (1, Release), (2, Release)],
            &[(0, Press), (0, Release), (1, Press), (1, Release)],
        ];
        for &events in sequences {
            let mut contacts = Contacts::default();
            for &(id, phase) in events {
                assert!(contacts.sample(id, phase, |_| Some(Entity::PLACEHOLDER)).fire.is_none());
            }
        }
    }
}
