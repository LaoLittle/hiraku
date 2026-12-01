//! Mount-owned, exact-modifier shortcuts. Physical hosts retain their defaults for unbound input.
use super::{HirakuPointerId, HirakuTextFocus};
use crate::{scene::widgets::{UiCallbackKind, UiCallbackRequest}, ui::{OverlayUiState, ScreenSpec, ScreenUiState, UiCallback}};
use bevy::{ecs::system::SystemParam, picking::pointer::PointerId, prelude::*, reflect::enums::DynamicEnum};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers(u8);

impl Modifiers {
    pub fn from_keys(keys: &ButtonInput<KeyCode>) -> Self {
        use KeyCode::*;
        let bit = |a, b| u8::from(keys.any_pressed([a, b]));
        Self(bit(ShiftLeft, ShiftRight) | bit(ControlLeft, ControlRight) << 1
            | bit(AltLeft, AltRight) << 2 | bit(SuperLeft, SuperRight) << 3)
    }

    fn bit(name: &str) -> Option<u8> {
        Some(match name { "Shift" => 1, "Ctrl" => 2, "Alt" => 4, "Super" => 8, _ => return None })
    }

    pub(crate) fn has_named(self, name: &str) -> Option<bool> {
        Some(self.0 & Self::bit(name)? != 0)
    }
}

/// Modifiers of the release actually submitted to virtual picking this update.
/// A host splits batches with differently modified releases of the same pointer.
#[derive(Resource, Default)]
pub struct ClickModifiers(Option<(PointerId, Modifiers)>);

impl ClickModifiers {
    pub fn for_release(&mut self, pointer: HirakuPointerId, modifiers: Modifiers) {
        self.0 = Some((pointer.picking_id(), modifiers));
    }

    pub(crate) fn for_click(&self, pointer: PointerId) -> Modifiers {
        self.0.filter(|(id, _)| *id == pointer).map_or(Modifiers::default(), |(_, mods)| mods)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShortcutKey {
    Keyboard(KeyCode), Gamepad(GamepadButton), MouseRight, MouseMiddle, WheelUp, WheelDown,
    /// Logical cancel face after per-controller layout mapping, before default Back.
    GamepadCancel,
    MouseDragLeft, MouseDragRight, MouseDragUp, MouseDragDown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Chord(ShortcutKey, Modifiers);

impl Chord {
    pub(crate) fn parse(name: &str) -> Option<Self> {
        let mut parts = name.rsplit('+');
        let key = match parts.next()? {
            "MouseRight" => ShortcutKey::MouseRight, "MouseMiddle" => ShortcutKey::MouseMiddle,
            "WheelUp" => ShortcutKey::WheelUp, "WheelDown" => ShortcutKey::WheelDown,
            "MouseDragLeft" => ShortcutKey::MouseDragLeft, "MouseDragRight" => ShortcutKey::MouseDragRight,
            "MouseDragUp" => ShortcutKey::MouseDragUp, "MouseDragDown" => ShortcutKey::MouseDragDown,
            "GamepadCancel" => ShortcutKey::GamepadCancel,
            code if code.starts_with("Gamepad") => ShortcutKey::Gamepad(
                GamepadButton::from_reflect(&DynamicEnum::new(&code[7..], ()))?,
            ),
            // W3C physical key names (KeyJ, PageUp, F1, ...), parsed only when mounting a screen.
            code => ShortcutKey::Keyboard(KeyCode::from_reflect(&DynamicEnum::new(code, ()))?),
        };
        let mut mods = Modifiers::default();
        for name in parts {
            let bit = Modifiers::bit(name)?;
            if mods.0 & bit != 0 { return None; }
            mods.0 |= bit;
        }
        Some(Self(key, mods))
    }
}

#[derive(Component)]
pub(crate) struct ConfirmOnFaces;

#[derive(Component, Clone, Debug)]
pub(crate) struct Bindings(Arc<[(Chord, UiCallback)]>);

impl Bindings {
    pub(crate) fn new(bindings: impl Iterator<Item = (Chord, UiCallback)>) -> Self { Self(bindings.collect()) }
    pub(crate) fn get(&self, chord: Chord) -> Option<&UiCallback> {
        self.0.iter().find(|(key, _)| *key == chord).map(|(_, callback)| callback)
    }
}

pub(crate) fn mount(commands: &mut Commands, root: Entity, screen: &ScreenSpec) {
    if screen.confirm_on_faces { commands.entity(root).insert(ConfirmOnFaces); }
    else { commands.entity(root).remove::<ConfirmOnFaces>(); }
    if let Some(bindings) = &screen.shortcuts { commands.entity(root).insert(bindings.clone()); }
    else { commands.entity(root).remove::<Bindings>(); }
}

#[derive(SystemParam)]
pub struct ShortcutRouter<'w, 's> {
    focus: Option<Res<'w, HirakuTextFocus>>,
    host_time: Option<Res<'w, Time<Real>>>,
    screens: Option<Res<'w, ScreenUiState>>,
    overlays: Option<Res<'w, OverlayUiState>>,
    confirm_faces: Query<'w, 's, (), With<ConfirmOnFaces>>,
    roots: Query<'w, 's, (Entity, &'static Bindings, Option<&'static GlobalZIndex>, Option<&'static Node>, Option<&'static InheritedVisibility>)>,
}

impl ShortcutRouter<'_, '_> {
    pub fn confirm_on_faces(&self) -> bool {
        self.screens.as_ref().and_then(|s| s.active_root).is_some_and(|r| self.confirm_faces.contains(r))
    }

    pub fn restore_on_cancel(&self) -> bool {
        self.screens.as_ref().is_some_and(|s| s.interface_hidden) && self.roots.iter()
            .any(|(_, bindings, _, _, _)| bindings.get(Chord(ShortcutKey::GamepadCancel, Modifiers::default())).is_some())
    }
    pub fn has_gamepad_bindings(&self) -> bool {
        self.roots.iter().any(|(_, bindings, _, _, _)| bindings.0.iter().any(|(chord, _)| matches!(chord.0, ShortcutKey::Gamepad(_))))
    }
    fn binding(&self, chord: Chord) -> Option<(Entity, &UiCallback)> {
        if self.focus.as_ref().is_some_and(|focus| focus.0.is_some()) { return None; }
        let screens = self.screens.as_ref()?;
        let overlays = self.overlays.as_ref()?;
        self.roots.iter().filter_map(|(root, bindings, z, node, visible)| {
            if !screens.accepts_input(root, overlays) || node.is_some_and(|n| n.display == Display::None)
                || visible.is_some_and(|v| !v.get()) { return None; }
            Some(((z.map_or(0, |z| z.0), root), bindings.get(chord)?))
        }).max_by_key(|(order, _)| *order).map(|((_, root), cb)| (root, cb))
    }

    pub fn target(&self, key: ShortcutKey, mods: Modifiers) -> Option<Entity> {
        self.binding(Chord(key, mods)).map(|(root, _)| root)
    }

    pub fn dispatch(&self, key: ShortcutKey, mods: Modifiers, commands: &mut Commands) -> bool {
        let chord = Chord(key, mods);
        if let (Some(screens), Some(clock)) = (&self.screens, &self.host_time)
            && screens.shortcut_blocks.iter().any(|&(blocked, until)| blocked == chord && clock.elapsed() <= until)
        { return true; }
        let Some((root, handler)) = self.binding(chord) else { return false; };
        let mut callback = handler.clone();
        callback.modifiers = mods;
        commands.write_message(UiCallbackRequest { entity: root, root, callback, arguments: Vec::new(), kind: UiCallbackKind::Input });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::ui::{UiContext, evaluate_ui_component_named_with_args};

    #[test]
    fn physical_chords_dispatch_only_to_the_admitted_owner() {
        let screen = evaluate_ui_component_named_with_args(
            "memory://keyboard.ui.hks",
            r#"import ui.widgets.*; canvas {}.onShortcut("Shift+KeyJ") { if inputEvent.hasModifier("Shift") { audio.stopVoice() }; () }"#,
            UiContext::default(), &Default::default(), &Default::default(),
            &[crate::state::StoredValue::Map(Default::default())],
        ).unwrap();
        let mut app = App::new();
        app.init_resource::<HirakuTextFocus>().init_resource::<ScreenUiState>()
            .init_resource::<OverlayUiState>().init_resource::<Time<Real>>().add_message::<UiCallbackRequest>()
            .add_systems(Update, |router: ShortcutRouter, mut commands: Commands| {
                let key = ShortcutKey::Keyboard(KeyCode::KeyJ);
                assert!(!router.dispatch(key, Modifiers::default(), &mut commands));
                router.dispatch(key, Modifiers(1), &mut commands);
            });
        let overlay = app.world_mut().spawn((GlobalZIndex(30), screen.shortcuts.clone().unwrap())).id();
        let modal = app.world_mut().spawn((GlobalZIndex(10), screen.shortcuts.unwrap())).id();
        app.world_mut().resource_mut::<OverlayUiState>().roots.insert("overlay".into(), overlay);
        let fire = |app: &mut App| {
            app.update();
            app.world_mut().resource_mut::<Messages<UiCallbackRequest>>().drain().map(|r| {
                assert_eq!(r.callback.modifiers.has_named("Shift"), Some(true));
                r.root
            }).collect::<Vec<_>>()
        };
        assert_eq!(fire(&mut app), [overlay]);
        let deadline = std::time::Duration::from_millis(150);
        app.world_mut().resource_mut::<ScreenUiState>().shortcut_blocks.push((Chord::parse("Shift+KeyJ").unwrap(), deadline));
        app.world_mut().resource_mut::<Time<Real>>().advance_by(deadline);
        assert!(fire(&mut app).is_empty());
        app.world_mut().resource_mut::<Time<Real>>().advance_by(std::time::Duration::from_nanos(1));
        assert_eq!(fire(&mut app), [overlay]);
        app.world_mut().resource_mut::<ScreenUiState>().active_root = Some(modal);
        assert_eq!(fire(&mut app), [modal]);
        app.world_mut().resource_mut::<HirakuTextFocus>().0 = Some(modal);
        assert!(fire(&mut app).is_empty());
        assert!(Chord::parse("Shift+Shift+KeyJ").is_none());
        assert!(Chord::parse("Misspelled").is_none());
    }
}
