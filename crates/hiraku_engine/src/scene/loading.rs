//! Optional script-defined loading presentation. It is not a modal story call
//! and never participates in the story's response/wait protocol.
use crate::scene::{BTreeMap, PendingScriptCommands, ScriptRuntimeState, StoredValue, TermCatalog, TextureCatalog, UiFonts, UiStyle, UserSettings, VfsResource, command_runtime, spawn_screen_ui_with_cache};
use bevy::prelude::*;
use command_runtime::ui_preparation::{UiInput, UiPoll, UiPreparation};

#[derive(Component)]
pub(crate) struct LoadingUi;

#[allow(clippy::too_many_arguments)]
pub(crate) fn sync(
    mut commands: Commands,
    state: Res<crate::dependencies::ScriptDependencies>,
    runtime: Res<ScriptRuntimeState>,
    vfs: Option<Res<VfsResource>>,
    (preferences, models): (Option<Res<UserSettings>>, Res<crate::ui::UiModels>),
    textures: Option<Res<TextureCatalog>>,
    terms: Option<Res<TermCatalog>>,
    fonts: Option<Res<UiFonts>>,
    style: Option<Res<UiStyle>>,
    assets: Res<AssetServer>,
    roots: Query<Entity, With<LoadingUi>>,
    mut attempted: Local<Option<(String, u32)>>,
    mut pending: Local<Option<UiPreparation>>,
    mut redraw: crate::redraw::Redraw,
    (exit, script_commands, mut preview_cache): (
        Option<Res<crate::runtime_control::ExitDrain>>,
        Option<Res<PendingScriptCommands>>,
        Option<ResMut<super::save_preview::SavePreviewCache>>,
    ),
) {
    let source_loading = script_commands.as_ref().is_some_and(|commands| commands.is_preparing_navigation());
    if (!state.loading && !source_loading) || exit.as_ref().is_some_and(|exit| exit.is_pending()) {
        for entity in &roots {
            commands.entity(entity).try_despawn();
        }
        *pending = None;
        *attempted = None;
        return;
    }
    let Some(path) = runtime.ui_registry.get("loading") else {
        *pending = None;
        return;
    };
    let (Some(vfs), Some(preferences), Some(fonts), Some(style)) = (vfs, preferences, fonts, style)
    else {
        return;
    };
    let preparation = if let Some(preparation) = pending.take() {
        preparation
    } else {
        let fraction = state.progress(&assets);
        let key = (path.clone(), (fraction * 100.0) as u32);
        if attempted.as_ref() == Some(&key) {
            return;
        }
        *attempted = Some(key);
        let input = crate::script::ui::UiPayload::from_stored(&StoredValue::Float(fraction))
            .and_then(|argument| {
            UiInput::capture(
                path,
                &runtime,
                &vfs,
                &preferences,
                &models,
                textures.as_deref(),
                terms.as_deref(),
                BTreeMap::new(),
                Some(vec![argument]),
            )
        });
        match input {
            Ok(input) => UiPreparation::new(input),
            Err(error) => {
                crate::script::emit_script_diagnostic(
                    "failed to render loading UI (using black fallback):",
                    &error,
                );
                return;
            }
        }
    };
    match preparation.advance(
        runtime.generation(),
        crate::storage::storage_ready(),
        &mut redraw,
    ) {
        UiPoll::Waiting(preparation) => *pending = Some(preparation),
        UiPoll::Ready(prepared) => {
            if prepared.target != *path {
                return;
            }
            for entity in &roots {
                commands.entity(entity).try_despawn();
            }
            let spawned = spawn_screen_ui_with_cache(
                &mut commands,
                &assets,
                preview_cache.as_deref_mut(),
                &fonts,
                &style,
                &prepared.screen,
                false,
            );
            commands.entity(spawned.root).insert((
                LoadingUi,
                Visibility::Inherited,
                GlobalZIndex(i32::MAX),
            ));
        }
        UiPoll::Failed(error) => crate::script::emit_script_diagnostic(
            "failed to render loading UI (using black fallback):",
            &error,
        ),
        UiPoll::Cancelled => {
            *attempted = None;
            redraw.request();
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
