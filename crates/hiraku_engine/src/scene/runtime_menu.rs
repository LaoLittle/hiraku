use crate::scene::{AnimationState, BTreeMap, ChoiceUi, DialogueCharSpan, DialogueHistoryState, DialogueRoot, DialogueState, FrontendState, HintText, LineText, OverlayUiState, PendingCharacterShows, PendingScriptCommands, PendingWaits, PickingInteraction, PointerButton, RuntimeCommand, SceneChoiceState, SceneSharedState, SceneSnapshot, ScreenUiButton, ScreenUiImageButton, ScreenUiState, ScriptCommand, ScriptRequestId, ScriptResponseMessage, ScriptRuntimeState, SettingsCommand, SpeakerText, StageState, SystemParam, TermCatalog, TextureCatalog, UiStyle, UserSettings, VfsResource, VoiceState, advance_dialogue, clear_choice_ui, clear_overlay_ui, clear_screen_ui, find_component_ancestor, finish_all_voices, info, load_save_data, restore_scene_snapshot};
#[cfg(test)]
use crate::scene::{ScriptResponse, StoredValue, StoryRuntime};
use bevy::prelude::*;

use crate::script::story::{PreparedLoad, RecoveryMode, prepare_story_load};
use crate::storage::StorageTask;

type PreparedLoadResult = Result<PreparedLoad, String>;

#[derive(Default)]
pub(crate) struct PendingSaveLoad {
    request: Option<SaveLoadRequest>,
    task: Option<StorageTask<PreparedLoad>>,
    slot: String,
    from_memory_history: bool,
    story_request: Option<ScriptRequestId>,
    generation: Option<crate::script::story::RuntimeGeneration>,
}

struct SaveLoadRequest {
    slot: String,
    history: Option<Result<crate::state::SaveGameData, String>>,
    vfs: VfsResource,
    settings: UserSettings,
    program: Option<crate::script::story::StoryProgram>,
    mode: RecoveryMode,
}

pub(crate) struct DeferredUiEffects {
    effects: Vec<crate::ui::UiEffect>,
    root: Option<Entity>,
    generation: crate::script::story::RuntimeGeneration,
    storage_failure_serial: u64,
}

struct ComputedUiCallback {
    effects: Vec<crate::ui::UiEffect>,
    globals: BTreeMap<String, hiraku_script::Value>,
    activity: hiraku_storage::RuntimeActivity,
}

pub(crate) struct PendingUiCallback {
    task: StorageTask<ComputedUiCallback>,
    activity: hiraku_storage::RuntimeActivity,
    root: Option<Entity>,
    callback: crate::ui::UiCallback,
    release_owner: Option<Entity>,
    generation: crate::script::story::RuntimeGeneration,
}

fn callback_is_live(
    ctx: &RuntimeMenuContext, root: Option<Entity>, callback: &crate::ui::UiCallback,
    release_owner: Option<Entity>,
) -> bool {
    let Some(root) = root else { return release_owner.is_none(); };
    if !ctx.entities.contains(root) { return false; }
    let live_release = release_owner.is_some_and(|entity| ui_release_is_live(ctx, root, entity, callback));
    (release_owner.is_none() || live_release)
        && (live_release || ctx.screen_state.accepts_input(root, &ctx.overlay_state))
}

fn commit_callback_globals(
    ctx: &mut RuntimeMenuContext, root: Option<Entity>, callback: &crate::ui::UiCallback,
    updated: BTreeMap<String, hiraku_script::Value>,
) {
    if let Some(root) = root && let Ok(mut local) = ctx.local_states.get_mut(root) {
        for (name, value) in updated {
            if callback.owned_globals.contains(&name) || name.starts_with("__ui_state.") {
                local.0.insert(name, value);
            }
        }
    }
}

fn prepare_load(request: SaveLoadRequest) -> PreparedLoadResult {
    let save = match request.history {
        Some(result) => result?,
        None => load_save_data(&request.slot).map_err(|e| e.to_string())?,
    };
    prepare_story_load(
        &request.vfs,
        save,
        &request.settings,
        request.program,
        request.mode,
    )
}

const HOST_JUMP_SLOT: &str = "host:jump";

async fn prepare_load_after_writes(request: SaveLoadRequest) -> PreparedLoadResult {
    if request.slot != HOST_JUMP_SLOT {
        hiraku_storage::wait_for_durability()
            .await
            .map_err(|error| error.to_string())?;
    }
    prepare_load(request)
}

struct CommittedLoad {
    scene: SceneSnapshot,
    history: crate::script::story::PreparedHistory,
    presentation_effects: Vec<crate::script::capabilities::StoryEffect>,
    outcome: crate::script::story::RecoveryOutcome,
}

fn finish_prepared_load(
    runtime: &mut ScriptRuntimeState,
    generation: crate::script::story::RuntimeGeneration,
    owner: Option<ScriptRequestId>,
    result: PreparedLoadResult,
) -> Result<Option<CommittedLoad>, String> {
    if runtime.generation() != generation || owner.is_some_and(|request| !runtime.owns_request(request)) {
        return Ok(None);
    }
    runtime.restore_pending = false;
    match result {
        Ok(prepared) => {
            runtime.apply_restored(prepared.runtime);
            Ok(Some(CommittedLoad {
                scene: prepared.scene,
                history: prepared.history,
                presentation_effects: prepared.presentation_effects,
                outcome: prepared.outcome,
            }))
        }
        Err(error) => {
            if owner.is_some() { runtime.fail(format!("storage.load failed: {error}")); }
            Err(error)
        }
    }
}


/// Marker for an application-owned modal layered above Hiraku's script UI.
#[derive(Component)]
pub(crate) struct PauseMenuRoot;

#[derive(Component)]
pub(crate) struct RuntimeMenuButton {
    pub(crate) callback: crate::ui::UiCallback,
    /// Modal screen which owns this action.
    pub(crate) screen_root: Option<Entity>,
}

#[derive(SystemParam)]
pub(crate) struct RuntimeMenuContext<'w, 's> {
    host_time: Option<Res<'w, Time<Real>>>,
    pub(crate) fades: Query<'w, 's, &'static super::ui_visuals::ScreenFade>,
    modal_instances: Query<'w, 's, &'static super::screen_ui::ModalInstanceId>,
    pub(crate) preview: Res<'w, super::save_preview::SavePreview>,
    pub(crate) local_states: Query<'w, 's, &'static mut super::widgets::UiLocalState>,
    pub(crate) commands: Commands<'w, 's>,
    pub(crate) asset_server: Res<'w, AssetServer>,
    pub(crate) textures: Res<'w, TextureCatalog>,
    audio: Option<Res<'w, crate::audio::AudioCatalog>>,
    pub(crate) terms: Res<'w, TermCatalog>,
    pub(crate) vfs: Res<'w, VfsResource>,
    pub(crate) shared_state: ResMut<'w, SceneSharedState>,
    pub(crate) script_runtime: ResMut<'w, ScriptRuntimeState>,
    pub(crate) frontend: ResMut<'w, FrontendState>,
    pub(crate) user_settings: Res<'w, UserSettings>,
    printer_settings: Option<Res<'w, crate::vfs::settings::PrinterSettings>>,
    pub(crate) models: ResMut<'w, crate::ui::UiModels>,
    pub(crate) effects: MessageWriter<'w, super::screen_ui::UiEffectMessage>,
    pub(crate) ui_style: Res<'w, UiStyle>,
    pub(crate) dialogue_history: ResMut<'w, DialogueHistoryState>,
    pub(crate) stage: ResMut<'w, StageState>,
    pub(crate) waits: ResMut<'w, PendingWaits>,
    pub(crate) pending_script_commands: ResMut<'w, PendingScriptCommands>,
    pub(crate) dialogue_state: ResMut<'w, DialogueState>,
    pub(crate) pacing: Option<ResMut<'w, super::playback::FastForward>>,
    pub(crate) choice_state: ResMut<'w, SceneChoiceState>,
    pub(crate) screen_state: ResMut<'w, ScreenUiState>,
    pub(crate) overlay_state: ResMut<'w, OverlayUiState>,
    pub(crate) animations: ResMut<'w, AnimationState>,
    pub(crate) voice_state: ResMut<'w, VoiceState>,
    pub(crate) pending_characters: ResMut<'w, PendingCharacterShows>,
    pub(crate) dialogue_chars: Query<'w, 's, &'static mut DialogueCharSpan>,
    pub(crate) responses: MessageWriter<'w, ScriptResponseMessage>,
    pub(crate) choice_ui_roots: Query<'w, 's, Entity, (With<ChoiceUi>, Without<ChildOf>)>,
    pub(crate) dialogue_root:
        Query<'w, 's, &'static mut Visibility, (With<DialogueRoot>, Without<HintText>)>,
    pub(crate) speaker_text: Query<'w, 's, &'static mut Text, (With<SpeakerText>, Without<LineText>)>,
    pub(crate) line_text: Query<'w, 's, &'static mut Text, (With<LineText>, Without<SpeakerText>)>,
    pub(crate) clicks: MessageReader<'w, 's, PointerClick>,
    click_modifiers: Option<Res<'w, crate::input::shortcut::ClickModifiers>>,
    pub(crate) widget_callbacks: MessageReader<'w, 's, super::widgets::UiCallbackRequest>,
    pub(crate) entities: Query<'w, 's, Entity>,
    pub(crate) press_callbacks: Query<'w, 's, &'static super::ui_timers::UiPressCallback>,
    hover_callbacks: Query<'w, 's, (Entity, &'static crate::ui::HoverHandler)>,
    pub(crate) action_query: Query<
        'w,
        's,
        (
            &'static RuntimeMenuButton,
            Option<&'static ScreenUiButton>,
            Option<&'static ScreenUiImageButton>,
        ),
    >,
    pub(crate) parents: Query<'w, 's, &'static ChildOf>,
    /// Authored visibility, so a `.visible(false)` button never accepts clicks.
    visibilities: Query<'w, 's, &'static Visibility, Without<DialogueRoot>>,
    movies: Option<Res<'w, super::PendingMovieWaits>>,
    pub(crate) images: Query<'w, 's, &'static mut ImageNode>,
    pub(crate) stage_provenance: Option<ResMut<'w, crate::stage_inspect::StageProvenanceTable>>,
    pub(crate) stage_overrides: Option<ResMut<'w, crate::stage_inspect::StageOverrideState>>,
    pub(crate) host_checkpoints: Option<ResMut<'w, crate::runtime_control::HostCheckpointCache>>,
}

impl RuntimeMenuContext<'_, '_> {
    fn interrupt_fast_forward(&mut self) {
        if self.dialogue_history.seek.forward.is_some() {
            self.dialogue_history.seek.forward = None;
        }
        super::playback::cancel_latched_fast_forward(
            &mut self.dialogue_state, &mut self.shared_state, &mut self.script_runtime,
        );
        if !self.dialogue_state.fast_forward_held && let Some(pacing) = self.pacing.as_mut() {
            pacing.stop();
        }
    }
}

pub(crate) fn update_runtime_menu_button_visuals(
    ui_style: Res<UiStyle>,
    screen_state: Res<ScreenUiState>,
    overlay_state: Res<OverlayUiState>,
    mut buttons: Query<
        (
            &PickingInteraction,
            &mut BackgroundColor,
            &RuntimeMenuButton,
            Option<&ScreenUiButton>,
            Option<&ScreenUiImageButton>,
        ),
        Changed<PickingInteraction>,
    >,
) {
    for (interaction, mut color, button, screen_button, image_button) in &mut buttons {
        if let Some(root) = button.screen_root
            && !screen_state.accepts_input(root, &overlay_state)
        {
            continue;
        }
        if screen_button.is_some_and(|button| !button.enabled) || screen_button.is_some() {
            continue;
        }
        if image_button.is_some() {
            *color = Color::NONE.into();
            continue;
        }
        *color = match *interaction {
            PickingInteraction::Pressed => ui_style.choice_button_pressed.into(),
            PickingInteraction::Hovered => ui_style.choice_button_hovered.into(),
            PickingInteraction::None => ui_style.choice_button_bg.into(),
        };
    }
}

fn restore_frontend_scene(
    commands: &mut Commands,
    asset_server: &AssetServer,
    shared_state: &mut SceneSharedState,
    stage: &mut StageState,
    dialogue_state: &mut DialogueState,
    choice_state: &mut SceneChoiceState,
    choice_ui: &Query<Entity, (With<ChoiceUi>, Without<ChildOf>)>,
    dialogue_root: &mut Query<&mut Visibility, (With<DialogueRoot>, Without<HintText>)>,
    speaker_text: &mut Query<&mut Text, (With<SpeakerText>, Without<LineText>)>,
    line_text: &mut Query<&mut Text, (With<LineText>, Without<SpeakerText>)>,
    user_settings: &UserSettings,
    frontend: &mut FrontendState,
    mut snapshot: SceneSnapshot,
) {
    clear_choice_ui(commands, choice_ui);
    snapshot.input_mode.clamp_playback();
    shared_state.0 = snapshot.clone();
    restore_scene_snapshot(
        commands,
        asset_server,
        stage,
        dialogue_state,
        choice_state,
        dialogue_root,
        speaker_text,
        line_text,
        user_settings,
        snapshot,
    );

    frontend.notice = None;
    frontend.runtime_started = true;
}

#[derive(Default)]
pub(crate) struct PendingUiReleases {
    cursor: bevy::ecs::message::MessageCursor<super::widgets::UiCallbackRequest>,
    pending: std::collections::BTreeMap<Entity, super::widgets::UiCallbackRequest>,
    /// Timer/frame callbacks and hover edges retained across an I/O suspension.
    queued: Vec<super::widgets::UiCallbackRequest>,
}

fn scheduled_is_live(ctx: &RuntimeMenuContext<'_, '_>, request: &super::widgets::UiCallbackRequest) -> bool {
    ctx.entities.contains(request.root) && ctx.screen_state.contains_mount(request.root, &ctx.overlay_state)
}

/// A suspended callback may allow a structural rebuild before the next edge.
/// Rebind to the same authored region, never an old capture or a new mount.
fn refresh_hover_owner(ctx: &RuntimeMenuContext<'_, '_>, request: &mut super::widgets::UiCallbackRequest) -> bool {
    let super::widgets::UiCallbackKind::Hover(site, occurrence) = request.kind else { return true };
    if ctx.hover_callbacks.get(request.entity).is_ok_and(|(_, handler)|
        handler.site == site && handler.occurrence == occurrence) { return true; }
    for (entity, handler) in &ctx.hover_callbacks {
        if handler.site != site || handler.occurrence != occurrence { continue; }
        let mut owner = entity;
        while owner != request.root {
            let Ok(parent) = ctx.parents.get(owner) else { break };
            owner = parent.parent();
        }
        if owner == request.root {
            request.entity = entity;
            request.callback = handler.callback.clone();
            return true;
        }
    }
    false
}

fn ui_release_is_live(
    ctx: &RuntimeMenuContext<'_, '_>,
    root: Entity,
    entity: Entity,
    callback: &crate::ui::UiCallback,
) -> bool {
    let mut owner = entity;
    while owner != root {
        let Ok(parent) = ctx.parents.get(owner) else { return false };
        owner = parent.parent();
    }
    ctx.entities.contains(entity)
        && ctx.entities.contains(root)
        && ctx.screen_state.contains_mount(root, &ctx.overlay_state)
        && ctx.local_states.contains(root)
        && ctx.press_callbacks.get(entity).is_ok_and(|current| {
            std::sync::Arc::ptr_eq(&current.0.callable, &callback.callable)
        })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_runtime_menu_buttons(
    mut redraw: crate::redraw::Redraw,
    mut ctx: RuntimeMenuContext,
    mut deferred: Local<Option<DeferredUiEffects>>,
    mut pending_load: Local<PendingSaveLoad>,
    dependencies: Option<Res<crate::dependencies::ScriptDependencies>>,
    mut releases: Local<PendingUiReleases>,
    requests: Res<Messages<super::widgets::UiCallbackRequest>>,
    exit: Option<Res<crate::runtime_control::ExitDrain>>,
    mut pending_callback: Local<Option<PendingUiCallback>>,
) {
    // A storage/load gate drops ordinary input, but cannot discard the one
    // release transition that ends a previously accepted held control.
    let PendingUiReleases { cursor, pending, queued } = &mut *releases;
    for request in cursor.read(&requests) {
        if request.kind == super::widgets::UiCallbackKind::Release
            && request.arguments.as_slice() == [hiraku_script::Value::Bool(false)]
        {
            pending.insert(request.entity, request.clone());
        } else if matches!(request.kind, super::widgets::UiCallbackKind::Scheduled | super::widgets::UiCallbackKind::Hover(..)) {
            queued.push(request.clone());
        }
    }
    pending.retain(|_, request| ui_release_is_live(&ctx, request.root, request.entity, &request.callback));
    queued.retain_mut(|request| scheduled_is_live(&ctx, request) && refresh_hover_owner(&ctx, request));
    if exit.as_ref().is_some_and(|exit| exit.is_pending()) {
        *pending_load = PendingSaveLoad::default();
        *pending_callback = None;
        queued.clear();
        ctx.clicks.clear();
        ctx.widget_callbacks.clear();
        return;
    }
    if pending_callback.as_ref().is_some_and(|pending|
        pending.generation != ctx.script_runtime.generation()
            || !callback_is_live(&ctx, pending.root, &pending.callback, pending.release_owner))
    {
        *pending_callback = None;
    }
    if let Some(pending) = pending_callback.as_mut() {
        ctx.clicks.clear();
        ctx.widget_callbacks.clear();
        if !hiraku_storage::has_runtime_waker() { redraw.request(); }
        let Some(result) = pending.task.take() else { return; };
        let pending = pending_callback.take().expect("inspected callback task");
        match result {
            Ok(ComputedUiCallback { effects, globals, activity }) => {
                commit_callback_globals(&mut ctx, pending.root, &pending.callback, globals);
                // The callback's UI effects are accepted by dispatch below, not
                // by the worker. Earlier profile writes already own byte receipts.
                drop(activity);
                drop(pending.activity);
                dispatch_ui_effects(&mut ctx, effects, &mut deferred, &mut pending_load, pending.root);
                if pending_load.request.is_some() { redraw.request(); }
            }
            Err(error) => crate::script::emit_ui_diagnostic(
                "UI callback failed", pending.callback.origin.as_deref(), &error,
            ),
        }
        // The I/O wake may have been the last frame in a reactive host.
        if !queued.is_empty() { redraw.request(); }
        return;
    }
    if pending_load.generation.is_some_and(|generation| generation != ctx.script_runtime.generation())
        || pending_load.story_request.is_some_and(|request| !ctx.script_runtime.owns_request(request))
    {
        // UI-initiated loads have no story request but still belong to one session.
        *pending_load = PendingSaveLoad::default();
    }
    if deferred.as_ref().is_some_and(|batch| batch.generation != ctx.script_runtime.generation()
        || batch.storage_failure_serial != ctx.script_runtime.ui_storage_failure_serial
        || batch.root.is_some_and(|root| ctx.local_states.get(root).is_err()))
    {
        *deferred = None;
    }
    if pending_load.request.is_none()
        && pending_load.task.is_none()
        && let Some(save) = ctx.script_runtime.host_checkpoint_load_pending.take()
    {
        queue_load(&mut ctx, &mut pending_load, HOST_JUMP_SLOT.to_owned(), Some(Ok(save)), None);
    }
    if pending_load.request.is_none() && pending_load.task.is_none()
        && let Some((slot, request)) = ctx.script_runtime.storage_load_pending.take()
        && ctx.script_runtime.owns_request(request)
    {
        queue_load(&mut ctx, &mut pending_load, slot, None, Some(request));
    }
    // Give earlier effects a complete frame to submit their audio players,
    // including on executors which run tasks on the browser's main thread.
    if let Some(request) = pending_load.request.take() {
        redraw.request();
        ctx.clicks.clear();
        ctx.widget_callbacks.clear();
        pending_load.task = Some(StorageTask::spawn(prepare_load_after_writes(request)));
        return;
    }
    if let Some(task) = pending_load.task.as_mut() {
        if !hiraku_storage::has_runtime_waker() { redraw.request(); }
        ctx.clicks.clear();
        ctx.widget_callbacks.clear();
        if let Some(result) = task.take() {
            pending_load.task = None;
            let story_request = pending_load.story_request.take();
            let generation = pending_load.generation.take().expect("queued load generation");
            let is_host_jump = pending_load.slot == HOST_JUMP_SLOT;
            let from_memory_history = pending_load.from_memory_history;
            match finish_prepared_load(&mut ctx.script_runtime, generation, story_request, result) {
                Ok(Some(committed)) => {
                    finish_load(&mut ctx, committed, is_host_jump, from_memory_history);
                    // Wake the next story dispatch even if this storage wake was
                    // the reactive runner's last frame. It mounts the saved UI.
                    redraw.request();
                    if !is_host_jump {
                        info!("loaded save slot `{}`", pending_load.slot);
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    if is_host_jump {
                        ctx.script_runtime.host_checkpoint_load_failed = true;
                        redraw.request();
                    } else {
                        let context = format!("failed to restore slot `{}`", pending_load.slot);
                        if story_request.is_some() {
                            super::command_runtime::fail_runtime(
                                &mut ctx.script_runtime, &mut ctx.pending_script_commands, &context, &error,
                            );
                        } else {
                            crate::script::emit_script_diagnostic(&context, &error);
                        }
                        ctx.frontend.notice = Some(format!(
                            "Failed to load slot {}: {error}",
                            pending_load.slot
                        ));
                    }
                }
            }
        }
        return;
    }
    if dependencies.is_some_and(|d| d.loading) {
        ctx.clicks.clear();
        ctx.widget_callbacks.clear();
        return;
    }
    let cleanup_only = matches!(
        hiraku_storage::runtime_status(), hiraku_storage::RuntimeStorageStatus::Failed(_),
    );
    if !crate::storage::storage_ready() || ctx.pending_script_commands.is_preparing() {
        ctx.clicks.clear();
        ctx.widget_callbacks.clear();
        if !cleanup_only { return; }
        // Failed storage must not strand held input. Only exact parked release
        // callbacks survive; their native failures still follow normal errors.
        *deferred = None;
    }
    if let Some(batch) = deferred.take() {
        redraw.request();
        dispatch_ui_effects(&mut ctx, batch.effects, &mut deferred, &mut pending_load, batch.root);
        ctx.clicks.clear();
        ctx.widget_callbacks.clear();
        return;
    }
    // Disabled input and unskippable movies consume, rather than defer, user
    // clicks. Scheduled UI callbacks are not input and still run.
    let user_input = cleanup_only
        || (ctx.shared_state.0.input_mode.enabled
            && !ctx
                .script_runtime
                .story()
                .is_some_and(|story| story.blocks_ui_input()));
    if !user_input {
        ctx.clicks.clear();
        ctx.widget_callbacks.clear();
    }
    let mut invocations = Vec::new();
    for click in ctx.clicks.read() {
        if click.button != PointerButton::Primary {
            continue;
        }
        let Some(button_entity) =
            find_component_ancestor(click.entity, &ctx.action_query, &ctx.parents)
        else {
            continue;
        };
        let Ok((button, screen_button, image_button)) = ctx.action_query.get(button_entity) else {
            continue;
        };
        if let Some(root) = button.screen_root
            && !ctx.screen_state.accepts_input(root, &ctx.overlay_state)
        {
            continue;
        }
        if screen_button.is_some_and(|button| !button.enabled) {
            continue;
        }
        if image_button.is_some_and(|button| !button.enabled) {
            continue;
        }
        if super::widgets::hidden_in_hierarchy(button_entity, &ctx.visibilities, &ctx.parents) {
            continue;
        }
        // The action may replace or cover this node before picking emits a
        // later interaction transition. Restore its release visual now.
        if let Some(image_button) = image_button {
            if let Ok(mut image) = ctx.images.get_mut(button_entity) {
                restore_image_source(
                    &mut image,
                    &image_button.normal_texture,
                    &image_button.normal_atlas,
                    image_button.normal_rect,
                );
            }
            ctx.commands.entity(button_entity).try_insert((
                BackgroundColor(Color::NONE),
                UiTransform::IDENTITY,
                image_button.normal_node.clone(),
            ));
        } else if let Some(screen_button) = screen_button {
            ctx.commands.entity(button_entity).try_insert((
                BackgroundColor(screen_button.normal_background),
                UiTransform::IDENTITY,
            ));
            if let Some(text_entity) = screen_button.text_entity {
                ctx.commands
                    .entity(text_entity)
                    .try_insert(TextColor(screen_button.normal_text_color));
            }
            if let Some(texture) = screen_button.normal_texture.as_ref() {
                if let Ok(mut image) = ctx.images.get_mut(button_entity) {
                    restore_image_source(
                        &mut image,
                        texture,
                        &screen_button.normal_atlas,
                        screen_button.normal_rect,
                    );
                }
            }
        } else {
            ctx.commands
                .entity(button_entity)
                .try_insert(BackgroundColor(ctx.ui_style.choice_button_bg));
        }
        let mut callback = button.callback.clone();
        if let Some(mods) = &ctx.click_modifiers {
            callback.modifiers = mods.for_click(click.pointer.id);
        }
        invocations.push((button.screen_root, callback, Vec::new(), None, None));
    }
    for request in ctx.widget_callbacks.read() {
        if request.kind == super::widgets::UiCallbackKind::Input
            && ctx.entities.contains(request.entity)
            && ctx.screen_state.accepts_input(request.root, &ctx.overlay_state)
        {
            invocations.push((
                Some(request.root), request.callback.clone(), request.arguments.clone(), None, None,
            ));
        }
    }
    if user_input {
        for request in releases.pending.values() {
            if request.arguments.as_slice() == [hiraku_script::Value::Bool(false)]
                && ui_release_is_live(&ctx, request.root, request.entity, &request.callback)
            {
                invocations.push((
                    Some(request.root), request.callback.clone(), request.arguments.clone(), Some(request.entity), None,
                ));
            }
        }
    }
    for request in std::mem::take(&mut releases.queued) {
        if matches!(request.kind, super::widgets::UiCallbackKind::Hover(..)) && (!user_input || cleanup_only) {
            if !cleanup_only { releases.queued.push(request); }
            continue;
        }
        invocations.push((
            Some(request.root), request.callback.clone(), request.arguments.clone(), None, Some(request),
        ));
    }
    let mut queue = invocations.into_iter();
    'invocations: while let Some((root, mut callback, arguments, release_owner, scheduled)) = queue.next() {
        if let Some(entity) = release_owner { releases.pending.remove(&entity); }
        if !callback_is_live(&ctx, root, &callback, release_owner) {
            // A covered screen's elapsed timer fires once it is on top again.
            if let Some(request) = scheduled.filter(|request| scheduled_is_live(&ctx, request)) {
                releases.queued.push(request);
            }
            continue;
        }
        let elapsed = ctx.host_time.as_ref().map_or(0, |t| t.elapsed().as_nanos());
        callback.dispatch_time = hiraku_script::ScriptDuration::from_nanos(elapsed.min(i64::MAX as u128) as i64);
        // A callback can change local UI state without emitting a story
        // command. Allow the dependent layout/visual systems to finish too.
        redraw.request();
        let story = ctx.script_runtime.story();
        let local_globals = root.and_then(|root| ctx.local_states.get(root).ok());
        let mut globals = std::collections::BTreeMap::new();
        if let Some(local) = local_globals {
            for (name, value) in &local.0 {
                if name.starts_with("__ui_state.") {
                    globals.insert(name.clone(), value.clone());
                }
            }
        }
        for name in callback.required_globals.iter() {
            let value = if let Some(value) = local_globals.and_then(|local| local.0.get(name)) {
                Some(value.clone())
            } else if let Some(story) = story {
                match story.export_global(name) {
                    Ok(value) => value,
                    Err(error) => {
                        crate::script::emit_ui_diagnostic(
                            "UI callback input failed", callback.origin.as_deref(), &error.to_string(),
                        );
                        continue 'invocations;
                    }
                }
            } else {
                None
            };
            if let Some(value) = value {
                globals.insert(name.clone(), value);
            }
        }
        // Dispatch can precede the model-sync system; sample current host
        // services here rather than relying on the previous frame's snapshot.
        ctx.models.set_preferences(&ctx.user_settings);
        ctx.models.set_countdowns(
            ctx.script_runtime
                .story()
                .map(|story| story.named_countdowns())
                .unwrap_or_default(),
        );
        let (effects, updated) = match crate::script::ui::start_ui_callback_with_args(
            &callback, &globals, &ctx.models, arguments,
        ) {
            Ok(crate::script::ui::UiCallbackProgress::Ready(result)) => result,
            Ok(crate::script::ui::UiCallbackProgress::Io(continuation)) => {
                let activity = match hiraku_storage::begin_runtime_activity() {
                    Ok(activity) => activity,
                    Err(error) => {
                        crate::script::emit_ui_diagnostic("UI callback failed", callback.origin.as_deref(), &error.to_string());
                        continue;
                    }
                };
                let worker_activity = match hiraku_storage::begin_runtime_activity() {
                    Ok(activity) => activity,
                    Err(error) => {
                        crate::script::emit_ui_diagnostic("UI callback failed", callback.origin.as_deref(), &error.to_string());
                        continue;
                    }
                };
                let task = StorageTask::spawn(async move {
                    let activity = worker_activity;
                    if !activity.is_current() { return Err("UI callback session was reset".into()); }
                    let (effects, globals) = continuation.finish().await.map_err(|error| error.to_string())?;
                    Ok(ComputedUiCallback { effects, globals, activity })
                });
                *pending_callback = Some(PendingUiCallback {
                    task, activity, root, callback, release_owner,
                    generation: ctx.script_runtime.generation(),
                });
                if !hiraku_storage::has_runtime_waker() { redraw.request(); }
                releases.queued.extend(queue.filter_map(|invocation| invocation.4));
                return;
            }
            Err(error) => {
                crate::script::emit_ui_diagnostic("UI callback failed", callback.origin.as_deref(), &error.to_string());
                continue;
            }
        };
        commit_callback_globals(&mut ctx, root, &callback, updated);
        dispatch_ui_effects(&mut ctx, effects, &mut deferred, &mut pending_load, root);
        if pending_load.request.is_some() || pending_load.task.is_some() {
            redraw.request();
            releases.queued.extend(queue.filter_map(|invocation| invocation.4));
            break;
        }
        if !crate::storage::storage_ready() || ctx.pending_script_commands.is_preparing() {
            releases.queued.extend(queue.filter_map(|invocation| invocation.4));
            return;
        }
    }
}

fn finish_load(
    ctx: &mut RuntimeMenuContext,
    mut committed: CommittedLoad,
    is_host_jump: bool,
    from_memory_history: bool,
) {
    if let Some(cache) = ctx.host_checkpoints.as_deref_mut() {
        cache.on_runtime_load(&ctx.script_runtime, is_host_jump, from_memory_history);
    }
    if let Some(ovr) = ctx.stage_overrides.as_deref_mut() {
        ovr.clear_all();
    }
    if let Some(table) = ctx.stage_provenance.as_deref_mut() {
        if let Some(restored) = table.pending_restore.take() {
            table.restore_entries(restored);
        } else {
            table.clear();
        }
    }
    abort_runtime_waiters(
        &mut ctx.commands,
        &mut ctx.waits,
        &mut ctx.dialogue_state,
        &mut ctx.choice_state,
        &mut ctx.screen_state,
        &mut ctx.pending_script_commands,
        &mut ctx.pending_characters,
        &mut ctx.animations,
        &mut ctx.voice_state,
        &ctx.choice_ui_roots,
    );
    clear_overlay_ui(&mut ctx.commands, &mut ctx.overlay_state);
    clear_screen_ui(&mut ctx.commands, &mut ctx.screen_state);
    if committed.history.reconstructed {
        ctx.dialogue_history.install_aligned(
            committed.history.entries,
            committed.history.records,
        );
    } else {
        ctx.dialogue_history.restore(committed.history.entries);
        ctx.dialogue_history.restore_records(committed.history.records);
    }
    ctx.dialogue_history
        .set_next_id_at_least(committed.history.min_next_id);
    let localization = ctx.models.localization.clone();
    ctx.dialogue_history.localization = localization.clone();
    let previous = ctx
        .dialogue_history
        .rerender(&localization)
        .map(|(previous, _)| previous);
    ctx.dialogue_history.sync_dialogue_page(
        &mut committed.scene,
        previous.as_deref(),
        committed.history.seek_cursor.history_end,
    );
    ctx.dialogue_history
        .restore_seek(committed.history.seek_points, committed.history.seek_cursor);
    restore_frontend_scene(
        &mut ctx.commands,
        &ctx.asset_server,
        &mut ctx.shared_state,
        &mut ctx.stage,
        &mut ctx.dialogue_state,
        &mut ctx.choice_state,
        &ctx.choice_ui_roots,
        &mut ctx.dialogue_root,
        &mut ctx.speaker_text,
        &mut ctx.line_text,
        &ctx.user_settings,
        &mut ctx.frontend,
        committed.scene,
    );
    ctx.script_runtime
        .install_presentation_effects(committed.presentation_effects);
    ctx.script_runtime
        .synchronize_input_mode(&ctx.shared_state.0.input_mode);
    if let Some(notice) = committed.outcome.user_notice() {
        ctx.frontend.notice = Some(notice);
    }
}

fn queue_load(
    ctx: &mut RuntimeMenuContext,
    pending_load: &mut PendingSaveLoad,
    slot: String,
    history: Option<Result<crate::state::SaveGameData, String>>,
    story_request: Option<ScriptRequestId>,
) {
    ctx.script_runtime.synchronize_input_mode(&ctx.shared_state.0.input_mode);
    let program = ctx.script_runtime.retained_story().map(|story| story.entry_program());
    let mode = if history.is_some() {
        RecoveryMode::Strict
    } else {
        RecoveryMode::Soft
    };
    pending_load.slot = slot.clone();
    pending_load.from_memory_history = history.is_some();
    pending_load.story_request = story_request;
    pending_load.generation = Some(ctx.script_runtime.generation());
    ctx.script_runtime.restore_pending = true;
    pending_load.request = Some(SaveLoadRequest {
        slot, history, program,
        vfs: ctx.vfs.clone(),
        settings: ctx.user_settings.clone(),
        mode,
    });
}

fn dispatch_ui_effects(
    ctx: &mut RuntimeMenuContext,
    effects: Vec<crate::ui::UiEffect>,
    deferred: &mut Option<DeferredUiEffects>,
    pending_load: &mut PendingSaveLoad,
    root: Option<Entity>,
) {
    if effects.is_empty() { return; }
    if !crate::storage::storage_ready() || ctx.pending_script_commands.is_preparing() {
        *deferred = Some(DeferredUiEffects { effects, root, generation: ctx.script_runtime.generation(),
            storage_failure_serial: ctx.script_runtime.ui_storage_failure_serial });
        return;
    }
    let mut effects = effects.into_iter();
    while let Some(effect) = effects.next() {
        match &effect {
            crate::ui::UiEffect::Exit => {
                ctx.pending_script_commands.enqueue_host(ScriptCommand::Runtime(RuntimeCommand::Exit));
                break;
            }
            crate::ui::UiEffect::PlayVoice { name, .. } | crate::ui::UiEffect::PlayGuide { name } => {
                let Some(voice) = ctx.audio.as_deref().and_then(|audio| audio.resolve_voice(name)) else {
                    let message = format!("Voice `{name}` is not defined");
                    crate::script::emit_script_diagnostic("UI voice playback failed", &message);
                    ctx.frontend.notice = Some(message);
                    continue;
                };
                let path = voice.path.clone();
                let command = if let crate::ui::UiEffect::PlayVoice { volume, .. } = &effect {
                    crate::script::story::AudioCommand::PlayVoice {
                        path, volume: *volume, character: voice.character.clone(),
                        mode: crate::script::story::VoicePlaybackMode::Replay,
                        animation_id: None,
                    }
                } else { crate::script::story::AudioCommand::PlayGuide { path } };
                ctx.pending_script_commands.enqueue(ScriptCommand::Audio(command));
            }
            crate::ui::UiEffect::StopVoice => {
                ctx.pending_script_commands.enqueue(ScriptCommand::Audio(
                    crate::script::story::AudioCommand::StopVoice,
                ));
            }
            crate::ui::UiEffect::VoicePaused(paused) => {
                ctx.pending_script_commands.enqueue(ScriptCommand::Audio(
                    crate::script::story::AudioCommand::VoicePaused(*paused),
                ));
            }
            crate::ui::UiEffect::PlayBgm { name, volume } => {
                let Some(music) = ctx.audio.as_deref().and_then(|audio| audio.resolve_music(name)) else {
                    let message = format!("Music `{name}` is not defined");
                    crate::script::emit_script_diagnostic("UI music playback failed", &message);
                    ctx.frontend.notice = Some(message);
                    continue;
                };
                ctx.pending_script_commands.enqueue(ScriptCommand::Audio(
                    crate::script::story::AudioCommand::PlayBgm {
                        channel: None,
                        path: music.path.clone(),
                        prelude: music.prelude.clone(),
                        volume: *volume,
                        looped: true,
                        fade_in: None,
                        animation_id: None,
                    },
                ));
            }
            crate::ui::UiEffect::StopBgm => {
                ctx.pending_script_commands.enqueue(ScriptCommand::Audio(
                    crate::script::story::AudioCommand::StopBgm {
                        fade: std::time::Duration::ZERO,
                        animation_id: None,
                    },
                ));
            }
            crate::ui::UiEffect::SetPreference(change) => {
                ctx.pending_script_commands.enqueue(ScriptCommand::Settings(
                    SettingsCommand::Preference(change.clone()),
                ));
            }
            crate::ui::UiEffect::SetAutoDialogue(enabled) => {
                if *enabled
                    && (!ctx.shared_state.0.input_mode.permissions.auto
                        || !ctx.shared_state.0.input_mode.enabled)
                {
                    continue;
                }
                ctx.dialogue_state.select_auto(&mut ctx.shared_state.0.input_mode, *enabled);
                if *enabled && let Some(pacing) = ctx.pacing.as_mut() {
                    pacing.stop();
                }
            }
            crate::ui::UiEffect::SetFastForward(enabled) => {
                if *enabled
                    && (!ctx.shared_state.0.input_mode.permissions.fast_forward
                        || !ctx.shared_state.0.input_mode.enabled)
                {
                    continue;
                }
                if *enabled {
                    if !ctx.dialogue_state.fast_forward_held {
                        ctx.dialogue_state.select_fast_forward(&mut ctx.shared_state.0.input_mode, true);
                        ctx.script_runtime.synchronize_input_mode(&ctx.shared_state.0.input_mode);
                    }
                } else {
                    ctx.interrupt_fast_forward();
                }
            }
            crate::ui::UiEffect::SetVolume { channel, value } => {
                ctx.pending_script_commands.enqueue(ScriptCommand::Settings(
                    SettingsCommand::Set {
                        name: channel.clone(),
                        value: *value,
                    },
                ));
            }
            crate::ui::UiEffect::PlaySfx { .. }
            | crate::ui::UiEffect::PlaySfxChannel { .. }
            | crate::ui::UiEffect::StopSfx { .. } => {
                ctx.effects
                    .write(super::screen_ui::UiEffectMessage(effect.clone(), root));
            }
            crate::ui::UiEffect::Save { slot } | crate::ui::UiEffect::SaveTitled { slot, .. } => {
                let _ = crate::storage::profile::flush();
                let title = match &effect {
                    crate::ui::UiEffect::SaveTitled { title, .. } => title.clone(),
                    _ => String::new(),
                };
                if let Err(error) = crate::scene::save_preview::request_runtime_save(
                    &mut ctx.commands,
                    slot.to_owned(),
                    title,
                    &ctx.script_runtime,
                    if ctx.screen_state.active_root.is_some() {
                        ctx.preview.png.clone()
                    } else {
                        Vec::new()
                    },
                ) {
                    crate::script::emit_script_diagnostic(&format!("UI failed to save slot `{slot}`"), &error.to_string());
                    ctx.frontend.notice = Some(format!("Failed to save slot {slot}: {error}"));
                    break;
                }
            }
            crate::ui::UiEffect::SetSlotComment { slot, comment } => {
                let _ = crate::storage::profile::flush();
                if let Err(error) = super::save_preview::queue_comment(&mut ctx.commands, slot.clone(), comment.clone()) {
                    let message = format!("Failed to update comment on slot {slot}: {error}");
                    crate::script::emit_script_diagnostic("UI save comment failed", &message);
                    ctx.frontend.notice = Some(message);
                    break;
                }
            }
            crate::ui::UiEffect::DeleteSave { slot } => {
                let _ = crate::storage::profile::flush();
                let result = super::save_preview::queue_delete(&mut ctx.commands, slot.to_owned(), None);
                if let Err(error) = result {
                    crate::script::emit_script_diagnostic(&format!("UI failed to delete slot `{slot}`"), &error.to_string());
                    ctx.frontend.notice = Some(format!("Failed to delete slot {slot}: {error}"));
                    break;
                }
            }
            crate::ui::UiEffect::TransferSave { operation, source, destination } => {
                let _ = crate::storage::profile::flush();
                if let Err(error) = super::save_preview::queue_transfer(
                    &mut ctx.commands, *operation, source.to_owned(), destination.to_owned(),
                ) {
                    let message = format!("Failed to transfer save slot {source} to {destination}: {error}");
                    crate::script::emit_script_diagnostic("UI slot transfer failed", &message);
                    ctx.frontend.notice = Some(message);
                    break;
                }
            }
            crate::ui::UiEffect::RollbackScene { id } => {
                let [scene, choice, ..] = ctx.dialogue_history.seek.available(
                    &ctx.script_runtime, &ctx.shared_state.0, &ctx.user_settings);
                if (scene || choice) && let Some(save) = ctx.dialogue_history.listed_save(*id) {
                    queue_load(ctx, pending_load, format!("scene:{id}"), Some(Ok(save)), None);
                    break;
                }
            }
            crate::ui::UiEffect::PreviousCheckpoint(kind) => {
                let [scene, choice, ..] = ctx.dialogue_history.seek.available(
                    &ctx.script_runtime, &ctx.shared_state.0, &ctx.user_settings);
                if match kind { crate::state::SeekKind::Scene => scene, crate::state::SeekKind::Choice => choice }
                    && let Some(save) = ctx.dialogue_history.previous_save(*kind) {
                    queue_load(ctx, pending_load, format!("previous:{kind:?}"), Some(Ok(save)), None);
                    break;
                }
            }
            crate::ui::UiEffect::NextCheckpoint(kind) => {
                if ctx.dialogue_history.seek.available(&ctx.script_runtime, &ctx.shared_state.0, &ctx.user_settings)[2] {
                    ctx.interrupt_fast_forward();
                    ctx.dialogue_state.select_auto(&mut ctx.shared_state.0.input_mode, false);
                    ctx.script_runtime.synchronize_input_mode(&ctx.shared_state.0.input_mode);
                    ctx.dialogue_history.seek.forward = Some(*kind);
                    // Admission is possible only at a dialogue wait; these are
                    // player-owned menu/confirmation screens, never a story reply.
                    clear_screen_ui(&mut ctx.commands, &mut ctx.screen_state);
                    break;
                }
            }
            effect @ (crate::ui::UiEffect::Load { .. }
            | crate::ui::UiEffect::HistoryRollback { .. }) => {
                let _ = crate::storage::profile::flush();
                if matches!(effect, crate::ui::UiEffect::HistoryRollback { .. })
                    && (!ctx.shared_state.0.input_mode.permissions.rollback
                        || !ctx.shared_state.0.input_mode.enabled)
                {
                    continue;
                }
                let (slot, history) = match effect {
                    crate::ui::UiEffect::Load { slot } => (slot.clone(), None),
                    crate::ui::UiEffect::HistoryRollback { id } => (
                        format!("history:{id}"),
                        Some(
                            ctx.dialogue_history
                                .rollback_save(*id)
                                .map_err(|e| e.to_string()),
                        ),
                    ),
                    _ => unreachable!(),
                };
                queue_load(ctx, pending_load, slot, history, None);
                // Earlier audio messages can now reach Bevy's playback systems
                // without waiting for disk I/O, checkpoint decoding or replay.
                break;
            }
            crate::ui::UiEffect::OpenUi {
                target,
                origin,
                arguments,
            } => {
                let target = match target.resolve(&ctx.script_runtime.ui_registry, origin.as_deref()) {
                    Ok(target) => target,
                    Err(error) => {
                        crate::script::emit_ui_diagnostic("UI binding missing", origin.as_deref(), &error);
                        continue;
                    }
                };
                let mut extra: BTreeMap<String, crate::state::StoredValue> = ctx
                    .models
                    .roots()
                    .map(|(name, value)| (name.to_owned(), value.clone()))
                    .collect();
                // Populate a fresh history snapshot on UI open so opening a
                // history screen after idle skips starts up-to-date on frame 0.
                let seek = ctx.dialogue_history.seek.available(
                    &ctx.script_runtime,
                    &ctx.shared_state.0,
                    &ctx.user_settings,
                );
                let history_model = ctx.dialogue_history.ui_model(
                    &ctx.shared_state.0,
                    seek,
                    &ctx.models.localization,
                );
                extra.insert("history".into(), history_model);
                match super::command_runtime::UiInput::capture(
                    &target, &ctx.script_runtime, &ctx.vfs, &ctx.user_settings,
                    &ctx.models,
                    Some(&ctx.textures), Some(&ctx.terms),
                    extra,
                    Some(arguments.clone()),
                ) {
                    Ok(input) => {
                        ctx.pending_script_commands.enqueue_ui(input,
                            super::command_runtime::UiPlacement::Screen { done: None, push: true },
                            super::command_runtime::UiFailure::Input { description: format!("failed to open UI `{target}`"), root });
                    }
                    Err(error) => crate::script::emit_script_diagnostic(
                        &format!("failed to open UI `{target}`"), &error),
                }
            }
            crate::ui::UiEffect::CloseUi { value, .. }
            | crate::ui::UiEffect::CompleteUi { value } => {
                let complete = matches!(&effect, crate::ui::UiEffect::CompleteUi { .. });
                let instance = match &effect {
                    crate::ui::UiEffect::CloseUi { instance, .. } => *instance,
                    _ => None,
                };
                if !complete {
                    // P1-1: Scope CloseUi strictly to the owning modal instance so
                    // duplicate or stale closer calls can never pop a restored parent.
                    if let Some(source_root) = root
                        && ctx.screen_state.active_root != Some(source_root)
                    {
                        continue;
                    }
                    if let Some(expected_instance) = instance {
                        let Some(active_root) = ctx.screen_state.active_root else {
                            continue;
                        };
                        if let Ok(active_instance) = ctx.modal_instances.get(active_root)
                            && active_instance.0 != expected_instance
                        {
                            continue;
                        }
                    }
                }
                if ctx.screen_state.closing_root.is_some() { continue; }
                ctx.script_runtime.synchronize_input_mode(&ctx.shared_state.0.input_mode);
                let request = ctx.screen_state.waiting.or_else(|| {
                    complete.then(|| ctx.screen_state.stack.iter().rev().find_map(|(_, request)| *request)).flatten()
                });
                let mut choice = None;
                if let Some(request) = request {
                    if complete
                        && ctx.script_runtime.story().is_some_and(|story| story.awaits_choice(request))
                    {
                        let valid_choice = value.decode_choice_index().filter(|&index| {
                            ctx.script_runtime.story().is_some_and(|story| {
                                story.accepts_choice_response(&hiraku_script::Value::Int(index))
                            })
                        });
                        if let Some(index) = valid_choice {
                            choice = Some(index);
                        } else {
                            crate::script::emit_script_diagnostic(
                                "UI result rejected",
                                "choice completion requires a valid enabled option index; the screen remains open",
                            );
                            continue;
                        }
                    } else {
                        let valid = ctx.script_runtime.story_mut().is_some_and(|story| story.prepare_ui_response(request, value));
                        if !valid {
                            crate::script::emit_script_diagnostic("UI result rejected",
                                "result does not match the active modal invocation; the screen remains open");
                            continue;
                        }
                    }
                }
                if let Some(root) = ctx.screen_state.active_root {
                    if ctx.fades.contains(root) {
                        if ctx.screen_state.closing_root.is_none() {
                            ctx.commands
                                .entity(root)
                                .try_insert(super::ui_visuals::FadeResult {
                                    value: value.clone(),
                                    complete,
                                    choice,
                                });
                            ctx.screen_state.closing_root = Some(root);
                        }
                        continue;
                    }
                }
                super::ui_visuals::finish(
                    &mut ctx.commands,
                    &mut ctx.screen_state,
                    &mut ctx.responses,
                    value.clone(),
                    complete,
                    choice,
                    true,
                );
            }
            crate::ui::UiEffect::Navigate(navigation) => {
                let _ = crate::storage::profile::flush();
                if navigation.reset != crate::script::navigation::NavigationReset::Session
                    && let Some(journal) = ctx.script_runtime.replay.as_mut()
                    && journal.destination.is_none()
                {
                    journal.complete = false;
                }
                ctx.pending_script_commands.enqueue_host(ScriptCommand::Runtime(
                    RuntimeCommand::Navigate {
                        request: navigation.clone(),
                        program: None,
                    },
                ));
            }
            crate::ui::UiEffect::SuppressShortcut { name, duration } => {
                let Some(chord) = crate::input::shortcut::Chord::parse(name) else {
                    crate::script::emit_script_diagnostic("UI input rejected", &format!("unknown shortcut `{name}`"));
                    continue;
                };
                if let Some(clock) = &ctx.host_time {
                    let now = clock.elapsed();
                    let blocks = &mut ctx.screen_state.shortcut_blocks;
                    blocks.retain(|(key, until)| *key != chord && *until >= now);
                    if duration.as_nanos() > 0 {
                        blocks.push((chord, now.saturating_add(std::time::Duration::from_nanos(duration.as_nanos() as u64))));
                    }
                }
            }
            crate::ui::UiEffect::HideInterface => {
                let input = &ctx.shared_state.0.input_mode;
                if input.enabled && input.permissions.visibility
                    && !ctx.screen_state.has_modal()
                    && ctx.choice_state.waiting.is_none()
                {
                    ctx.interrupt_fast_forward();
                    ctx.screen_state.interface_hidden = true;
                }
            }
            crate::ui::UiEffect::NextDialogue => next_dialogue_from_ui(ctx),
        }
        if !crate::storage::storage_ready() || ctx.pending_script_commands.is_preparing() {
            let effects: Vec<_> = effects.collect();
            if !effects.is_empty() {
                *deferred = Some(DeferredUiEffects { effects, root, generation: ctx.script_runtime.generation(),
                    storage_failure_serial: ctx.script_runtime.ui_storage_failure_serial });
            }
            break;
        }
    }
}

/// `story.next()` from a custom UI is an explicit player advance and follows
/// the same rules as a DialogueAdvanceSurface click.
fn next_dialogue_from_ui(ctx: &mut RuntimeMenuContext) {
    if !ctx.shared_state.0.input_mode.enabled
        || !ctx.shared_state.0.input_mode.permissions.advance
    {
        return;
    }
    // `story.next()` is an explicit player advance: mirror the
    // DialogueAdvanceSurface click so a custom UI can stop latched
    // skip, finish click-skippable foreground work and interrupt
    // `delay()` before completing/advancing the printed page.
    super::playback::cancel_latched_fast_forward(
        &mut ctx.dialogue_state, &mut ctx.shared_state, &mut ctx.script_runtime,
    );
    if !ctx.dialogue_state.fast_forward_held && let Some(pacing) = ctx.pacing.as_mut() {
        pacing.stop();
    }
    let playback_blocked = ctx.movies.as_ref()
        .is_some_and(|movies| movies.is_waiting(&ctx.script_runtime));
    let voice_playing = ctx.voice_state.active.is_some()
        || !ctx.voice_state.concurrent.is_empty()
        || ctx.dialogue_state.speech.playing;
    if !playback_blocked
        && ctx.dialogue_state.waiting.is_none()
        && ctx.dialogue_state.auto_enabled
        && ctx.user_settings.reading.auto_voice == crate::storage::AutoVoice::NextVoiced
        && voice_playing
    {
        super::audio_runtime::finish_all_voices(&mut ctx.commands, &mut ctx.animations, &mut ctx.voice_state);
        return;
    }
    if !playback_blocked
        && ctx.script_runtime.story_mut().is_some_and(|story| story.click_skip_foreground())
    {
        return;
    }
    if let Some(request) = ctx.script_runtime.foreground_wait_request()
        && let Some(wait) = ctx.waits.interrupt(request)
    {
        if let Some(id) = wait.animation_id {
            ctx.animations.completed.insert(id);
        }
        ctx.responses.write(ScriptResponseMessage {
            request: wait.done,
            response: crate::scene::ScriptResponse::Continue,
        });
        return;
    }
    let kept = ctx.dialogue_state.keep_on_advance;
    let advanced = advance_dialogue(
        &mut ctx.dialogue_state,
        &mut ctx.animations,
        &mut ctx.dialogue_chars,
        &mut ctx.responses,
    );
    if advanced {
        let clear_on_advance = ctx.printer_settings.as_deref().is_some_and(|p| p.clear_on_advance);
        super::dialogue::finish_dialogue_advance(
            &mut ctx.commands,
            &mut ctx.dialogue_state,
            Some(&mut ctx.shared_state),
            Some(&mut ctx.script_runtime),
            clear_on_advance,
        );
        if !kept && super::dialogue::cut_page_voice(&ctx.user_settings, ctx.dialogue_state.auto_enabled) {
            super::audio_runtime::finish_all_voices(&mut ctx.commands, &mut ctx.animations, &mut ctx.voice_state);
        }
    }
}

/// Swapping artwork must not discard stretching, tint, flips or visual-box
/// settings. Reconstructing ImageNode here made buttons shrink after a click.
fn restore_image_source(
    image: &mut ImageNode,
    texture: &Handle<Image>,
    atlas: &Option<TextureAtlas>,
    rect: Option<Rect>,
) {
    image.image = texture.clone();
    image.texture_atlas = atlas.clone();
    image.rect = rect;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_vfs() -> VfsResource {
        VfsResource(crate::vfs::HdpVfs::new_with_config_and_store(
            std::path::PathBuf::new(), "settings.hson", "startup.hks",
            crate::vfs::HdpArchiveStore::default(),
        ).into())
    }

    fn loading_runtime(slot: &str) -> (ScriptRuntimeState, ScriptRequestId) {
        let code = crate::script::story::compile_story_bytecode("storage_load.hks", &format!(
            "storage.load({slot:?}); log(\"obsolete execution\")",
        )).unwrap();
        let mut runtime = ScriptRuntimeState::default();
        runtime.start_story(StoryRuntime::new(code).unwrap());
        let Some(crate::script::story::StoryRuntimeEvent::TaskEffect {
            instance, effect: crate::script::capabilities::StoryEffect::LoadSlot(_), ..
        }) = runtime.story_mut().unwrap().step().unwrap() else { panic!("native load boundary") };
        let request = runtime.register_effect_request(instance).unwrap();
        runtime.restore_pending = true;
        (runtime, request)
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn story_load_commits_prepared_fixture_without_resuming_obsolete_or_cancelled_execution() {
        const CHILD: &str = "HIRAKU_STORY_LOAD_COMMIT_TEST";
        if std::env::var_os(CHILD).is_none() {
            let scratch = std::env::temp_dir().join(format!(
                "hiraku-story-load-{}",
                uuid::Uuid::new_v4()
            ));
            std::fs::create_dir_all(&scratch).unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .current_dir(&scratch)
                .args([
                    "--exact",
                    "scene::runtime_menu::tests::story_load_commits_prepared_fixture_without_resuming_obsolete_or_cancelled_execution",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .status()
                .unwrap();
            let _ = std::fs::remove_dir_all(&scratch);
            assert!(status.success());
            return;
        }
        hiraku_storage::initialize_runtime("story-load-commit", Vec::new());
        let program = crate::script::story::compile_story_fixture(
            "memory://storage_restored.hks", "log(\"checkpoint\"); log(\"loaded execution\")", &[],
        ).unwrap();
        let mut saved = ScriptRuntimeState::default();
        saved.start_story(StoryRuntime::new(program.clone()).unwrap());
        assert!(matches!(saved.story_mut().unwrap().step().unwrap(),
            Some(crate::script::story::StoryRuntimeEvent::Effect(crate::script::capabilities::StoryEffect::Log(_)))));
        let data = crate::script::story::capture_runtime_save(
            &saved, &SceneSharedState::default(),
        ).unwrap();
        let slot = format!("storage-load-{}", uuid::Uuid::new_v4().simple());
        let receipt = crate::storage::write_save_data_to_root(&crate::storage::save_root_path(), &slot, &data).unwrap();
        futures_lite::future::block_on(receipt.wait()).unwrap();
        let prepare = || prepare_load(SaveLoadRequest {
            slot: slot.clone(), history: None, vfs: synthetic_vfs(),
            settings: UserSettings::default(), program: Some(program.clone()),
            mode: RecoveryMode::Soft,
        });
        let (mut live, owner) = loading_runtime(&slot);
        let generation = live.generation();
        let prepared = prepare();
        assert!(live.restore_pending);
        assert!(live.owns_request(owner));
        assert_eq!(live.story_mut().unwrap().step().unwrap(), None);
        assert!(finish_prepared_load(&mut live, generation, Some(owner), prepared).unwrap().is_some());
        assert!(!live.restore_pending);
        assert!(!live.owns_request(owner));
        live.accept_response(ScriptResponseMessage { request: owner, response: ScriptResponse::Continue });
        assert!(live.response_inbox.is_empty());
        assert!(matches!(live.story_mut().unwrap().step().unwrap(),
            Some(crate::script::story::StoryRuntimeEvent::Effect(crate::script::capabilities::StoryEffect::Log(value)))
                if value == "loaded execution"));

        let (mut cancelled, stale_owner) = loading_runtime(&slot);
        let cancelled_generation = cancelled.generation();
        let prepared = prepare();
        cancelled.start_story(StoryRuntime::new(program.clone()).unwrap());
        assert!(finish_prepared_load(&mut cancelled, cancelled_generation, Some(stale_owner), prepared).unwrap().is_none());
        assert!(matches!(cancelled.story_mut().unwrap().step().unwrap(),
            Some(crate::script::story::StoryRuntimeEvent::Effect(crate::script::capabilities::StoryEffect::Log(value)))
                if value == "checkpoint"));
        let (mut ui_caller, _) = loading_runtime(&slot);
        let ui_generation = ui_caller.generation();
        let prepared = prepare();
        ui_caller.start_story(StoryRuntime::new(program).unwrap());
        assert!(finish_prepared_load(&mut ui_caller, ui_generation, None, prepared).unwrap().is_none());
        assert!(matches!(ui_caller.story_mut().unwrap().step().unwrap(),
            Some(crate::script::story::StoryRuntimeEvent::Effect(crate::script::capabilities::StoryEffect::Log(value)))
                if value == "checkpoint"));
        let delete_receipt = crate::storage::delete_save_slot(&slot).unwrap();
        futures_lite::future::block_on(delete_receipt.wait()).unwrap();
    }

    fn runtime_menu_app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<hiraku_video::VideoAsset>()
            .init_resource::<hiraku_video::VideoPlayer>()
            .init_resource::<crate::scene::PendingMovieWaits>()
            .init_resource::<TextureCatalog>()
            .init_resource::<TermCatalog>()
            .init_resource::<crate::scene::save_preview::SavePreview>()
            .insert_resource(synthetic_vfs())
            .init_resource::<SceneSharedState>()
            .init_resource::<ScriptRuntimeState>()
            .init_resource::<FrontendState>()
            .init_resource::<UserSettings>()
            .init_resource::<crate::ui::UiModels>()
            .init_resource::<UiStyle>()
            .init_resource::<DialogueHistoryState>()
            .init_resource::<StageState>()
            .init_resource::<PendingWaits>()
            .init_resource::<PendingScriptCommands>()
            .init_resource::<DialogueState>()
            .init_resource::<SceneChoiceState>()
            .init_resource::<ScreenUiState>()
            .init_resource::<OverlayUiState>()
            .init_resource::<AnimationState>()
            .init_resource::<VoiceState>()
            .init_resource::<PendingCharacterShows>()
            .add_message::<crate::scene::screen_ui::UiEffectMessage>()
            .add_message::<ScriptResponseMessage>()
            .add_message::<PointerClick>()
            .add_message::<crate::scene::widgets::UiCallbackRequest>();
        app
    }

    fn story_next(app: &mut App) {
        use bevy::ecs::system::RunSystemOnce;
        app.world_mut()
            .run_system_once(|mut ctx: RuntimeMenuContext| next_dialogue_from_ui(&mut ctx))
            .unwrap();
    }

    #[test]
    fn story_next_cancels_skip_then_completes_reveal_then_advances_like_a_surface_click() {
        let mut app = runtime_menu_app();
        {
            let world = app.world_mut();
            world.resource_mut::<SceneSharedState>().0.input_mode.fast_forward = true;
            let mut dialogue = world.resource_mut::<DialogueState>();
            dialogue.fast_forward_enabled = true;
            dialogue.waiting = Some(super::super::dialogue::PendingDialogueAdvance {
                animation_id: None,
                request: None,
            });
            dialogue.reveal = Some(super::super::dialogue::DialogueRevealState {
                spans: Vec::new(),
                total_chars: 5,
                next_index: 1,
                accumulator: 0.0,
                interval: 1.0 / UserSettings::DEFAULT_TEXT_CPS,
                fade_seconds: 0.0,
                animation_id: None,
            });
        }
        // Input permissions gate `story.next()` exactly like the surface.
        app.world_mut().resource_mut::<SceneSharedState>().0.input_mode.permissions.advance = false;
        story_next(&mut app);
        assert!(app.world().resource::<SceneSharedState>().0.input_mode.fast_forward);
        assert!(app.world().resource::<DialogueState>().partial_reveal().is_some());
        app.world_mut().resource_mut::<SceneSharedState>().0.input_mode.permissions.advance = true;

        // Click #1: latched skip stops and the page finishes printing.
        story_next(&mut app);
        assert!(!app.world().resource::<SceneSharedState>().0.input_mode.fast_forward);
        let dialogue = app.world().resource::<DialogueState>();
        assert!(!dialogue.fast_forward_enabled);
        assert!(dialogue.partial_reveal().is_none());
        assert!(dialogue.waiting.is_some(), "the first click only completes the reveal");

        // Click #2: the completed page advances.
        story_next(&mut app);
        assert!(app.world().resource::<DialogueState>().waiting.is_none());
    }

    #[test]
    fn story_next_interrupts_a_foreground_delay_before_advancing_the_page() {
        use crate::scene::animation_runtime::PendingWait;
        use crate::script::story::{StoryRuntimeEvent, compile_story_bytecode};
        let mut app = runtime_menu_app();
        let code = compile_story_bytecode("wait.hks", "delay().time(6s).await()").unwrap();
        let mut story = StoryRuntime::new(code).unwrap();
        let Some(StoryRuntimeEvent::TaskEffect { instance, .. }) = story.step().unwrap() else {
            panic!("delay")
        };
        let request = ScriptRequestId(21);
        story.bind_effect_request(request, instance).unwrap();
        assert_eq!(story.step().unwrap(), None);
        app.world_mut().resource_mut::<ScriptRuntimeState>().start_story(story);
        assert_eq!(
            app.world().resource::<ScriptRuntimeState>().foreground_wait_request(),
            Some(request)
        );
        app.world_mut().resource_mut::<PendingWaits>().items.push(PendingWait {
            timer: Timer::new(std::time::Duration::from_secs(6), TimerMode::Once),
            animation_id: None,
            done: request,
            interruptible: true,
            unscaled: false,
        });
        app.world_mut().resource_mut::<DialogueState>().waiting =
            Some(super::super::dialogue::PendingDialogueAdvance { animation_id: None, request: None });
        story_next(&mut app);
        assert!(app.world().resource::<PendingWaits>().items.is_empty());
        let mut reader = bevy::ecs::message::MessageCursor::<ScriptResponseMessage>::default();
        assert_eq!(
            reader
                .read(app.world().resource::<Messages<ScriptResponseMessage>>())
                .map(|r| r.request)
                .collect::<Vec<_>>(),
            [request]
        );
        assert!(
            app.world().resource::<DialogueState>().waiting.is_some(),
            "interrupting the delay consumes the click"
        );
    }

    #[test]
    fn failed_story_load_retains_failure_ownership_while_ui_load_preserves_its_caller() {
        let slot = format!("missing-storage-load-{}", uuid::Uuid::new_v4().simple());
        let prepare = || prepare_load(SaveLoadRequest {
            slot: slot.clone(), history: None, vfs: synthetic_vfs(),
            settings: UserSettings::default(), program: None,
            mode: RecoveryMode::Soft,
        });
        let (mut story, owner) = loading_runtime(&slot);
        let generation = story.generation();
        assert!(finish_prepared_load(&mut story, generation, Some(owner), prepare()).is_err());
        assert!(story.is_failed());
        assert!(story.retained_story().is_some());
        assert!(story.story_mut().is_none());
        assert!(!story.restore_pending);
        assert!(!story.owns_request(owner));
        story.accept_response(ScriptResponseMessage { request: owner, response: ScriptResponse::Continue });
        assert!(story.response_inbox.is_empty());

        let (mut ui_caller, pending) = loading_runtime(&slot);
        let generation = ui_caller.generation();
        assert!(finish_prepared_load(&mut ui_caller, generation, None, prepare()).is_err());
        assert!(!ui_caller.is_failed());
        assert!(!ui_caller.restore_pending);
        assert!(ui_caller.owns_request(pending));
        assert_eq!(ui_caller.story_mut().unwrap().step().unwrap(), None);
    }

    #[test]
    fn load_callback_emits_sound_before_requesting_session_restore() {
        let screen = crate::script::ui::evaluate_ui_component_named_with_args(
            "memory://slots.hks",
            r#"
                box {
                    button { text("Load") }.onClick { sfx("ui/load"); storage.load("alice") }
                }
            "#,
            crate::script::ui::UiContext::default(),
            &TextureCatalog::default(),
            &TermCatalog::default(),
            &[StoredValue::Map(BTreeMap::new())],
        )
        .expect("compile load button");
        let crate::ui::ScreenNode::Button(button) = &screen.root_children()[0] else {
            panic!("expected button");
        };
        let (effects, _) = crate::script::ui::evaluate_ui_callback_with_args(
            button.on_click.as_ref().expect("click callback"),
            &Default::default(),
            &crate::ui::UiModels::default(),
            Vec::new(),
        )
        .expect("evaluate without performing file I/O");
        assert!(matches!(effects.as_slice(), [
            crate::ui::UiEffect::PlaySfx { name, .. },
            crate::ui::UiEffect::Load { slot },
        ] if name == "ui/load" && slot == "alice"));
    }

    #[test]
    fn restoring_button_artwork_preserves_rendering_configuration() {
        let mut image = ImageNode::default().with_mode(bevy::ui::widget::NodeImageMode::Stretch);
        image.visual_box = bevy::ui::VisualBox::BorderBox;
        image.flip_x = true;
        image.color = Color::srgb(0.3, 0.5, 0.7);
        let rect = Some(Rect::new(0.0, 0.0, 64.0, 64.0));
        for _ in 0..3 {
            restore_image_source(&mut image, &Handle::default(), &None, rect);
            assert!(matches!(
                image.image_mode,
                bevy::ui::widget::NodeImageMode::Stretch
            ));
            assert_eq!(image.visual_box, bevy::ui::VisualBox::BorderBox);
            assert!(image.flip_x);
            assert_eq!(image.color, Color::srgb(0.3, 0.5, 0.7));
            assert_eq!(image.rect, rect);
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn load_waits_for_previously_accepted_save_preparation_and_publication() {
        const CHILD: &str = "HIRAKU_ORDERED_LOAD_TEST";
        if std::env::var_os(CHILD).is_none() {
            let root = std::env::temp_dir().join(format!("hiraku-ordered-load-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&root).unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .current_dir(&root)
                .args(["--exact", "scene::runtime_menu::tests::load_waits_for_previously_accepted_save_preparation_and_publication", "--nocapture"])
                .env(CHILD, "1")
                .status()
                .unwrap();
            let _ = std::fs::remove_dir_all(&root);
            assert!(status.success());
            return;
        }
        hiraku_storage::initialize_runtime("ordered-load", Vec::new());
        let program = crate::script::story::compile_story_fixture(
            "memory://ordered_load.hks", "log(\"checkpoint\"); log(\"newly saved execution\")", &[],
        ).unwrap();
        let mut saved = ScriptRuntimeState::default();
        saved.start_story(StoryRuntime::new(program.clone()).unwrap());
        assert!(matches!(saved.story_mut().unwrap().step().unwrap(),
            Some(crate::script::story::StoryRuntimeEvent::Effect(crate::script::capabilities::StoryEffect::Log(_)))));
        let data = crate::script::story::capture_runtime_save(&saved, &SceneSharedState::default()).unwrap();
        let (mut live, owner) = loading_runtime("ordered");
        let generation = live.generation();
        let preparation = hiraku_storage::begin_runtime_activity().unwrap();
        let mut load = Box::pin(prepare_load_after_writes(SaveLoadRequest {
            slot: "ordered".into(), history: None, vfs: synthetic_vfs(),
            settings: UserSettings::default(), program: Some(program),
            mode: RecoveryMode::Soft,
        }));
        assert!(futures_lite::future::block_on(futures_lite::future::poll_once(&mut load)).is_none(),
            "the load must not read the still-missing slot before accepted preparation publishes it");
        let receipt = crate::storage::write_save_data_to_root(&crate::storage::save_root_path(), "ordered", &data).unwrap();
        futures_lite::future::block_on(receipt.wait()).unwrap();
        drop(preparation);
        let result = futures_lite::future::block_on(load);
        assert!(finish_prepared_load(&mut live, generation, Some(owner), result).unwrap().is_some());
        assert!(matches!(live.story_mut().unwrap().step().unwrap(),
            Some(crate::script::story::StoryRuntimeEvent::Effect(crate::script::capabilities::StoryEffect::Log(value)))
                if value == "newly saved execution"));
    }

    #[test]
    fn finish_load_rerenders_dialogue_and_history_into_current_language() {
        use bevy::ecs::system::RunSystemOnce;
        use hiraku_text::template::LocalizableText;

        let (_dir, vfs) = crate::localization::tests::project(Some(
            "id,original,zh-TW,zh-HK\n\
             sp,爱丽丝,愛麗絲,愛麗絲兒\n\
             line,你好,妳好,你好呀\n",
        ));
        let loc_hk = crate::localization::Localization::load(&vfs, Some("zh-HK"), None).unwrap();
        let loc_cn = crate::localization::Localization::load(&vfs, Some("zh-CN"), None).unwrap();

        let make_saved_tw = || crate::state::SaveGameData {
            scene: SceneSnapshot::from(crate::state::SceneSnapshotData {
                dialogue: Some(crate::state::DialogueSnapshot {
                    speaker: "愛麗絲".into(),
                    text: "妳好".into(),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            dialogue_history: vec![crate::state::DialogueSnapshot {
                speaker: "愛麗絲".into(),
                text: "妳好".into(),
                ..Default::default()
            }],
            history_records: vec![crate::state::HistoryRecord {
                id: 1,
                checkpoint: None,
                text: vec![LocalizableText {
                    key: Some("line".into()),
                    source: "你好".into(),
                    context: Default::default(),
                }],
                speaker: Some(LocalizableText {
                    key: Some("sp".into()),
                    source: "爱丽丝".into(),
                    context: Default::default(),
                }),
            }],
            ..Default::default()
        };

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<hiraku_video::VideoAsset>()
            .init_resource::<hiraku_video::VideoPlayer>()
            .init_resource::<crate::scene::PendingMovieWaits>()
            .init_resource::<TextureCatalog>()
            .init_resource::<TermCatalog>()
            .init_resource::<crate::scene::save_preview::SavePreview>()
            .insert_resource(VfsResource(vfs.into()))
            .init_resource::<SceneSharedState>()
            .init_resource::<ScriptRuntimeState>()
            .init_resource::<FrontendState>()
            .init_resource::<UserSettings>()
            .init_resource::<crate::ui::UiModels>()
            .init_resource::<UiStyle>()
            .init_resource::<DialogueHistoryState>()
            .init_resource::<StageState>()
            .init_resource::<PendingWaits>()
            .init_resource::<PendingScriptCommands>()
            .init_resource::<DialogueState>()
            .init_resource::<SceneChoiceState>()
            .init_resource::<ScreenUiState>()
            .init_resource::<OverlayUiState>()
            .init_resource::<AnimationState>()
            .init_resource::<VoiceState>()
            .init_resource::<PendingCharacterShows>()
            .add_message::<crate::scene::screen_ui::UiEffectMessage>()
            .add_message::<ScriptResponseMessage>()
            .add_message::<PointerClick>()
            .add_message::<crate::scene::widgets::UiCallbackRequest>();

        // Save was made in zh-TW; load while active language is zh-HK.
        app.world_mut()
            .resource_mut::<crate::ui::UiModels>()
            .set_localization(loc_hk);
        let save_hk = make_saved_tw();
        app.world_mut()
            .run_system_once(move |mut ctx: RuntimeMenuContext| {
                let prepared = PreparedLoad::from_exact_save(save_hk.clone());
                finish_load(
                    &mut ctx,
                    CommittedLoad {
                        scene: prepared.scene,
                        history: prepared.history,
                        presentation_effects: prepared.presentation_effects,
                        outcome: prepared.outcome,
                    },
                    false,
                    false,
                );
            })
            .unwrap();
        let dialogue = app
            .world()
            .resource::<SceneSharedState>()
            .0
            .dialogue
            .as_ref()
            .expect("restored dialogue");
        assert_eq!((dialogue.speaker.as_str(), dialogue.text.as_str()), ("愛麗絲兒", "你好呀"));
        let history = app.world().resource::<DialogueHistoryState>();
        assert_eq!(history.localization.language(), "zh-HK");
        assert_eq!(
            (history.entries[0].speaker.as_str(), history.entries[0].text.as_str()),
            ("愛麗絲兒", "你好呀"),
        );

        // Load the same zh-TW save while active language is original zh-CN.
        app.world_mut()
            .resource_mut::<crate::ui::UiModels>()
            .set_localization(loc_cn);
        let save_cn = make_saved_tw();
        app.world_mut()
            .run_system_once(move |mut ctx: RuntimeMenuContext| {
                let prepared = PreparedLoad::from_exact_save(save_cn.clone());
                finish_load(
                    &mut ctx,
                    CommittedLoad {
                        scene: prepared.scene,
                        history: prepared.history,
                        presentation_effects: prepared.presentation_effects,
                        outcome: prepared.outcome,
                    },
                    false,
                    false,
                );
            })
            .unwrap();
        let dialogue = app
            .world()
            .resource::<SceneSharedState>()
            .0
            .dialogue
            .as_ref()
            .expect("restored dialogue");
        assert_eq!((dialogue.speaker.as_str(), dialogue.text.as_str()), ("爱丽丝", "你好"));
        let history = app.world().resource::<DialogueHistoryState>();
        assert_eq!(history.localization.language(), "zh-CN");
        assert_eq!(
            (history.entries[0].speaker.as_str(), history.entries[0].text.as_str()),
            ("爱丽丝", "你好"),
        );
    }

    #[test]
    fn rollback_and_seek_after_in_session_language_switch_rerender_dialogue_without_clobbering_cleared_or_unlogged() {
        use bevy::ecs::system::RunSystemOnce;
        use hiraku_text::template::LocalizableText;
        use std::sync::Arc;

        let (_dir, vfs) = crate::localization::tests::project(Some(
            "id,original,zh-TW,zh-HK\n\
             sp,爱丽丝,愛麗絲,愛麗絲兒\n\
             l1,第一句,第一句（繁）,第一句（港）\n\
             l2,第二句,第二句（繁）,第二句（港）\n",
        ));
        let loc_tw = crate::localization::Localization::load(&vfs, Some("zh-TW"), None).unwrap();
        let loc_hk = crate::localization::Localization::load(&vfs, Some("zh-HK"), None).unwrap();

        let record = |id: u64, key: &str, source: &str, checkpoint: Option<Arc<crate::state::SaveGameData>>| {
            crate::state::HistoryRecord {
                id,
                checkpoint,
                text: vec![LocalizableText {
                    key: Some(key.into()),
                    source: source.into(),
                    context: Default::default(),
                }],
                speaker: Some(LocalizableText {
                    key: Some("sp".into()),
                    source: "爱丽丝".into(),
                    context: Default::default(),
                }),
            }
        };

        // Checkpoints were captured while language was zh-TW:
        // - line 1: single utterance (also a scene seek point)
        // - line 2: sayLine-accumulated 2-line page (also a choice seek point behind a choice)
        let cp1 = Arc::new(crate::state::SaveGameData {
            seek_cursor: crate::state::SeekCursor {
                count: 1,
                scene: true,
                history_end: 1,
                ..Default::default()
            },
            scene: SceneSnapshot::from(crate::state::SceneSnapshotData {
                dialogue: Some(crate::state::DialogueSnapshot {
                    speaker: "愛麗絲".into(),
                    text: "第一句（繁）".into(),
                    ..Default::default()
                }),
                dialogue_page_lines: 1,
                ..Default::default()
            }),
            ..Default::default()
        });
        let cp2 = Arc::new(crate::state::SaveGameData {
            seek_cursor: crate::state::SeekCursor {
                count: 2,
                choice: true,
                history_end: 2,
                ..Default::default()
            },
            scene: SceneSnapshot::from(crate::state::SceneSnapshotData {
                dialogue: Some(crate::state::DialogueSnapshot {
                    speaker: "愛麗絲".into(),
                    text: "第一句（繁）\n第二句（繁）".into(),
                    ..Default::default()
                }),
                dialogue_page_lines: 2,
                ..Default::default()
            }),
            ..Default::default()
        });

        let mut live_history = DialogueHistoryState::default();
        live_history.localization = loc_tw;
        live_history.entries = vec![
            crate::state::DialogueSnapshot {
                speaker: "愛麗絲".into(),
                text: "第一句（繁）".into(),
                ..Default::default()
            },
            crate::state::DialogueSnapshot {
                speaker: "愛麗絲".into(),
                text: "第二句（繁）".into(),
                ..Default::default()
            },
        ];
        live_history.records = vec![
            record(1, "l1", "第一句", Some(cp1.clone())),
            record(2, "l2", "第二句", Some(cp2.clone())),
        ];
        live_history.seek.restore(
            vec![cp1.clone(), cp2.clone()],
            crate::state::SeekCursor {
                count: 2,
                history_end: 2,
                ..Default::default()
            },
        );
        // Simulate an in-session language switch to zh-HK: entries rerender to zh-HK,
        // while stored checkpoints (cp1, cp2) still hold zh-TW dialogue.
        live_history.localization = loc_hk.clone();
        live_history.rerender(&loc_hk);
        assert_eq!(live_history.entries[0].text, "第一句（港）");
        assert_eq!(live_history.entries[1].text, "第二句（港）");

        let rollback_line1 = live_history.rollback_save(1).expect("rollback line 1");
        let rollback_line2 = live_history.rollback_save(2).expect("rollback sayLine page");
        let seek_scene = live_history
            .previous_save(crate::state::SeekKind::Scene)
            .expect("seek to scene point");
        let seek_choice = live_history
            .previous_save(crate::state::SeekKind::Choice)
            .expect("seek to choice point");

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<hiraku_video::VideoAsset>()
            .init_resource::<hiraku_video::VideoPlayer>()
            .init_resource::<crate::scene::PendingMovieWaits>()
            .init_resource::<TextureCatalog>()
            .init_resource::<TermCatalog>()
            .init_resource::<crate::scene::save_preview::SavePreview>()
            .insert_resource(VfsResource(vfs.into()))
            .init_resource::<SceneSharedState>()
            .init_resource::<ScriptRuntimeState>()
            .init_resource::<FrontendState>()
            .init_resource::<UserSettings>()
            .init_resource::<crate::ui::UiModels>()
            .init_resource::<UiStyle>()
            .init_resource::<DialogueHistoryState>()
            .init_resource::<StageState>()
            .init_resource::<PendingWaits>()
            .init_resource::<PendingScriptCommands>()
            .init_resource::<DialogueState>()
            .init_resource::<SceneChoiceState>()
            .init_resource::<ScreenUiState>()
            .init_resource::<OverlayUiState>()
            .init_resource::<AnimationState>()
            .init_resource::<VoiceState>()
            .init_resource::<PendingCharacterShows>()
            .add_message::<crate::scene::screen_ui::UiEffectMessage>()
            .add_message::<ScriptResponseMessage>()
            .add_message::<PointerClick>()
            .add_message::<crate::scene::widgets::UiCallbackRequest>();
        app.world_mut()
            .resource_mut::<crate::ui::UiModels>()
            .set_localization(loc_hk);

        let load_and_read = |app: &mut App, save: crate::state::SaveGameData| -> (String, String) {
            app.world_mut()
                .run_system_once(move |mut ctx: RuntimeMenuContext| {
                    let prepared = PreparedLoad::from_exact_save(save.clone());
                    finish_load(
                        &mut ctx,
                        CommittedLoad {
                            scene: prepared.scene,
                            history: prepared.history,
                            presentation_effects: prepared.presentation_effects,
                            outcome: prepared.outcome,
                        },
                        false,
                        true,
                    );
                })
                .unwrap();
            let d = app
                .world()
                .resource::<SceneSharedState>()
                .0
                .dialogue
                .as_ref()
                .expect("restored dialogue");
            (d.speaker.clone(), d.text.clone())
        };

        assert_eq!(
            load_and_read(&mut app, rollback_line1),
            ("愛麗絲兒".into(), "第一句（港）".into()),
            "rollback after in-session language switch must show active language",
        );
        assert_eq!(
            load_and_read(&mut app, rollback_line2),
            ("愛麗絲兒".into(), "第一句（港）\n第二句（港）".into()),
            "sayLine rollback after in-session language switch must rerender all page lines",
        );
        assert_eq!(
            load_and_read(&mut app, seek_scene),
            ("愛麗絲兒".into(), "第一句（港）".into()),
            "scene seek after in-session language switch must show active language",
        );
        assert_eq!(
            load_and_read(&mut app, seek_choice),
            ("愛麗絲兒".into(), "第一句（港）\n第二句（港）".into()),
            "choice seek after in-session language switch must show active language",
        );

        // Cleared printer and unlogged dialogue lines must not be clobbered by history.
        let mut cleared = (*cp1).clone();
        cleared.dialogue_history = live_history.entries[..1].to_vec();
        cleared.history_records = live_history.records[..1].to_vec();
        cleared.scene.dialogue = Some(crate::state::DialogueSnapshot::default());
        cleared.scene.dialogue_page_lines = 0;
        assert_eq!(
            load_and_read(&mut app, cleared),
            (String::new(), String::new()),
            "cleared printer must remain empty",
        );

        let mut unlogged = (*cp1).clone();
        unlogged.dialogue_history = live_history.entries[..1].to_vec();
        unlogged.history_records = live_history.records[..1].to_vec();
        unlogged.scene.dialogue = Some(crate::state::DialogueSnapshot {
            speaker: "Narrator".into(),
            text: "Unlogged caption".into(),
            ..Default::default()
        });
        unlogged.scene.dialogue_page_lines = 0;
        assert_eq!(
            load_and_read(&mut app, unlogged),
            ("Narrator".into(), "Unlogged caption".into()),
            "unlogged dialogue must not be overwritten with a prior history entry",
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn abort_runtime_waiters(
    commands: &mut Commands,
    waits: &mut PendingWaits,
    dialogue_state: &mut DialogueState,
    choice_state: &mut SceneChoiceState,
    screen_state: &mut ScreenUiState,
    pending_script_commands: &mut PendingScriptCommands,
    pending_characters: &mut PendingCharacterShows,
    animations: &mut AnimationState,
    voice_state: &mut VoiceState,
    choice_ui_roots: &Query<Entity, (With<ChoiceUi>, Without<ChildOf>)>,
) {
    clear_choice_ui(commands, choice_ui_roots);
    choice_state.options.clear();
    choice_state.waiting.take();
    screen_state.waiting.take();
    dialogue_state.waiting.take();
    waits.items.clear();
    pending_script_commands.clear();
    pending_characters.items.clear();
    animations.waits.clear();
    finish_all_voices(commands, animations, voice_state);
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod callback_runtime_tests;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod scheduled_callback_tests;
