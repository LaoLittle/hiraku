//! Printer presentation is retained UI, not a MountedUi removal operation.
use crate::scene::ui_keyframes::Opacity;
use crate::script::story::{
    ScriptRequestId, ScriptResponse, ScriptResponseMessage, ScriptRuntimeState,
};
use crate::ui::OverlayUiState;
use bevy::prelude::*;
use std::time::Duration;

pub(crate) const DIALOGUE_OVERLAY: &str = "__role.dialogue";

#[derive(Component)]
pub(crate) struct PrinterUiRoot {
    visible: bool,
    opacity: Option<f32>,
    admission: Option<String>,
    hide: Option<PrinterHide>,
}
impl Default for PrinterUiRoot {
    fn default() -> Self {
        Self {
            visible: true,
            opacity: None,
            admission: None,
            hide: None,
        }
    }
}
struct PrinterHide {
    timer: Timer,
    from: f32,
    clear: bool,
    done: Option<ScriptRequestId>,
}
impl PrinterUiRoot {
    pub(super) fn presented(&self) -> bool {
        self.visible || self.hide.is_some()
    }
}

fn supersede(world: &mut World, request: Option<ScriptRequestId>) {
    let Some(request) = request else {
        return;
    };
    let error = world
        .resource_mut::<ScriptRuntimeState>()
        .supersede_effect_request(request)
        .err();
    if let Some(error) = error {
        world
            .resource_mut::<ScriptRuntimeState>()
            .fail(format!("printer replacement failed: {error}"));
        world
            .resource_mut::<crate::scene::command_runtime::PendingScriptCommands>()
            .discard_failed_story_commands();
    }
}

fn clear_hidden_dialogue(world: &mut World) {
    if let Some(mut scene) = world.get_resource_mut::<crate::state::SceneSharedState>() {
        if let Some(dialogue) = &mut scene.0.dialogue {
            dialogue.clear();
        }
        scene.0.dialogue_page_lines = 0;
    }
    let spans = if let Some(mut dialogue_state) = world.get_resource_mut::<crate::scene::DialogueState>() {
        dialogue_state.reveal = None;
        dialogue_state.utterance_start = 0;
        dialogue_state.keep_on_advance = false;
        std::mem::take(&mut dialogue_state.span_entities)
    } else {
        Vec::new()
    };
    for entity in spans {
        if let Ok(entity) = world.get_entity_mut(entity) {
            entity.despawn();
        }
    }
}

pub(crate) fn set_visible(
    world: &mut World,
    visible: bool,
    duration: Duration,
    clear: bool,
    done: Option<ScriptRequestId>,
) {
    let root = world
        .query_filtered::<Entity, With<PrinterUiRoot>>()
        .iter(world)
        .next();
    let Some(root) = root else {
        // Ingress must construct the bound component before presentation commands.
        if visible {
            world
                .resource_mut::<ScriptRuntimeState>()
                .fail("printer.show has no constructed dialogue component".into());
            world
                .resource_mut::<crate::scene::command_runtime::PendingScriptCommands>()
                .discard_failed_story_commands();
            return;
        }
        if clear {
            clear_hidden_dialogue(world);
        }
        // Hiding a printer that has never been presented has no fade to wait for.
        if let Some(done) = done {
            world.write_message(ScriptResponseMessage {
                request: done,
                response: ScriptResponse::Continue,
            });
        }
        return;
    };
    let previous = world.get_mut::<PrinterUiRoot>(root).unwrap().hide.take();
    supersede(world, previous.and_then(|hide| hide.done));
    if visible {
        let (was_visible, opacity, admission) = {
            let mut printer = world.get_mut::<PrinterUiRoot>(root).unwrap();
            let was_visible = printer.visible;
            printer.visible = true;
            (
                was_visible,
                printer.opacity.take(),
                printer.admission.take(),
            )
        };
        if !was_visible {
            let mut entity = world.entity_mut(root);
            entity.insert(Visibility::Inherited);
            entity.remove::<crate::scene::ui_visuals::ScreenFade>();
            if let Some(opacity) = opacity {
                entity.insert(Opacity(opacity));
            } else {
                entity.remove::<Opacity>();
            }
        }
        if let Some(admission) = admission {
            world
                .resource_mut::<OverlayUiState>()
                .roots
                .insert(admission, root);
        }
        if let Some(done) = done {
            world.write_message(ScriptResponseMessage {
                request: done,
                response: ScriptResponse::Continue,
            });
        }
    } else {
        // Removing input admission does not remove ownership, local state, children,
        // composition parameters, or the dialogue buffer.
        let admission = world
            .resource_mut::<OverlayUiState>()
            .roots
            .remove_entry(DIALOGUE_OVERLAY);
        world
            .resource_mut::<crate::ui::ScreenUiState>()
            .allowed_overlay_roots
            .retain(|entity| *entity != root);
        let current = world.get::<Opacity>(root).map(|opacity| opacity.0);
        let mut printer = world.get_mut::<PrinterUiRoot>(root).unwrap();
        if printer.visible {
            printer.opacity = current;
        }
        if let Some((admission, _)) = admission {
            printer.admission = Some(admission);
        }
        printer.visible = false;
        if duration.is_zero() {
            world.entity_mut(root).insert((Opacity(0.0), Visibility::Hidden));
            if clear {
                clear_hidden_dialogue(world);
            }
            if let Some(request) = done {
                world.write_message(ScriptResponseMessage {
                    request,
                    response: ScriptResponse::Continue,
                });
            }
        } else {
            printer.hide = Some(PrinterHide {
                timer: Timer::new(duration, TimerMode::Once),
                from: current.unwrap_or(1.0),
                clear,
                done,
            });
            world
                .entity_mut(root)
                .insert(Opacity(current.unwrap_or(1.0)));
        }
    }
    if world.contains_resource::<Messages<bevy::window::RequestRedraw>>() {
        world.write_message(bevy::window::RequestRedraw);
    }
}

/// Cancellation only touches the exact in-flight request. A late cancellation
/// from an interrupted hide cannot affect a newer hide or a restored printer.
pub(crate) fn cancel(world: &mut World, request: ScriptRequestId) {
    for mut printer in world.query::<&mut PrinterUiRoot>().iter_mut(world) {
        if printer
            .hide
            .as_ref()
            .is_some_and(|hide| hide.done == Some(request))
        {
            printer.hide = None;
        }
    }
}

pub(crate) fn clear(world: &mut World) {
    let roots: Vec<_> = world
        .query_filtered::<Entity, With<PrinterUiRoot>>()
        .iter(world)
        .collect();
    for root in roots {
        world.despawn(root);
    }
}

pub(crate) fn retire(world: &mut World) {
    let roots: Vec<_> = world
        .query_filtered::<Entity, With<PrinterUiRoot>>()
        .iter(world)
        .collect();
    for root in roots {
        let done = world
            .get_mut::<PrinterUiRoot>(root)
            .unwrap()
            .hide
            .take()
            .and_then(|hide| hide.done);
        supersede(world, done);
        world.despawn(root);
    }
}

/// A script may await this fade between two lines. Use the same clock as
/// stage transitions, not the unscaled UI clock used by player menus.
pub(crate) fn tick(
    mut commands: Commands,
    time: crate::scene::playback::StoryTime,
    mut printers: Query<(&mut PrinterUiRoot, &mut Opacity, &mut Visibility)>,
    mut responses: MessageWriter<ScriptResponseMessage>,
    mut redraw: crate::redraw::Redraw,
) {
    for (mut printer, mut opacity, mut visibility) in &mut printers {
        let Some(hide) = printer.hide.as_mut() else { continue };
        redraw.request();
        hide.timer.tick(time.transition_delta());
        opacity.0 = hide.from * (1.0 - hide.timer.fraction());
        if hide.timer.is_finished() {
            *visibility = Visibility::Hidden;
            let clear = hide.clear;
            if let Some(request) = hide.done {
                responses.write(ScriptResponseMessage { request, response: ScriptResponse::Continue });
            }
            printer.hide = None;
            if clear {
                commands.queue(clear_hidden_dialogue);
            }
        }
    }
}
