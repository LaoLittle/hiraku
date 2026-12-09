use super::{story::{ScriptBootstrap, StoryRuntime, StoryRuntimeEvent}, capabilities::{StoryEffect, StoryWait}, navigation::{NavigationKind, NavigationReset}, replay::{InputKind, boundary}};
use crate::{storage::UserSettings, vfs::VfsResource};
use hiraku_script::Value;

mod presentation;
pub(crate) use presentation::Presentation;

pub(super) fn prepare(
    vfs: &VfsResource,
    mut bootstrap: ScriptBootstrap,
    settings: &UserSettings,
    program: crate::script::story::StoryProgram,
) -> Result<(ScriptBootstrap, crate::script::story::StoryProgram, Presentation), String> {
    if bootstrap.requires_exit_checkpoint {
        return Err("the journal has no elapsed time for the saved actor exit; a matching VM checkpoint is required".into());
    }
    let mut presentation = Presentation::default();
    // A session reset can start the journal after startup while retaining its
    // project UI roles. Keep that baseline; registrations encountered in the
    // current replay replace it. Mounted presentation is rebuilt from scratch.
    bootstrap.mounted_ui_overlays.clear();
    let journal = bootstrap
        .replay
        .as_ref()
        .ok_or("save has no replay journal")?;
    let mut cursor = journal.playback().map_err(|e| e.to_string())?;
    let mut path = journal.entry_script.clone();
    let mut story = match program.for_path(&path) {
        Some(program) => StoryRuntime::new(program).map_err(|e| e.to_string())?,
        None => create(vfs, &path)?,
    };
    story.set_canvas_size(super::story::canvas_size_from_vfs(&vfs.0));
    story
        .set_globals(super::capabilities::engine_globals(settings))
        .map_err(|error| error.to_string())?;
    let mut dialogue = String::new();
    let mut audio = None;
    // Reconstruction folds stage mutations into their final presentation; it
    // cannot recover the old GPU frame at a destination inside a capture pair.
    let mut composition_held = false;
    let mut idle_steps = 0;
    for _ in 0..1_000_000 {
        story.replay_inputs(cursor.native_inputs());
        let event = story.step().map_err(|e| e.to_string())?;
        if let Some(current) = story.current_script() { path = current.to_owned(); }
        let (inputs, unrecordable) = story.take_native_trace();
        if unrecordable {
            return Err("native input cannot be restored deterministically".into());
        }
        for (point, value) in inputs {
            let recorded = cursor
                .input(InputKind::Native, &point)
                .map_err(|e| e.to_string())?;
            if recorded != value {
                return Err("recorded native input changed during replay".into());
            }
        }
        let Some(mut event) = event else {
            idle_steps += 1;
            if idle_steps >= 128 {
                return Err("deterministic replay stalled before an external boundary".into());
            }
            continue;
        };
        idle_steps = 0;
        if let StoryRuntimeEvent::Effect(effect) | StoryRuntimeEvent::TaskEffect { effect, .. } =
            &event
        {
            let effect_path = match &event {
                StoryRuntimeEvent::TaskEffect { instance, .. } => story.effect_origin(*instance).unwrap_or(&path),
                _ => &path,
            };
            presentation.record(effect.clone(), effect_path, vfs)?;
            match effect {
                StoryEffect::Composition(command) => {
                    composition_held = matches!(command, crate::scene::composition::CompositionCommand::Capture);
                }
                StoryEffect::SetUiRole { role, component } => {
                    match component {
                        Some(component) => { bootstrap.ui_registry.insert(role.as_key().into(), component.as_ref().clone()); }
                        None => { bootstrap.ui_registry.remove(role.as_key()); }
                    }
                }
                StoryEffect::Say { .. } | StoryEffect::PresentDialogue { .. }
                | StoryEffect::ContinueDialogue { .. } | StoryEffect::ShowPrinter
                    if matches!(event, StoryRuntimeEvent::Effect(_)) => {
                    if let Some(component) = bootstrap.ui_registry.get("dialogue") {
                        super::story::restore_dialogue_mount(&mut bootstrap.mounted_ui_overlays, component)?;
                    }
                }
                StoryEffect::MountUiOverlay {
                    name,
                    component,
                    arguments,
                    lifetime: None,
                } => {
                    let arguments = arguments
                        .iter()
                        .map(|value| story.encode_ui_payload(value))
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|error| error.to_string())?;
                    bootstrap.mounted_ui_overlays.insert(
                        name.clone(),
                        crate::state::MountedUiOverlay {
                            component: component.as_ref().clone(),
                            arguments,
                        },
                    );
                }
                StoryEffect::MountUiOverlay {
                    name,
                    lifetime: Some(_),
                    ..
                }
                | StoryEffect::UnmountUiOverlay { name, .. } => {
                    bootstrap.mounted_ui_overlays.remove(name);
                }
                _ => (),
            }
        }
        // The recorded deadline replaces this host wait, not its response.
        // Leave animations suspended too: completing them here would execute
        // script statements which never ran before the live interruption.
        if story.replay_deadline_due() {
            continue;
        }
        if let Some(point) = boundary(&path, &mut dialogue, &event)? {
            if cursor.exhausted() {
                cursor.finish(&point).map_err(|e| e.to_string())?;
                if composition_held {
                    return Err("the replay destination is inside a frozen stage composition".into());
                }
                if let StoryRuntimeEvent::OpenUi {
                    target,
                    origin,
                    arguments,
                } = &event
                {
                    bootstrap.pending_ui_screen = Some(target.resolve(&bootstrap.ui_registry, origin.as_deref())?);
                    bootstrap.pending_ui_arguments = arguments.clone();
                } else {
                    bootstrap.pending_ui_screen = None;
                    bootstrap.pending_ui_arguments.clear();
                }
                story.finish_replay();
                bootstrap.startup_script = story.entry_path().ok_or("story has no entry path")?.to_owned();
                bootstrap.snapshot = Some(story.snapshot().map_err(|e| e.to_string())?);
                bootstrap.values.clear();
                let program = story.entry_program();
                return Ok((bootstrap, program, presentation.finish()));
            }
            if cursor.next_kind() == Some(&InputKind::Navigation) {
                let crate::state::StoredValue::String(request) = cursor
                    .input(InputKind::Navigation, &point)
                    .map_err(|e| e.to_string())?
                else {
                    return Err("invalid recorded UI navigation".into());
                };
                event = StoryRuntimeEvent::Effect(StoryEffect::Navigate(
                    hiraku_script::hson::from_str(&request).map_err(|e| e.to_string())?,
                ));
            } else {
                let value = match &event {
                    StoryRuntimeEvent::Wait(StoryWait::DialogueAdvance) => {
                        cursor.dialogue(&point).map_err(|e| e.to_string())?;
                        Value::Unit
                    }
                    StoryRuntimeEvent::Choice { .. } => super::stored_value_to_hks(
                        cursor
                            .input(InputKind::Choice, &point)
                            .map_err(|e| e.to_string())?,
                    ),
                    StoryRuntimeEvent::OpenUi { .. } => {
                        let payload = crate::script::ui::UiPayload::from_replay(cursor
                            .input(InputKind::UiResult, &point).map_err(|e| e.to_string())?)?;
                        story.decode_ui_payload(&payload)?
                    }
                    StoryRuntimeEvent::RandomInt { .. } => super::stored_value_to_hks(
                        cursor
                            .input(InputKind::Random, &point)
                            .map_err(|e| e.to_string())?,
                    ),
                    _ => return Err("unsupported replay boundary".into()),
                };
                story.resume(value).map_err(|e| e.to_string())?;
                continue;
            }
        }
        match event {
            StoryRuntimeEvent::CancelEffect { effect: StoryEffect::Composition(_), .. } => composition_held = false,
            StoryRuntimeEvent::CancelEffect { instance, effect: StoryEffect::PlaySfxChannel { channel, looped: true, .. }, .. } => {
                if presentation.story_loops.get(&channel).is_some_and(|sound| sound.owner == instance) {
                    presentation.story_loops.remove(&channel);
                }
            }
            StoryRuntimeEvent::TaskEffect { instance, effect: StoryEffect::PlaySfxChannel { channel, path, volume, looped, .. }, .. } => {
                // Missing task SFX completes without replacing the current
                // channel, just as at live ingress. Never decode historical audio.
                if audio.is_none() {
                    audio = Some(crate::audio::load_sfx_definitions(&vfs.0).map_err(|e| e.to_string())?);
                }
                if audio.as_ref().is_some_and(|catalog| catalog.contains_key(&path)) {
                    if let Some(old) = presentation.story_loops.remove(&channel) {
                        story.complete_task_effect(old.owner).map_err(|e| e.to_string())?;
                    }
                    presentation.effects.retain(|effect| !matches!(effect,
                        StoryEffect::PlayBgm { channel: Some(name), .. } if name == &channel));
                    if looped {
                        presentation.story_loops.insert(channel, crate::scene::story_loops::LoopSnapshot::playing(path, instance, volume));
                        // A loop remains an outstanding, cancellable operation.
                        continue;
                    }
                }
                story.complete_task_effect(instance).map_err(|e| e.to_string())?;
            }
            StoryRuntimeEvent::TaskEffect { instance, effect: StoryEffect::StopSfxChannel { channel, .. }, .. } => {
                if let Some(old) = presentation.story_loops.remove(&channel) {
                    story.complete_task_effect(old.owner).map_err(|e| e.to_string())?;
                }
                story.complete_task_effect(instance).map_err(|e| e.to_string())?;
            }
            StoryRuntimeEvent::TaskEffect { instance, effect: StoryEffect::SetSfxChannelVolume { channel, volume, .. }, .. } => {
                if let Some(sound) = presentation.story_loops.get_mut(&channel) { sound.volume = volume; }
                story.complete_task_effect(instance).map_err(|e| e.to_string())?;
            }
            StoryRuntimeEvent::TaskEffect { instance, .. } => {
                story
                    .complete_task_effect(instance)
                    .map_err(|e| e.to_string())?;
            }
            StoryRuntimeEvent::Wait(_) => story.resume(Value::Unit).map_err(|e| e.to_string())?,
            StoryRuntimeEvent::Effect(StoryEffect::Navigate(request)) => {
                if request.reset != NavigationReset::None {
                    presentation = Presentation::default();
                    bootstrap.mounted_ui_overlays.clear();
                }
                let next_path = vfs
                    .0
                    .resolve_path(request.origin.as_deref().or(Some(&path)), &request.path);
                if request.kind == NavigationKind::Call {
                    story.enter_call(&next_path).map_err(|error| error.to_string())?;
                    path = next_path;
                    continue;
                }
                composition_held = false;
                // Goto cancels operations from the departing VM even when it
                // retains presentation; a call above retains their ownership.
                presentation.story_loops.clear();
                let program = match story.program_for_path(&next_path) {
                    Some(program) => program,
                    None => crate::script::story::compile_story_program(&vfs.0, &next_path)?,
                };
                let mut next = StoryRuntime::prepare_navigation(program, Some(&story), &request, settings);
                let mut stage = None;
                while let Err(error) = &next && error.needs_wider_program()
                    && let Some(wider) = crate::script::project::Widening::next(stage)
                {
                    let program = wider.compile(&vfs.0, &next_path, &story.library_paths())?;
                    next = StoryRuntime::prepare_navigation(program, Some(&story), &request, settings);
                    stage = Some(wider);
                }
                let mut next = next.map_err(|error| error.to_string())?;
                if request.reset != NavigationReset::Session {
                    next.adopt_session(&mut story, request.reset == NavigationReset::Presentation);
                } else {
                    next.inherit_reset_identities(&story);
                }
                path = next_path;
                story = next;
            }
            StoryRuntimeEvent::Completed(_) => {
                return Err("story completed before the saved destination".into());
            }
            StoryRuntimeEvent::Effect(StoryEffect::Exit) => {
                return Err("story exited before the saved destination".into());
            }
            _ => (),
        }
    }
    Err("deterministic replay exceeded its execution budget".into())
}

fn create(vfs: &VfsResource, path: &str) -> Result<StoryRuntime, String> {
    let program = crate::script::story::compile_story_program(&vfs.0, path)?;
    StoryRuntime::new(program).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests ;
