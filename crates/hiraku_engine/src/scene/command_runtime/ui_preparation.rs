use crate::scene::command_runtime::{BTreeMap, PendingScriptCommands, QueuedSceneCommand, ScriptCommand, ScriptRuntimeState, SequencedScriptCommand, StoredValue, StoryRuntime, TextureCatalog, UserSettings, VfsResource, fail_runtime};
use bevy::prelude::*;
use crate::{script::story::RuntimeGeneration, storage::StorageTask};
use hiraku_storage::{RuntimeActivity, begin_runtime_activity};
use crate::{script::{ui::UiContext, story::{ScriptRequestId, UiCommand}}, glossary::TermCatalog, ui::ScreenSpec};
pub(crate) fn initial_dialogue_model(scene: Option<&crate::state::SceneSnapshot>) -> StoredValue {
    let line = scene.and_then(|scene| scene.dialogue.as_ref());
    let text = line.map_or("", |line| line.text.as_str());
    StoredValue::Map(BTreeMap::from([
        ("speaker".to_string(), StoredValue::String(line.map_or("", |line| line.speaker.as_str()).into())),
        ("text".to_string(), StoredValue::String(text.into())),
        // Live bindings render it from history records; none exist yet here.
        ("secondaryText".to_string(), StoredValue::String(String::new())),
        ("voice".to_string(), StoredValue::String(line.map_or("", |line| line.voice.as_str()).into())),
        ("summary".into(), StoredValue::String(line.and_then(|line| line.summary.clone()).unwrap_or_default())),
        ("visible".to_string(), StoredValue::Bool(line.is_some() && scene.is_some_and(|s| s.printer_visible))),
        ("previouslyRead".to_string(), StoredValue::Bool(scene.and_then(|s| s.reading).is_some_and(|p| p.previously_read))),
        ("revealedCharacters".to_string(), StoredValue::Int(hiraku_text::character_count(text) as i64)),
        ("secondaryRevealedCharacters".to_string(), StoredValue::Int(0)),
        ("fullyRevealed".to_string(), StoredValue::Bool(line.is_some())),
        ("canAdvance".to_string(), StoredValue::Bool(false)),
        ("autoEnabled".to_string(), StoredValue::Bool(scene.is_some_and(|s| s.input_mode.auto))),
        ("fastForwardEnabled".to_string(), StoredValue::Bool(scene.is_some_and(|s| s.input_mode.fast_forward))),
    ]))
}

pub(crate) fn initial_history_model(scene: Option<&crate::state::SceneSnapshot>) -> StoredValue {
    StoredValue::Map(BTreeMap::from([
        ("entries".to_string(), StoredValue::Array(Vec::new())),
        ("text".to_string(), StoredValue::String(String::new())),
        ("currentSceneTitles".into(), StoredValue::Array(scene.into_iter().flat_map(|s| s.scene_titles.iter()).cloned().map(StoredValue::String).collect())),
        ("scenes".into(), StoredValue::Array(Vec::new())),
        ("canPreviousScene".into(), StoredValue::Bool(false)),
        ("canPreviousChoice".into(), StoredValue::Bool(false)),
        ("canNextScene".into(), StoredValue::Bool(false)),
        ("canNextChoice".into(), StoredValue::Bool(false)),
    ]))
}

pub(in crate::scene) struct UiInput {
    generation: RuntimeGeneration,
    target: String,
    vfs: std::sync::Arc<crate::vfs::HdpVfs>,
    context: UiContext,
    textures: TextureCatalog,
    terms: TermCatalog,
    arguments: Vec<crate::script::ui::UiPayload>,
}

impl UiInput {
    #[allow(clippy::too_many_arguments)]
    pub(in crate::scene) fn capture(
        target: &str,
        runtime: &ScriptRuntimeState,
        vfs: &VfsResource,
        preferences: &UserSettings,
        models: &crate::ui::UiModels,
        textures: Option<&TextureCatalog>,
        terms: Option<&TermCatalog>,
        mut extra_values: BTreeMap<String, StoredValue>,
        arguments: Option<Vec<crate::script::ui::UiPayload>>,
    ) -> Result<Self, String> {
        let mut values = runtime
            .story()
            .map(StoryRuntime::export_globals)
            .transpose()
            .map_err(|error| error.to_string())?
            .map(|globals| crate::script::hks_globals_to_stored(&globals))
            .transpose()
            .map_err(|error| error.to_string())?
            .unwrap_or_default();
        extra_values.entry("dialogue".into()).or_insert_with(|| initial_dialogue_model(None));
        extra_values.entry("history".into()).or_insert_with(||
            models.get("history").cloned().unwrap_or_else(|| initial_history_model(None)));
        values.extend(extra_values);
        Ok(Self {
            generation: runtime.generation(),
            target: target.into(),
            vfs: vfs.0.clone(),
            context: UiContext::new(values)
                .with_preferences(preferences.clone())
                .with_fonts(models)
                .with_music(models)
                .with_localization(models)
                .with_voice_characters(models)
                .with_countdowns(
                    runtime
                        .story()
                        .map(StoryRuntime::named_countdowns)
                        .unwrap_or_default(),
                ),
            textures: textures.ok_or("texture catalog is unavailable")?.clone(),
            terms: terms.ok_or("term catalog is unavailable")?.clone(),
            arguments: match arguments {
                Some(arguments) => arguments,
                None => vec![crate::script::ui::UiPayload::from_stored(&StoredValue::Map(
                    BTreeMap::new(),
                ))?],
            },
        })
    }
}

pub(in crate::scene) struct UiActivities {
    _host: RuntimeActivity,
    _worker: RuntimeActivity,
}

struct ComposedUi {
    screen: ScreenSpec,
    target: String,
    arguments: Vec<crate::script::ui::UiPayload>,
    activity: RuntimeActivity,
}

pub(in crate::scene) struct PreparedUi {
    pub(crate) screen: ScreenSpec,
    pub(crate) target: String,
    pub(crate) arguments: Vec<crate::script::ui::UiPayload>,
    pub(crate) activities: UiActivities,
}

enum State {
    Queued(UiInput),
    Running {
        task: StorageTask<ComposedUi>,
        activity: RuntimeActivity,
    },
}

pub(crate) struct UiPreparation {
    generation: RuntimeGeneration,
    state: State,
}

impl std::fmt::Debug for UiPreparation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UiPreparation")
            .field("generation", &self.generation)
            .field("running", &matches!(self.state, State::Running { .. }))
            .finish()
    }
}

pub(in crate::scene) enum UiPoll {
    Waiting(UiPreparation),
    Ready(PreparedUi),
    Failed(String),
    Cancelled,
}

impl UiPreparation {
    pub(in crate::scene) fn new(input: UiInput) -> Self {
        Self {
            generation: input.generation,
            state: State::Queued(input),
        }
    }

    pub(in crate::scene) fn advance(
        self,
        generation: RuntimeGeneration,
        may_start: bool,
        redraw: &mut crate::redraw::Redraw,
    ) -> UiPoll {
        if self.generation != generation {
            return UiPoll::Cancelled;
        }
        match self.state {
            State::Queued(input) if may_start => {
                let activity = match begin_runtime_activity() {
                    Ok(activity) => activity,
                    Err(error) => return UiPoll::Failed(error.to_string()),
                };
                let worker_activity = match begin_runtime_activity() {
                    Ok(activity) => activity,
                    Err(error) => return UiPoll::Failed(error.to_string()),
                };
                // An accepted body may write profile data. Cancellation discards
                // its UI result, not writes already accepted by that body. Keep
                // the worker lease in its result until installation/discard so
                // restart/exit cannot overtake those writes or their preparation.
                let task = StorageTask::spawn(async move {
                    let activity = worker_activity;
                    if !activity.is_current() {
                        return Err("UI preparation session was reset".into());
                    }
                    let screen = crate::script::ui::prepare_ui_project_with_args(
                        &input.vfs,
                        &input.target,
                        input.context,
                        &input.textures,
                        &input.terms,
                        &input.arguments,
                    ).await
                    .map_err(|error| error.to_string())?;
                    Ok(ComposedUi {
                        screen,
                        target: input.target,
                        arguments: input.arguments,
                        activity,
                    })
                });
                if !hiraku_storage::has_runtime_waker() {
                    redraw.request();
                }
                UiPoll::Waiting(Self {
                    generation,
                    state: State::Running { task, activity },
                })
            }
            State::Queued(input) => UiPoll::Waiting(Self {
                generation,
                state: State::Queued(input),
            }),
            State::Running { mut task, activity } => {
                if !activity.is_current() {
                    return UiPoll::Cancelled;
                }
                match task.take() {
                    Some(Ok(output)) => UiPoll::Ready(PreparedUi {
                        screen: output.screen,
                        target: output.target,
                        arguments: output.arguments,
                        activities: UiActivities {
                            _host: activity,
                            _worker: output.activity,
                        },
                    }),
                    Some(Err(error)) => UiPoll::Failed(error),
                    None => {
                        if !hiraku_storage::has_runtime_waker() {
                            redraw.request();
                        }
                        UiPoll::Waiting(Self {
                            generation,
                            state: State::Running { task, activity },
                        })
                    }
                }
            }
        }
    }
}

#[derive(Debug)]
pub(in crate::scene) enum UiPlacement {
    Screen {
        done: Option<ScriptRequestId>,
        push: bool,
    },
    Overlay {
        name: String,
        lifetime: Option<std::time::Duration>,
        done: Option<ScriptRequestId>,
    },
}

#[derive(Debug)]
pub(in crate::scene) enum UiFailure {
    Story(String),
    Input {
        description: String,
        root: Option<Entity>,
    },
}

#[derive(Debug)]
pub(super) struct QueuedUi {
    preparation: UiPreparation,
    placement: UiPlacement,
    failure: UiFailure,
}

impl PendingScriptCommands {
    pub(in crate::scene) fn enqueue_ui(
        &mut self,
        input: UiInput,
        placement: UiPlacement,
        failure: UiFailure,
    ) -> u64 {
        self.queued_ui += 1;
        self.enqueue_body(
            QueuedSceneCommand::Ui(QueuedUi {
                preparation: UiPreparation::new(input),
                placement,
                failure,
            }),
            false,
        )
    }

    pub(in crate::scene) fn has_pending_screen_ui(&self) -> bool {
        self.items.iter().any(|queued| {
            matches!(
                &queued.command,
                QueuedSceneCommand::Ui(QueuedUi {
                    placement: UiPlacement::Screen { .. },
                    ..
                }) | QueuedSceneCommand::Script(ScriptCommand::Ui(UiCommand::ShowScreen { .. }))
            )
        })
    }

    pub(super) fn cancel_ui_preparations(&mut self) {
        if self.queued_ui == 0 {
            return;
        }
        self.items
            .retain(|queued| !matches!(queued.command, QueuedSceneCommand::Ui(_)));
        self.queued_ui = 0;
    }

    pub(super) fn prepare_front_ui(
        &mut self,
        runtime: &mut ScriptRuntimeState,
        redraw: &mut crate::redraw::Redraw,
        mut is_live: impl FnMut(Entity) -> bool,
    ) -> Option<UiActivities> {
        if !matches!(
            self.items.front().map(|queued| &queued.command),
            Some(QueuedSceneCommand::Ui(_))
        ) {
            return None;
        }
        let SequencedScriptCommand {
            sequence,
            command,
            host_requested,
            host_navigation_ticket,
            provenance,
        } = self.items.pop_front().expect("inspected queue head");
        let QueuedSceneCommand::Ui(mut request) = command else {
            unreachable!("inspected UI queue head")
        };
        if matches!(&request.failure, UiFailure::Input { root: Some(root), .. } if !is_live(*root))
        {
            self.queued_ui -= 1;
            return None;
        }
        let owner = match &request.placement {
            UiPlacement::Screen { done, .. } | UiPlacement::Overlay { done, .. } => *done,
        };
        if owner.is_some_and(|owner| !runtime.owns_request(owner)) {
            self.queued_ui -= 1;
            return None;
        }
        match request.preparation.advance(
            runtime.generation(),
            crate::storage::storage_ready(),
            redraw,
        ) {
            UiPoll::Waiting(preparation) => {
                request.preparation = preparation;
                self.items.push_front(SequencedScriptCommand {
                    sequence,
                    command: QueuedSceneCommand::Ui(request),
                    host_requested,
                    host_navigation_ticket,
                    provenance,
                });
                None
            }
            UiPoll::Ready(prepared) => {
                self.queued_ui -= 1;
                let command = match request.placement {
                    UiPlacement::Screen { done, push } => UiCommand::ShowScreen {
                        screen: prepared.screen,
                        done,
                        push,
                    },
                    UiPlacement::Overlay {
                        name,
                        lifetime,
                        done,
                    } => {
                        if lifetime.is_none() {
                            runtime.mounted_ui_overlays.insert(
                                name.clone(),
                                crate::state::MountedUiOverlay {
                                    component: prepared.target,
                                    arguments: prepared.arguments,
                                },
                            );
                        } else {
                            runtime.mounted_ui_overlays.remove(&name);
                        }
                        UiCommand::ShowOverlay {
                            name,
                            lifetime,
                            done,
                            screen: prepared.screen,
                        }
                    }
                };
                self.items.push_front(SequencedScriptCommand {
                    sequence,
                    command: QueuedSceneCommand::Script(ScriptCommand::Ui(command)),
                    host_requested,
                    host_navigation_ticket,
                    provenance,
                });
                Some(prepared.activities)
            }
            UiPoll::Cancelled => {
                self.queued_ui -= 1;
                self.discard_failed_story_commands();
                None
            }
            UiPoll::Failed(error) => {
                self.queued_ui -= 1;
                match request.failure {
                    UiFailure::Story(description) => {
                        fail_runtime(runtime, self, &description, &error)
                    }
                    UiFailure::Input { description, .. } => {
                        crate::script::emit_script_diagnostic(&description, &error)
                    }
                }
                None
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
