use crate::scene::{ChoiceOption, PickingInteraction, PointerButton, SceneSharedState, ScriptRequestId, ScriptResponse, ScriptResponseMessage, UiStyle};
use bevy::prelude::*;

#[derive(Resource, Default)]
pub(crate) struct SceneChoiceState {
    pub(crate) waiting: Option<ScriptRequestId>,
    pub(crate) options: Vec<ChoiceOption>,
}

#[derive(Component)]
pub(crate) struct ChoiceUi;

#[derive(Component)]
pub(crate) struct ChoiceButton {
    pub(crate) index: usize,
}

pub(crate) fn handle_choice_buttons(
    mut commands: Commands,
    mut choice_state: ResMut<SceneChoiceState>,
    ui_style: Res<UiStyle>,
    focus: Option<Res<super::focus::Selection>>,
    mut clicks: MessageReader<PointerClick>,
    mut interaction_query: Query<
        (Entity, &PickingInteraction, &mut BackgroundColor, &ChoiceButton),
        Changed<PickingInteraction>,
    >,
    button_query: Query<&ChoiceButton>,
    choice_ui: Query<Entity, (With<ChoiceUi>, Without<ChildOf>)>,
    scene: Option<Res<SceneSharedState>>,
) {
    if scene.is_some_and(|scene| !scene.0.input_mode.enabled) {
        clicks.clear();
        return;
    }
    for (entity, interaction, mut color, _) in &mut interaction_query {
        match super::focus::interaction(focus.as_deref(), entity, *interaction) {
            PickingInteraction::Pressed => *color = ui_style.choice_button_pressed.into(),
            PickingInteraction::Hovered => *color = ui_style.choice_button_hovered.into(),
            PickingInteraction::None => *color = ui_style.choice_button_bg.into(),
        }
    }
    for click in clicks.read() {
        if click.button != PointerButton::Primary {
            continue;
        }
        let Ok(button) = button_query.get(click.entity) else {
            continue;
        };
        resolve_choice(&mut commands, &mut choice_state, &choice_ui, button.index);
    }
}

pub(crate) fn handle_choice_action_input(
    mut actions: MessageReader<crate::input::HirakuActionInput>,
    mut commands: Commands,
    mut choice_state: ResMut<SceneChoiceState>,
    choice_ui: Query<Entity, (With<ChoiceUi>, Without<ChildOf>)>,
    text_focus: Option<Res<crate::input::HirakuTextFocus>>,
    scene: Option<Res<SceneSharedState>>,
) {
    let selected = actions.read().fold(None, |selected, action| {
        selected.or(match action.0 {
            crate::input::HirakuAction::Choice(index) => Some(index),
            _ => None,
        })
    });
    if scene.is_some_and(|scene| !scene.0.input_mode.enabled)
        || !crate::storage::storage_ready()
        || choice_state.waiting.is_none()
        || text_focus.is_some_and(|focus| focus.0.is_some())
    {
        return;
    }
    if let Some(index) = selected {
        resolve_choice(&mut commands, &mut choice_state, &choice_ui, index);
    }
}


pub(super) fn clear_choice_ui(
    commands: &mut Commands,
    choice_ui: &Query<Entity, (With<ChoiceUi>, Without<ChildOf>)>,
) {
    for entity in choice_ui.iter() {
        commands.entity(entity).try_despawn();
    }
}

fn resolve_choice(
    commands: &mut Commands,
    choice_state: &mut SceneChoiceState,
    choice_ui: &Query<Entity, (With<ChoiceUi>, Without<ChildOf>)>,
    index: usize,
) {
    let Some(selected) = choice_state.options.get(index).cloned() else {
        return;
    };
    let Some(done) = choice_state.waiting.take() else {
        return;
    };
    clear_choice_ui(commands, choice_ui);
    choice_state.options.clear();
    commands.write_message(ScriptResponseMessage {
        request: done,
        response: ScriptResponse::Choice(selected.value),
    });
}
