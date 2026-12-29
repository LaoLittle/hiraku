use std::{
    collections::{BTreeMap, VecDeque},
    path::PathBuf,
    sync::Arc,
};

use hiraku_script::Value;

use crate::{
    scene::{
        DialogueHistoryState,
        pictures::{PictureCommand, apply_picture_command_with_clips},
        story_loops::LoopSnapshot,
    },
    script::{
        capabilities::{StoryEffect, StoryWait},
        entry_baseline::{
            EntryHistoryAnchor, EntrySeekAnchor, SCRIPT_ENTRY_BASELINE_FORMAT, ScriptEntryBaseline,
        },
        navigation::{NavigationKind, NavigationReset, resolve_navigation_path},
        project::Widening,
        replay::{InputKind, ReplayEvent, ReplayEvents, ReplayJournal, ReplayPoint, boundary},
        story::{
            DivergenceReason, PreparedLoad, RecoveryMode, RecoveryOutcome, ReplayOrigin,
            ScriptBootstrap, ScriptRequestId, ScriptRuntimeState, StoryRuntime, StoryRuntimeEvent,
            canvas_size_from_vfs, compile_story_program, prepare_story_load,
            start_story_runtime_with_mode,
        },
        ui::UiPayload,
    },
    state::{
        AudioSnapshot, MountedUiOverlay, SaveGameData, SceneSnapshot, StoredValue,
    },
    storage::{UserSettings, decode_save_data, encode_save_data},
    vfs::VfsResource,
};

fn fixture(files: &[(&str, &str)]) -> VfsResource {
    let mut builder = hiraku_hdp::PackageBuilder::new();
    for (path, source) in files {
        builder
            .add_file(*path, source.as_bytes())
            .expect("add fixture file");
    }
    let package = builder
        .build(hiraku_hdp::PackOptions::default())
        .expect("build fixture package");
    let archive = hiraku_hdp::Archive::from_bytes(Arc::<[u8]>::from(package.volumes[0].clone()))
        .expect("load fixture archive");
    let store = crate::vfs::HdpArchiveStore::default();
    store
        .publish(Arc::new(archive), PathBuf::from("fixture.hdp"))
        .expect("publish fixture");
    VfsResource(
        crate::vfs::HdpVfs::new_with_config_and_store(
            PathBuf::new(),
            "hdp://fixture.hdp/settings.hson",
            "hdp://fixture.hdp/startup.hks",
            store,
        )
        .into(),
    )
}

#[derive(Clone)]
enum ScriptAction {
    Advance,
    Choice(i64),
    UiResult(StoredValue),
    StopAtBoundary,
}

struct SessionDriver {
    vfs: VfsResource,
    settings: UserSettings,
    story: StoryRuntime,
    path: String,
    journal: ReplayJournal,
    scene: SceneSnapshot,
    history: DialogueHistoryState,
    ui_registry: BTreeMap<String, String>,
    mounted_ui_overlays: BTreeMap<String, MountedUiOverlay>,
    entry_baseline: Option<Arc<ScriptEntryBaseline>>,
    dialogue_sig: String,
    next_seek_req: u64,
}

impl SessionDriver {
    fn start(vfs: VfsResource, entry_script: &str) -> Self {
        let settings = UserSettings::default();
        let program = compile_story_program(&vfs.0, entry_script).expect("compile entry");
        let mut story = StoryRuntime::new(program).expect("new story");
        story.set_canvas_size(canvas_size_from_vfs(&vfs.0));
        story
            .set_globals(crate::script::capabilities::engine_globals(&settings))
            .expect("globals");
        let journal = ReplayJournal::recording(entry_script.to_owned());
        let mut driver = Self {
            vfs,
            settings,
            story,
            path: entry_script.to_owned(),
            journal,
            scene: SceneSnapshot::default(),
            history: DialogueHistoryState::default(),
            ui_registry: BTreeMap::new(),
            mounted_ui_overlays: BTreeMap::new(),
            entry_baseline: None,
            dialogue_sig: String::new(),
            next_seek_req: 1,
        };
        driver.capture_baseline();
        driver
    }

    fn capture_baseline(&mut self) {
        let entry_script = self
            .story
            .entry_path()
            .map(str::to_owned)
            .unwrap_or_else(|| self.path.clone());
        let session = self
            .story
            .export_entry_snapshot()
            .expect("export entry snapshot");
        let baseline = ScriptEntryBaseline {
            format: SCRIPT_ENTRY_BASELINE_FORMAT,
            entry_script,
            session,
            scene: self.scene.clone(),
            ui_registry: self.ui_registry.clone(),
            mounted_ui_overlays: self.mounted_ui_overlays.clone(),
            replay_start: self.journal.anchor(),
            history: EntryHistoryAnchor::capture(&self.history),
            seek: EntrySeekAnchor::capture(&self.history.seek),
        };
        baseline.validate().expect("valid baseline");
        self.entry_baseline = Some(Arc::new(baseline));
    }

    fn run_actions(&mut self, actions: impl IntoIterator<Item = ScriptAction>) {
        let mut queue: VecDeque<ScriptAction> = actions.into_iter().collect();
        let textures = crate::texture::load_texture_catalog(&self.vfs.0).unwrap_or_default();
        let audio = crate::audio::load_audio_catalog(&self.vfs.0).unwrap_or_default();

        for _ in 0..10_000 {
            let event = self.story.step().expect("story step");
            self.history
                .push_pending_sources(self.story.take_text_records());
            if let Some(current) = self.story.current_script() {
                self.path = current.to_owned();
            }
            let (inputs, unrecordable) = self.story.take_native_trace();
            assert!(!unrecordable);
            for (point, value) in inputs {
                self.journal.input(InputKind::Native, point, value);
            }
            let Some(event) = event else { continue };

            if let StoryRuntimeEvent::Effect(effect)
            | StoryRuntimeEvent::TaskEffect { effect, .. } = &event
            {
                match effect {
                    StoryEffect::Say {
                        speaker,
                        text,
                        voice,
                        summary,
                        new_line,
                        ..
                    } => {
                        self.scene.printer_visible = true;
                        self.history.publish_utterance(
                            &mut self.scene,
                            speaker,
                            text,
                            voice.clone(),
                            summary.clone(),
                            *new_line,
                        );
                    }
                    StoryEffect::PresentDialogue {
                        speaker,
                        text,
                        voice,
                        summary,
                        ..
                    } => {
                        self.scene.printer_visible = true;
                        self.history.publish_utterance(
                            &mut self.scene,
                            speaker,
                            text,
                            voice.clone(),
                            summary.clone(),
                            false,
                        );
                    }
                    StoryEffect::ContinueDialogue { text, .. } => {
                        self.scene.printer_visible = true;
                        self.history.continue_utterance(&mut self.scene, text);
                    }
                    StoryEffect::HidePrinter { clear, .. } => {
                        self.scene.printer_visible = false;
                        if *clear {
                            DialogueHistoryState::clear_dialogue_page(&mut self.scene);
                        }
                    }
                    StoryEffect::ClearDialogueText => {
                        DialogueHistoryState::clear_dialogue_page(&mut self.scene);
                    }
                    StoryEffect::MarkScene { origin } => {
                        if *origin {
                            self.history.seek.origin_armed = true;
                        } else {
                            self.history.seek.armed = true;
                        }
                    }
                    StoryEffect::SceneTitles(titles) => {
                        self.scene.scene_titles = titles.clone().into();
                    }
                    StoryEffect::PlayBgm {
                        channel,
                        path,
                        volume,
                        looped,
                        ..
                    } => {
                        let resolved = audio
                            .resolve_music(path)
                            .map(|d| d.path.clone())
                            .unwrap_or_else(|| path.clone());
                        let snap = AudioSnapshot {
                            path: resolved,
                            volume: *volume,
                            looped: *looped,
                        };
                        if let Some(ch) = channel {
                            self.scene.music_channels.insert(ch.clone(), snap);
                        } else {
                            self.scene.bgm = Some(snap);
                            self.scene.bgm_gain = None;
                        }
                    }
                    StoryEffect::StopBgm { .. } => {
                        self.scene.bgm = None;
                        self.scene.bgm_gain = None;
                    }
                    StoryEffect::SetBgmVolume { volume, .. } => {
                        if let Some(bgm) = self.scene.bgm.as_mut() {
                            bgm.volume = *volume;
                        }
                    }
                    StoryEffect::Picture(command) => {
                        let mut cmd = command.clone();
                        if let PictureCommand::Show {
                            path,
                            rect,
                            video: None,
                            ..
                        } = &mut cmd
                            && let Some(def) = textures.resolve(path)
                        {
                            *path = def.path.clone();
                            *rect = def.rect;
                        }
                        let crate::state::SceneSnapshotData {
                            pictures, clips, ..
                        } = &mut *self.scene;
                        apply_picture_command_with_clips(pictures, clips, cmd)
                            .expect("apply picture");
                    }
                    StoryEffect::Clip(clip) => {
                        self.scene.clips.apply(clip.clone()).expect("apply clip");
                    }
                    StoryEffect::SetUiRole { role, component } => match component {
                        Some(component) => {
                            self.ui_registry
                                .insert(role.as_key().into(), component.as_ref().clone());
                        }
                        None => {
                            self.ui_registry.remove(role.as_key());
                        }
                    },
                    StoryEffect::MountUiOverlay {
                        name,
                        component,
                        arguments,
                        lifetime: None,
                    } => {
                        let args = arguments
                            .iter()
                            .map(|v| self.story.encode_ui_payload(v).expect("encode payload"))
                            .collect();
                        self.mounted_ui_overlays.insert(
                            name.clone(),
                            MountedUiOverlay {
                                component: component.as_ref().clone(),
                                arguments: args,
                            },
                        );
                    }
                    StoryEffect::UnmountUiOverlay { name, .. } => {
                        self.mounted_ui_overlays.remove(name);
                    }
                    _ => {}
                }
            }

            if let Some(point) = boundary(&self.path, &mut self.dialogue_sig, &event).expect("point")
            {
                if let StoryRuntimeEvent::RandomInt { min, max } = event {
                    self.journal.destination = Some(point);
                    let value = self.journal.random_int(min, max);
                    self.story.resume(Value::Int(value)).expect("resume random");
                    continue;
                }

                // Settle checkpoint & seek trail at every interactive boundary.
                let is_choice = matches!(event, StoryRuntimeEvent::Choice { .. });
                let is_dialogue = matches!(event, StoryRuntimeEvent::Wait(StoryWait::DialogueAdvance));
                if is_choice || is_dialogue {
                    self.journal.destination = Some(point.clone());
                    let req = ScriptRequestId(self.next_seek_req);
                    self.next_seek_req += 1;
                    let history_end = self.history.records.last().map_or(0, |r| r.id);
                    let is_point = self.history.seek.settle(req, is_choice, history_end);
                    let mut cp = self.save_inner(false);
                    cp.seek_cursor = self.history.seek.capture_cursor();
                    let cp = Arc::new(cp);
                    if is_dialogue && let Some(record) = self.history.records.last_mut() {
                        record.checkpoint = Some(cp.clone());
                    }
                    if is_point {
                        self.history.push_seek_point(cp);
                    }
                }

                let action = queue.pop_front().expect("unexpected extra boundary");
                match action {
                    ScriptAction::StopAtBoundary => {
                        self.journal.destination = Some(point);
                        return;
                    }
                    ScriptAction::Advance => {
                        assert!(matches!(
                            event,
                            StoryRuntimeEvent::Wait(StoryWait::DialogueAdvance)
                        ));
                        self.journal.dialogue(&point).expect("record dialogue");
                        self.story.resume(Value::Unit).expect("resume dialogue");
                    }
                    ScriptAction::Choice(index) => {
                        assert!(matches!(event, StoryRuntimeEvent::Choice { .. }));
                        self.journal
                            .input(InputKind::Choice, point, StoredValue::Int(index));
                        self.story
                            .resume(Value::Int(index))
                            .expect("resume choice");
                        self.history
                            .seek
                            .answered(ScriptRequestId(self.next_seek_req - 1));
                    }
                    ScriptAction::UiResult(value) => {
                        assert!(matches!(event, StoryRuntimeEvent::OpenUi { .. }));
                        let payload = UiPayload::from_stored(&value).expect("ui payload");
                        let replay_val = payload.replay_value().expect("replay value");
                        self.journal.input(InputKind::UiResult, point, replay_val);
                        let decoded = self
                            .story
                            .decode_ui_payload(&payload)
                            .expect("decode ui payload");
                        self.story.resume(decoded).expect("resume ui");
                    }
                }
                continue;
            }

            match event {
                StoryRuntimeEvent::TaskEffect {
                    instance,
                    effect:
                        StoryEffect::PlaySfxChannel {
                            channel,
                            path,
                            volume,
                            looped: true,
                            ..
                        },
                    ..
                } => {
                    if audio.resolve_sfx(&path).is_some() {
                        if let Some(old) = self.scene.story_loops.remove(&channel) {
                            self.story
                                .complete_task_effect(old.owner)
                                .expect("complete replaced loop");
                        }
                        self.scene
                            .story_loops
                            .insert(channel, LoopSnapshot::playing(path, instance, volume));
                    } else {
                        self.story
                            .complete_task_effect(instance)
                            .expect("complete missing sfx");
                    }
                }
                StoryRuntimeEvent::TaskEffect { instance, .. } => {
                    self.story
                        .complete_task_effect(instance)
                        .expect("complete task effect");
                }
                StoryRuntimeEvent::Wait(_) => {
                    self.story.resume(Value::Unit).expect("resume wait");
                }
                StoryRuntimeEvent::Effect(StoryEffect::Navigate(request)) => {
                    let next_path = resolve_navigation_path(
                        &self.vfs.0,
                        request.origin.as_deref().or(Some(&self.path)),
                        &request.path,
                    );
                    if request.kind == NavigationKind::Call {
                        self.story.enter_call(&next_path).expect("enter call");
                        self.path = next_path;
                        continue;
                    }
                    let program = match self.story.program_for_path(&next_path) {
                        Some(p) => p,
                        None => compile_story_program(&self.vfs.0, &next_path).expect("compile goto"),
                    };
                    let mut next = StoryRuntime::prepare_navigation(
                        program,
                        Some(&self.story),
                        &request,
                        &self.settings,
                    );
                    let mut stage = None;
                    while let Err(err) = &next
                        && err.needs_wider_program()
                        && let Some(wider) = Widening::next(stage)
                    {
                        let wider_prog = wider
                            .compile(&self.vfs.0, &next_path, &self.story.library_paths())
                            .expect("widen goto");
                        next = StoryRuntime::prepare_navigation(
                            wider_prog,
                            Some(&self.story),
                            &request,
                            &self.settings,
                        );
                        stage = Some(wider);
                    }
                    let mut next = next.expect("prepared navigation");
                    self.scene.story_loops.clear();
                    if request.reset != NavigationReset::None {
                        self.scene = SceneSnapshot::default();
                        self.mounted_ui_overlays.clear();
                    }
                    if request.reset == NavigationReset::Session {
                        self.history.install_aligned(Vec::new(), Vec::new());
                        self.history.seek = Default::default();
                        next.inherit_reset_identities(&self.story);
                        self.journal = ReplayJournal::recording(next_path.clone());
                        self.dialogue_sig.clear();
                    } else {
                        next.adopt_session(
                            &mut self.story,
                            request.reset == NavigationReset::Presentation,
                        );
                    }
                    self.story = next;
                    self.path = next_path;
                    self.capture_baseline();
                }
                StoryRuntimeEvent::Completed(_) | StoryRuntimeEvent::Effect(StoryEffect::Exit) => {
                    panic!("story finished before all scripted actions were consumed");
                }
                _ => {}
            }
        }
        panic!("session driver exceeded step limit");
    }

    fn save_inner(&self, with_history: bool) -> SaveGameData {
        let mut data = SaveGameData {
            version: crate::state::CURRENT_SAVE_VERSION,
            resume_script: self
                .story
                .entry_path()
                .map(str::to_owned)
                .unwrap_or_else(|| self.path.clone()),
            scene: self.scene.clone(),
            vm_snapshot: Some(self.story.snapshot().expect("snapshot")),
            replay: Some(self.journal.clone()),
            ui_registry: self.ui_registry.clone(),
            mounted_ui_overlays: self.mounted_ui_overlays.clone(),
            entry_baseline: self.entry_baseline.clone(),
            ..Default::default()
        };
        if with_history {
            let (entries, records) = self.history.save_window();
            data.dialogue_history = entries.to_vec();
            data.history_records = records.to_vec();
            data.seek_cursor = self.history.seek.cursor(None);
            data.seek_points = self.history.seek.points.clone();
        }
        data
    }

    fn save_roundtrip(&self) -> SaveGameData {
        let raw = self.save_inner(true);
        let bytes = encode_save_data(&raw);
        decode_save_data(&bytes).expect("decode saved game")
    }
}

fn step_until_boundary(story: &mut StoryRuntime) -> StoryRuntimeEvent {
    for _ in 0..1000 {
        let Some(event) = story.step().expect("step") else {
            continue;
        };
        match event {
            StoryRuntimeEvent::Wait(StoryWait::DialogueAdvance)
            | StoryRuntimeEvent::Choice { .. }
            | StoryRuntimeEvent::OpenUi { .. }
            | StoryRuntimeEvent::RandomInt { .. } => return event,
            StoryRuntimeEvent::TaskEffect { instance, .. } => {
                story
                    .complete_task_effect(instance)
                    .expect("complete task effect");
            }
            _ => {}
        }
    }
    panic!("story did not reach boundary");
}

#[test]
fn modified_chapter_recovers_locally_even_when_preceding_chapter_is_deleted() {
    let shared = "global var progress = 10";
    let ch1 = r#"
        let s = @shared
        s.progress = 20
        "Prologue line"
        story.goto(@ch2, .{ reset: .none, preload: false })
    "#;
    let ch2_v1 = r#"
        let s = @shared
        global var chapterScore = s.progress + 5
        "Chapter 2 line A"
        "Chapter 2 line B"
    "#;
    // ch2_v2 changes bytecode; ch1 is completely deleted from the project!
    let ch2_v2 = r#"
        let s = @shared
        let refactored = 99
        global var chapterScore = s.progress + 5
        "Chapter 2 line A"
        "Chapter 2 line B"
    "#;

    let vfs_v1 = fixture(&[("shared.hks", shared), ("ch1.hks", ch1), ("ch2.hks", ch2_v1)]);
    let mut driver = SessionDriver::start(vfs_v1, "hdp://fixture.hdp/ch1.hks");
    driver.run_actions([
        ScriptAction::Advance,
        ScriptAction::Advance,
        ScriptAction::StopAtBoundary,
    ]);
    let save = driver.save_roundtrip();
    assert!(save.entry_baseline.is_some());
    assert_eq!(
        save.entry_baseline.as_ref().unwrap().entry_script,
        "hdp://fixture.hdp/ch2.hks"
    );

    // Delete ch1.hks completely — full replay from ch1 is now impossible!
    let vfs_v2 = fixture(&[("shared.hks", shared), ("ch2.hks", ch2_v2)]);
    let prepared = prepare_story_load(
        &vfs_v2,
        save,
        &UserSettings::default(),
        None,
        RecoveryMode::Soft,
    )
    .expect("local recovery must succeed even when preceding chapter is deleted");
    assert_eq!(
        prepared.outcome,
        RecoveryOutcome::Replayed {
            origin: ReplayOrigin::ScriptEntry
        }
    );
    assert!(prepared.outcome.user_notice().is_none());
    assert_eq!(
        prepared.scene.dialogue.as_ref().unwrap().text,
        "Chapter 2 line B"
    );
    assert_eq!(
        prepared
            .runtime
            .story()
            .unwrap()
            .export_global("ch2.chapterScore")
            .unwrap(),
        Some(Value::Int(25))
    );
    assert!(
        prepared.runtime.entry_baseline.is_some(),
        "baseline must stay active after local recovery"
    );
}

#[test]
fn goto_reset_modes_and_heap_aliasing_and_added_global_survive_local_recovery() {
    let shared = r#"
        struct Bag { count: Int }
        global var sharedBox: Bag = .{ count: 1 }
        global var aliasBox: Bag = sharedBox
        global let hud = ui.mount(@hud.main, ()).commit()
    "#;
    let ui_src = r#"
        global fn main(p: Unit) -> UiNode { box { text("HUD") } }
        global fn dialogue() -> UiNode { box { text("HUD") } }
    "#;
    let ch1 = r#"
        let s = @shared
        s.sharedBox.count = 40
        s.hud.await()
        scene.picture("bg", "room/a")
        story.goto(@ch2, .{ reset: .none, preload: false })
    "#;
    let ch2_v1 = r#"
        let s = @shared
        s.aliasBox.count += 2
        global let sawAlias = s.sharedBox.count
        global let hudAlive = s.hud.exists()
        if hudAlive { s.hud.unmount().time(1ms).await() }
        global let hudAfterUnmount = s.hud.exists()
        "Arrived"
    "#;
    let ch2_v2 = r#"
        let s = @shared
        global var addedCounter = 7
        s.aliasBox.count += 2
        global let sawAlias = s.sharedBox.count
        global let hudAlive = s.hud.exists()
        if hudAlive { s.hud.unmount().time(1ms).await() }
        global let hudAfterUnmount = s.hud.exists()
        "Arrived"
    "#;

    let vfs_v1 = fixture(&[
        ("shared.hks", shared),
        ("hud.hks", ui_src),
        ("ch1.hks", ch1),
        ("ch2.hks", ch2_v1),
    ]);
    let mut driver = SessionDriver::start(vfs_v1, "hdp://fixture.hdp/ch1.hks");
    driver.run_actions([ScriptAction::StopAtBoundary]);
    let save = driver.save_roundtrip();

    let vfs_v2 = fixture(&[
        ("shared.hks", shared),
        ("hud.hks", ui_src),
        ("ch1.hks", ch1),
        ("ch2.hks", ch2_v2),
    ]);
    let prepared = prepare_story_load(
        &vfs_v2,
        save,
        &UserSettings::default(),
        None,
        RecoveryMode::Soft,
    )
    .expect("local recovery with goto(.none), heap alias, MountedUi, added global");
    assert_eq!(
        prepared.outcome,
        RecoveryOutcome::Replayed {
            origin: ReplayOrigin::ScriptEntry
        }
    );
    let story = prepared.runtime.story().unwrap();
    assert_eq!(
        story.export_global("ch2.sawAlias").unwrap(),
        Some(Value::Int(42)),
        "mutation through alias must remain visible through aliased global"
    );
    assert_eq!(
        story.export_global("ch2.hudAlive").unwrap(),
        Some(Value::Bool(true)),
        "retained MountedUi global must stay alive across goto(.none)"
    );
    assert_eq!(
        story.export_global("ch2.hudAfterUnmount").unwrap(),
        Some(Value::Bool(false)),
        "retained MountedUi global unmount + await must transition exists() to false"
    );
    assert_eq!(
        story.export_global("ch2.addedCounter").unwrap(),
        Some(Value::Int(7)),
        "added compatible global must initialize once"
    );
    assert!(
        prepared.scene.pictures.contains_key("bg"),
        "stage picture must survive goto(.none)"
    );

    // Verify goto(.presentation) clears stage and HUD while keeping globals, and
    // goto(.session) starts fresh globals & journal while preserving UI roles.
    let ch1_pres = r#"
        let s = @shared
        s.sharedBox.count = 55
        s.hud.await()
        scene.picture("bg", "room/a")
        story.goto(@ch2, .{ reset: .presentation, preload: false })
    "#;
    let ch2_pres_v1 = r#"
        let s = @shared
        global let kept = s.sharedBox.count
        global let hudAlive = s.hud.exists()
        "Clean stage"
    "#;
    let ch2_pres_v2 = format!("let edit = 1\n{ch2_pres_v1}");
    let vfs_pres1 = fixture(&[
        ("shared.hks", shared),
        ("hud.hks", ui_src),
        ("ch1.hks", ch1_pres),
        ("ch2.hks", ch2_pres_v1),
    ]);
    let mut drv_pres = SessionDriver::start(vfs_pres1, "hdp://fixture.hdp/ch1.hks");
    drv_pres.run_actions([ScriptAction::StopAtBoundary]);
    let save_pres = drv_pres.save_roundtrip();
    let vfs_pres2 = fixture(&[
        ("shared.hks", shared),
        ("hud.hks", ui_src),
        ("ch1.hks", ch1_pres),
        ("ch2.hks", &ch2_pres_v2),
    ]);
    let prep_pres = prepare_story_load(
        &vfs_pres2,
        save_pres,
        &UserSettings::default(),
        None,
        RecoveryMode::Soft,
    )
    .expect("goto(.presentation) local recovery");
    assert_eq!(
        prep_pres.runtime.story().unwrap().export_global("ch2.kept").unwrap(),
        Some(Value::Int(55))
    );
    assert_eq!(
        prep_pres.runtime.story().unwrap().export_global("ch2.hudAlive").unwrap(),
        Some(Value::Bool(false)),
        "HUD must be invalidated across goto(.presentation)"
    );
    assert!(
        prep_pres.scene.pictures.is_empty(),
        "scene must be empty across goto(.presentation)"
    );

    let ch1_sess = r#"
        ui.set(roles.dialogue, @hud.dialogue)
        let s = @shared
        s.sharedBox.count = 99
        story.goto(@ch2, .{ reset: .session, preload: false })
    "#;
    let ch2_sess_v1 = r#"
        let s = @shared
        global let resetCount = s.sharedBox.count
        "Fresh session"
    "#;
    let ch2_sess_v2 = format!("let edit = 2\n{ch2_sess_v1}");
    let vfs_sess1 = fixture(&[
        ("shared.hks", shared),
        ("hud.hks", ui_src),
        ("ch1.hks", ch1_sess),
        ("ch2.hks", ch2_sess_v1),
    ]);
    let mut drv_sess = SessionDriver::start(vfs_sess1, "hdp://fixture.hdp/ch1.hks");
    drv_sess.run_actions([ScriptAction::StopAtBoundary]);
    let save_sess = drv_sess.save_roundtrip();
    let vfs_sess2 = fixture(&[
        ("shared.hks", shared),
        ("hud.hks", ui_src),
        ("ch1.hks", ch1_sess),
        ("ch2.hks", &ch2_sess_v2),
    ]);
    let prep_sess = prepare_story_load(
        &vfs_sess2,
        save_sess,
        &UserSettings::default(),
        None,
        RecoveryMode::Soft,
    )
    .expect("goto(.session) recovery");
    assert_eq!(
        prep_sess.runtime.story().unwrap().export_global("ch2.resetCount").unwrap(),
        Some(Value::Int(1)),
        "goto(.session) must reset globals to fresh defaults"
    );
    assert!(
        prep_sess.runtime.ui_registry.contains_key("dialogue"),
        "goto(.session) must retain project UI roles"
    );
}

#[test]
fn baseline_picture_mutations_and_stopped_bgm_never_resurrect_inherited_presentation() {
    let textures_hson = r#".{ name: "room/bg", image: "room_bg.png" }"#;
    let fog_hson = r#".{ name: "room/fog", image: "room_fog.png" }"#;
    let fg_hson = r#".{ name: "room/fg", image: "room_fg.png" }"#;
    let bgm_hson = r#".{ name: "theme", audio: "theme.ogg" }"#;
    let ch1 = r#"
        scene.picture("background", "room/bg").at(.rel(50, 50))
        scene.picture("foreground", "room/fg").at(.rel(20, 50))
        scene.picture("fog", "room/fog").at(.rel(50, 50))
        bgm("theme")
        story.goto(@ch2, .{ reset: .none, preload: false })
    "#;
    let ch2_v1 = r#"
        scene.hidePicture("fog").time(100ms)
        scene.transformPicture("foreground").at(.rel(80, 40)).time(100ms)
        audio.stop(.bgm).time(100ms)
        "Quiet room"
    "#;
    let ch2_v2 = format!("let unused = 1\n{ch2_v1}");

    let make_vfs = |ch2: &str| {
        fixture(&[
            (
                "settings.hson",
                r#".{ texturesDir: "textures", bgmDir: "audio/bgm" }"#,
            ),
            ("textures/bg.texture.hson", textures_hson),
            ("textures/fog.texture.hson", fog_hson),
            ("textures/fg.texture.hson", fg_hson),
            ("audio/bgm/theme.music.hson", bgm_hson),
            ("ch1.hks", ch1),
            ("ch2.hks", ch2),
        ])
    };
    let mut driver = SessionDriver::start(make_vfs(ch2_v1), "hdp://fixture.hdp/ch1.hks");
    driver.run_actions([ScriptAction::StopAtBoundary]);
    let save = driver.save_roundtrip();

    // Baseline should hold all three resolved pictures and the active BGM.
    let baseline = save.entry_baseline.as_ref().unwrap();
    assert_eq!(baseline.scene.pictures.len(), 3);
    assert_eq!(
        baseline.scene.pictures["background"].path,
        "hdp://fixture.hdp/textures/room_bg.png"
    );
    assert!(baseline.scene.bgm.is_some());

    let prepared = prepare_story_load(
        &make_vfs(&ch2_v2),
        save,
        &UserSettings::default(),
        None,
        RecoveryMode::Soft,
    )
    .expect("baseline-seeded presentation recovery");
    assert_eq!(
        prepared.outcome,
        RecoveryOutcome::Replayed {
            origin: ReplayOrigin::ScriptEntry
        }
    );
    assert!(
        !prepared.scene.pictures.contains_key("fog"),
        "hidden baseline picture must not resurrect"
    );
    assert_eq!(
        prepared.scene.pictures["background"].path,
        "hdp://fixture.hdp/textures/room_bg.png",
        "baseline picture path must NOT be double-resolved"
    );
    assert_eq!(
        prepared.scene.pictures["foreground"].position,
        [80.0, 40.0],
        "transformed baseline picture must reflect updated coordinates"
    );
    assert!(
        prepared.scene.bgm.is_none(),
        "stopped baseline BGM must not resurrect"
    );
    assert!(
        !prepared
            .presentation_effects
            .iter()
            .any(|e| matches!(e, StoryEffect::PlayBgm { .. } | StoryEffect::Picture(_))),
        "folded music and pictures must not also be emitted as residual effects"
    );

    // Also verify clearPictures() removes ALL inherited baseline pictures.
    let ch2_clear_v1 = r#"
        scene.clearPictures()
        "Empty stage"
    "#;
    let ch2_clear_v2 = format!("let unused = 2\n{ch2_clear_v1}");
    let mut drv2 = SessionDriver::start(make_vfs(ch2_clear_v1), "hdp://fixture.hdp/ch1.hks");
    drv2.run_actions([ScriptAction::StopAtBoundary]);
    let save_clear = drv2.save_roundtrip();
    let prep_clear = prepare_story_load(
        &make_vfs(&ch2_clear_v2),
        save_clear,
        &UserSettings::default(),
        None,
        RecoveryMode::Soft,
    )
    .expect("clearPictures recovery");
    assert!(
        prep_clear.scene.pictures.is_empty(),
        "cleared baseline pictures must never reappear"
    );
}

#[test]
fn changed_dialogue_choice_and_ui_result_soft_release_safely_while_strict_rejects() {
    // 1. Changed dialogue line releases at the first independently verified mismatch.
    let dlg_v1 = "\"Line one\"\n\"Line two\"\n\"Line three\"";
    let dlg_v2 = "\"Line one\"\n\"Line two edited\"\n\"Line three\"";
    let mut drv = SessionDriver::start(fixture(&[("main.hks", dlg_v1)]), "hdp://fixture.hdp/main.hks");
    drv.run_actions([
        ScriptAction::Advance,
        ScriptAction::Advance,
        ScriptAction::StopAtBoundary,
    ]);
    let save = drv.save_roundtrip();
    let vfs_v2 = fixture(&[("main.hks", dlg_v2)]);

    assert!(
        prepare_story_load(
            &vfs_v2,
            save.clone(),
            &UserSettings::default(),
            None,
            RecoveryMode::Strict
        )
        .is_err(),
        "Strict mode must reject changed dialogue"
    );
    let prepared = prepare_story_load(
        &vfs_v2,
        save,
        &UserSettings::default(),
        None,
        RecoveryMode::Soft,
    )
    .expect("Soft mode must release at changed dialogue");
    assert_eq!(
        prepared.outcome,
        RecoveryOutcome::Released {
            origin: ReplayOrigin::ScriptEntry,
            reason: DivergenceReason::DialogueChanged,
        }
    );
    assert!(prepared.outcome.user_notice().is_some());
    assert_eq!(
        prepared.scene.dialogue.as_ref().unwrap().text,
        "Line two edited"
    );
    let journal = prepared.runtime.replay.as_ref().unwrap();
    assert_eq!(journal.events.len(), 1, "only Line one advance is retained");
    assert!(journal.destination.is_some());

    // 2. Changed choice presents current options without auto-selecting the old index.
    let choice_ui = r#"
        global fn main() -> UiNode {
            box { text("Pick") }
        }
    "#;
    let choice_v1 = r#"
        ui.set(roles.choice, @choice_ui.main)
        "Before"
        choice {
            prompt("Pick")
            option("Alpha") { "Chose Alpha" }
            option("Beta") { "Chose Beta" }
        }
    "#;
    let choice_v2 = r#"
        ui.set(roles.choice, @choice_ui.main)
        "Before"
        choice {
            prompt("Pick")
            option("Alpha") { "Chose Alpha" }
            option("Gamma") { "Chose Gamma" }
        }
    "#;
    let mut drv_c = SessionDriver::start(
        fixture(&[("main.hks", choice_v1), ("choice_ui.hks", choice_ui)]),
        "hdp://fixture.hdp/main.hks",
    );
    drv_c.run_actions([
        ScriptAction::Advance,
        ScriptAction::Choice(1),
        ScriptAction::StopAtBoundary,
    ]);
    let save_c = drv_c.save_roundtrip();
    let prep_c = prepare_story_load(
        &fixture(&[("main.hks", choice_v2), ("choice_ui.hks", choice_ui)]),
        save_c,
        &UserSettings::default(),
        None,
        RecoveryMode::Soft,
    )
    .expect("Soft mode releases at changed choice");
    assert_eq!(
        prep_c.outcome,
        RecoveryOutcome::Released {
            origin: ReplayOrigin::ScriptEntry,
            reason: DivergenceReason::ChoiceChanged,
        }
    );
    let mut story_c = prep_c.runtime;
    let boundary_event = step_until_boundary(story_c.story_mut().unwrap());
    assert!(
        matches!(boundary_event, StoryRuntimeEvent::Choice { options, .. } if options == ["Alpha", "Gamma"]),
        "current choice options must be presented without applying old selection"
    );
    assert!(!prep_c.scene.input_mode.fast_forward && !prep_c.scene.input_mode.auto);

    // 3. Changed UI result type opens current UI without consuming obsolete response.
    let ui_int = r#"
        @:context(modal: Modal<Unit, Int>)
        global fn main() -> UiNode {
            box { button { text("One") }.onClick { modal.closer.close(1) } }
        }
    "#;
    let ui_str = r#"
        @:context(modal: Modal<Unit, String>)
        global fn main() -> UiNode {
            box { button { text("One") }.onClick { modal.closer.close("one") } }
        }
    "#;
    let story_ui_v1 = r#"
        let result: Int = ui.open(@modal.main, ())
        "Done"
    "#;
    let story_ui_v2 = r#"
        let result: String = ui.open(@modal.main, ())
        "Done"
    "#;
    let mut drv_u = SessionDriver::start(
        fixture(&[("main.hks", story_ui_v1), ("modal.hks", ui_int)]),
        "hdp://fixture.hdp/main.hks",
    );
    drv_u.run_actions([
        ScriptAction::UiResult(StoredValue::Int(7)),
        ScriptAction::StopAtBoundary,
    ]);
    let save_u = drv_u.save_roundtrip();
    let prep_u = prepare_story_load(
        &fixture(&[("main.hks", story_ui_v2), ("modal.hks", ui_str)]),
        save_u,
        &UserSettings::default(),
        None,
        RecoveryMode::Soft,
    )
    .expect("Soft mode releases at changed UI result type");
    assert_eq!(
        prep_u.outcome,
        RecoveryOutcome::Released {
            origin: ReplayOrigin::ScriptEntry,
            reason: DivergenceReason::UiChanged,
        }
    );
    assert!(prep_u.runtime.pending_ui_screen.is_some());
    let mut rt_u = prep_u.runtime;
    assert!(matches!(
        step_until_boundary(rt_u.story_mut().unwrap()),
        StoryRuntimeEvent::OpenUi { .. }
    ));
}

#[test]
fn changed_random_bounds_preserves_seed_and_leaves_live_random_boundary() {
    let v1 = r#"
        "Intro"
        global var roll = randomInt(1, 5)
        "Rolled"
    "#;
    let v2 = r#"
        "Intro"
        global var roll = randomInt(10, 20)
        "Rolled"
    "#;
    let mut drv = SessionDriver::start(fixture(&[("main.hks", v1)]), "hdp://fixture.hdp/main.hks");
    drv.run_actions([ScriptAction::Advance, ScriptAction::StopAtBoundary]);
    let save = drv.save_roundtrip();
    let original_seed = save.replay.as_ref().unwrap().random_seed;

    let mut prepared = prepare_story_load(
        &fixture(&[("main.hks", v2)]),
        save,
        &UserSettings::default(),
        None,
        RecoveryMode::Soft,
    )
    .expect("changed randomInt bounds must release at RandomInt");
    assert_eq!(
        prepared.outcome,
        RecoveryOutcome::Released {
            origin: ReplayOrigin::ScriptEntry,
            reason: DivergenceReason::RandomBoundsChanged,
        }
    );
    let journal = prepared.runtime.replay.as_mut().unwrap();
    assert_eq!(journal.random_seed, original_seed);
    assert_eq!(journal.events.random_count(), 0);
    let event = step_until_boundary(prepared.runtime.story_mut().unwrap());
    assert_eq!(event, StoryRuntimeEvent::RandomInt { min: 10, max: 20 });

    // Live ingress now draws & records a single valid value in [10, 20).
    let fresh = prepared.runtime.replay.as_mut().unwrap().random_int(10, 20);
    assert!((10..20).contains(&fresh));
    prepared
        .runtime
        .story_mut()
        .unwrap()
        .resume(Value::Int(fresh))
        .expect("resume with fresh draw");
    assert!(matches!(
        step_until_boundary(prepared.runtime.story_mut().unwrap()),
        StoryRuntimeEvent::Wait(StoryWait::DialogueAdvance)
    ));
    assert_eq!(
        prepared
            .runtime
            .story()
            .unwrap()
            .export_global("main.roll")
            .unwrap(),
        Some(Value::Int(fresh))
    );
}

#[test]
fn changed_native_signature_and_frozen_composition_rewind_to_previous_safe_boundary() {
    // 1. Native signature divergence rewinds cleanly to the preceding safe dialogue!
    let native_v1 = r#"
        "Safe line"
        let c = clock.countdown().time(5s)
        let rem = c.remaining()
        "After native"
    "#;
    let native_v2 = r#"
        "Safe line"
        let c = clock.countdown().time(10s)
        let el = c.elapsed()
        "After native"
    "#;
    let mut drv = SessionDriver::start(
        fixture(&[("main.hks", native_v1)]),
        "hdp://fixture.hdp/main.hks",
    );
    drv.run_actions([ScriptAction::Advance, ScriptAction::StopAtBoundary]);
    let save = drv.save_roundtrip();

    let mut prepared = prepare_story_load(
        &fixture(&[("main.hks", native_v2)]),
        save,
        &UserSettings::default(),
        None,
        RecoveryMode::Soft,
    )
    .expect("native divergence must rewind to Safe line");
    assert!(
        matches!(
            prepared.outcome,
            RecoveryOutcome::Released {
                origin: ReplayOrigin::ScriptEntry,
                reason: DivergenceReason::NativeDiverged(_),
            }
        ),
        "unexpected outcome: {:?}",
        prepared.outcome
    );
    assert_eq!(prepared.scene.dialogue.as_ref().unwrap().text, "Safe line");
    assert!(matches!(
        step_until_boundary(prepared.runtime.story_mut().unwrap()),
        StoryRuntimeEvent::Wait(StoryWait::DialogueAdvance)
    ));

    // 2. Divergence inside frozen composition NEVER releases inside the capture;
    //    it rewinds to the pre-capture safe boundary!
    let comp_v1 = r#"
        "Before capture"
        scene.captureComposition().await()
        "Inside capture"
        scene.revealComposition().time(100ms).await()
        "After reveal"
    "#;
    let comp_v2 = r#"
        "Before capture"
        scene.captureComposition().await()
        "Inside capture CHANGED"
        scene.revealComposition().time(100ms).await()
        "After reveal"
    "#;
    let mut drv_comp = SessionDriver::start(
        fixture(&[("main.hks", comp_v1)]),
        "hdp://fixture.hdp/main.hks",
    );
    drv_comp.run_actions([
        ScriptAction::Advance,
        ScriptAction::Advance,
        ScriptAction::StopAtBoundary,
    ]);
    let save_comp = drv_comp.save_roundtrip();
    let prep_comp = prepare_story_load(
        &fixture(&[("main.hks", comp_v2)]),
        save_comp,
        &UserSettings::default(),
        None,
        RecoveryMode::Soft,
    )
    .expect("divergence inside capture must rewind before capture");
    assert_eq!(
        prep_comp.outcome,
        RecoveryOutcome::Released {
            origin: ReplayOrigin::ScriptEntry,
            reason: DivergenceReason::FrozenComposition,
        }
    );
    assert_eq!(
        prep_comp.scene.dialogue.as_ref().unwrap().text,
        "Before capture",
        "must never release inside frozen stage composition"
    );
}

#[test]
fn legacy_compressed_dialogue_run_mismatch_rewinds_to_run_start() {
    let v1 = "\"A\"\n\"B\"\n\"C\"\n\"D\"";
    let v2 = "\"A\"\n\"B\"\n\"C_edited\"\n\"D\"";
    let vfs_v1 = fixture(&[("main.hks", v1)]);
    let mut drv = SessionDriver::start(vfs_v1, "hdp://fixture.hdp/main.hks");
    drv.run_actions([
        ScriptAction::Advance,
        ScriptAction::Advance,
        ScriptAction::Advance,
        ScriptAction::StopAtBoundary,
    ]);
    let mut save = drv.save_roundtrip();
    // Simulate a legacy save with no baseline and a compressed 3-line dialogue
    // run (count: 3) covering A, B, C.
    save.entry_baseline = None;
    save.vm_snapshot = None;
    let p_a = ReplayPoint {
        script: "hdp://fixture.hdp/main.hks".into(),
        signature: "dialogue:say:(\"\",\"A\")".into(),
    };
    let p_b = ReplayPoint {
        script: "hdp://fixture.hdp/main.hks".into(),
        signature: "dialogue:say:(\"\",\"B\")".into(),
    };
    let p_c = ReplayPoint {
        script: "hdp://fixture.hdp/main.hks".into(),
        signature: "dialogue:say:(\"\",\"C\")".into(),
    };
    let mut digest = String::new();
    for p in [&p_a, &p_b, &p_c] {
        let enc = hiraku_script::hson::to_vec(p).unwrap();
        let mut h = blake3::Hasher::new();
        h.update(b"hiraku/replay/dialogue/v1\0");
        h.update(digest.as_bytes());
        h.update(&enc);
        digest = h.finalize().to_hex().to_string();
    }
    let journal = save.replay.as_mut().unwrap();
    journal.events =
        ReplayEvents::from_shared(vec![Arc::new(ReplayEvent::Dialogue { count: 3, digest })]);

    let prepared = prepare_story_load(
        &fixture(&[("main.hks", v2)]),
        save,
        &UserSettings::default(),
        None,
        RecoveryMode::Soft,
    )
    .expect("legacy compressed run mismatch must rewind to run start");
    assert_eq!(
        prepared.outcome,
        RecoveryOutcome::Released {
            origin: ReplayOrigin::SessionEntry,
            reason: DivergenceReason::LegacyDialogueRunChanged,
        }
    );
    assert_eq!(
        prepared.scene.dialogue.as_ref().unwrap().text,
        "A",
        "must release at the beginning of the unverified legacy run"
    );
}

#[test]
fn anti_spoiler_history_tail_and_seek_truncation_drop_future_text_and_points() {
    let ch1 = r#"
        story.markScene()
        "Prologue start"
        "I think"
        story.goto(@ch2, .{ reset: .none, preload: false })
    "#;
    // ch2 appends a spoiler to the pre-entry tail via `...:`, then marks
    // a future scene and says future lines.
    let ch2_v1 = r#"
        ...: " the culprit is Alice."
        story.markScene()
        "Future line 1"
        "Future line 2"
    "#;
    // In v2, ch2 changes completely before any future text!
    let ch2_v2 = r#"
        ...: " we should look closer."
        "Revised line"
    "#;

    let mut drv = SessionDriver::start(
        fixture(&[("ch1.hks", ch1), ("ch2.hks", ch2_v1)]),
        "hdp://fixture.hdp/ch1.hks",
    );
    drv.run_actions([
        ScriptAction::Advance, // Prologue start (seek point 1)
        ScriptAction::Advance, // "I think" -> goto ch2 (captures baseline with tail="I think")
        ScriptAction::Advance, // continueLine(" the culprit is Alice.") mutates tail in saved history!
        ScriptAction::Advance, // Future line 1 (seek point 2 — post-entry future!)
        ScriptAction::StopAtBoundary, // Future line 2
    ]);
    let save = drv.save_roundtrip();
    assert!(
        save.dialogue_history
            .iter()
            .any(|e| e.text.contains("culprit is Alice")),
        "original save contains the post-entry spoiler in mutated tail"
    );
    assert!(save.seek_points.len() >= 2);

    let prepared = prepare_story_load(
        &fixture(&[("ch1.hks", ch1), ("ch2.hks", ch2_v2)]),
        save,
        &UserSettings::default(),
        None,
        RecoveryMode::Soft,
    )
    .expect("anti-spoiler recovery");
    assert_eq!(
        prepared.outcome,
        RecoveryOutcome::Released {
            origin: ReplayOrigin::ScriptEntry,
            reason: DivergenceReason::DialogueChanged,
        }
    );
    assert!(prepared.history.reconstructed);
    // ZERO spoilers from v1 anywhere in history or visible scene!
    for entry in &prepared.history.entries {
        assert!(
            !entry.text.contains("culprit is Alice"),
            "spoiler leaked into history entry: {:?}",
            entry.text
        );
        assert!(
            !entry.text.contains("Future line"),
            "future dialogue leaked into history: {:?}",
            entry.text
        );
    }
    assert_eq!(
        prepared.scene.dialogue.as_ref().unwrap().text,
        "I think we should look closer."
    );
    // Only the pre-entry seek point (Prologue start) survives; future seek point is gone!
    assert_eq!(prepared.history.seek_points.len(), 1);
    assert_eq!(prepared.history.seek_cursor.count, 1);
    assert!(!prepared.history.seek_cursor.scene);
    assert!(!prepared.history.seek_cursor.choice);
    assert!(!prepared.history.seek_cursor.origin);
    // Pre-entry record retains its valid checkpoint; modified tail has checkpoint stripped.
    assert!(prepared.history.records[0].checkpoint.is_some());
}

#[test]
fn changed_module_schema_and_corrupt_baseline_fall_back_to_full_replay() {
    let lib_v1 = "global var flag: Int = 1";
    let lib_v2 = "global var flag: String = \"changed\"";
    let ch1_v1 = r#"
        let l = @lib
        l.flag = 2
        "Start"
        story.goto(@ch2, .{ reset: .none, preload: false })
    "#;
    let ch1_v2 = r#"
        let l = @lib
        l.flag = "updated"
        "Start"
        story.goto(@ch2, .{ reset: .none, preload: false })
    "#;
    let ch2 = r#"
        let l = @lib
        let seen = l.flag
        "End"
    "#;
    let mut drv = SessionDriver::start(
        fixture(&[("lib.hks", lib_v1), ("ch1.hks", ch1_v1), ("ch2.hks", ch2)]),
        "hdp://fixture.hdp/ch1.hks",
    );
    drv.run_actions([ScriptAction::Advance, ScriptAction::StopAtBoundary]);
    let save = drv.save_roundtrip();

    // Schema type changed on initialized library -> local import rejected -> falls back to SessionEntry full replay!
    let prepared = prepare_story_load(
        &fixture(&[("lib.hks", lib_v2), ("ch1.hks", ch1_v2), ("ch2.hks", ch2)]),
        save.clone(),
        &UserSettings::default(),
        None,
        RecoveryMode::Soft,
    )
    .expect("schema change must fall back cleanly to full replay");
    assert_eq!(
        prepared.outcome,
        RecoveryOutcome::Replayed {
            origin: ReplayOrigin::SessionEntry
        }
    );

    // Corrupt baseline anchor -> falls back cleanly to full replay without panic!
    let mut corrupt = save;
    corrupt.vm_snapshot = None;
    let mut bad_baseline = (*corrupt.entry_baseline.unwrap()).clone();
    bad_baseline.replay_start.prefix_digest = [0xAA; 32];
    corrupt.entry_baseline = Some(Arc::new(bad_baseline));
    let prep_corrupt = prepare_story_load(
        &fixture(&[("lib.hks", lib_v1), ("ch1.hks", ch1_v1), ("ch2.hks", ch2)]),
        corrupt,
        &UserSettings::default(),
        None,
        RecoveryMode::Soft,
    )
    .expect("corrupt baseline anchor must degrade cleanly to full replay");
    assert_eq!(
        prep_corrupt.outcome,
        RecoveryOutcome::Replayed {
            origin: ReplayOrigin::SessionEntry
        }
    );
}

#[test]
fn local_recovery_widens_program_when_retained_closure_needs_library_outside_closure() {
    let cb_lib = r#"
        global fn makeAdder(base: Int) -> (Int) -> Int {
            { x: Int -> base + x }
        }
    "#;
    let ch1 = r#"
        let cb = @cb_lib
        global var adder = cb.makeAdder(10)
        story.goto(@ch2, .{ reset: .none, preload: false })
    "#;
    // ch2 does NOT import cb_lib directly, so its narrow closure misses cb_lib!
    let ch2_v1 = r#"
        global var y = 1
        "Narrow line"
    "#;
    let ch2_v2 = r#"
        let edited = true
        global var y = 2
        "Narrow line"
    "#;
    let mut drv = SessionDriver::start(
        fixture(&[("cb_lib.hks", cb_lib), ("ch1.hks", ch1), ("ch2.hks", ch2_v1)]),
        "hdp://fixture.hdp/ch1.hks",
    );
    drv.run_actions([ScriptAction::StopAtBoundary]);
    let save = drv.save_roundtrip();

    let prepared = prepare_story_load(
        &fixture(&[("cb_lib.hks", cb_lib), ("ch1.hks", ch1), ("ch2.hks", ch2_v2)]),
        save,
        &UserSettings::default(),
        None,
        RecoveryMode::Soft,
    )
    .expect("local recovery must widen program automatically");
    assert_eq!(
        prepared.outcome,
        RecoveryOutcome::Replayed {
            origin: ReplayOrigin::ScriptEntry
        }
    );
    assert_eq!(
        prepared
            .runtime
            .story()
            .unwrap()
            .export_global("ch2.y")
            .unwrap(),
        Some(Value::Int(2))
    );
}

#[test]
fn fatal_runtime_error_at_entry_with_no_safe_boundary_fails_cleanly() {
    let v1 = "\"Hello\"";
    let v2 = "let crash = 1 / 0\n\"Hello\"";
    let mut drv = SessionDriver::start(fixture(&[("main.hks", v1)]), "hdp://fixture.hdp/main.hks");
    drv.run_actions([ScriptAction::StopAtBoundary]);
    let save = drv.save_roundtrip();

    let err = prepare_story_load(
        &fixture(&[("main.hks", v2)]),
        save,
        &UserSettings::default(),
        None,
        RecoveryMode::Soft,
    )
    .err()
    .expect("fatal error before any usable interaction must fail cleanly");
    assert!(
        err.contains("entry fails before a safe interaction") || err.contains("division by zero"),
        "unexpected error: {err}"
    );
}

#[test]
fn saved_partial_actor_exit_remains_hard_failure_even_in_soft_mode() {
    use crate::{
        script::animation::Easing,
        state::{ActorExitSnapshot, ActorPlacementSnapshot, ActorPoseSnapshot},
    };
    use std::time::Duration;

    let v1 = "\"Line\"";
    let mut drv = SessionDriver::start(fixture(&[("main.hks", v1)]), "hdp://fixture.hdp/main.hks");
    drv.run_actions([ScriptAction::StopAtBoundary]);
    let mut save = drv.save_roundtrip();
    save.vm_snapshot = None;
    save.scene.actor_exits.insert(
        "alice".into(),
        ActorExitSnapshot {
            from_alpha: 1.0,
            duration: Duration::from_secs(1),
            elapsed: Duration::from_millis(250),
            easing: Easing::EaseInQuad,
            placement: ActorPlacementSnapshot {
                current: ActorPoseSnapshot {
                    position: [0.0, 0.0],
                    scale: 1.0,
                    rotation: [0.0, 0.0, 0.0, 1.0],
                },
                trajectory: None,
            },
        },
    );
    let mut rt = ScriptRuntimeState::default();
    let err = start_story_runtime_with_mode(
        &fixture(&[("main.hks", v1)]),
        &mut rt,
        ScriptBootstrap::take_from_save(&mut save).unwrap(),
        &UserSettings::default(),
        RecoveryMode::Soft,
    )
    .expect_err("partial actor exit must fail hard in Soft mode too");
    assert!(err.contains("journal has no elapsed time for the saved actor exit"));
}

#[test]
fn navigation_uses_project_root_relative_resolution_inside_subdirectories() {
    let ch1 = "story.goto(@ch2, .{ reset: .none, preload: false })";
    let ch2 = "\"Inside subdirectory\"";
    let mut drv = SessionDriver::start(
        fixture(&[("chapters/ch1.hks", ch1), ("chapters/ch2.hks", ch2)]),
        "hdp://fixture.hdp/chapters/ch1.hks",
    );
    drv.run_actions([ScriptAction::StopAtBoundary]);
    let mut save = drv.save_roundtrip();
    // Force full replay from chapters/ch1.hks -> chapters/ch2.hks.
    save.vm_snapshot = None;
    save.entry_baseline = None;

    let prepared = prepare_story_load(
        &fixture(&[("chapters/ch1.hks", ch1), ("chapters/ch2.hks", ch2)]),
        save,
        &UserSettings::default(),
        None,
        RecoveryMode::Strict,
    )
    .expect("subdirectory navigation must resolve project-root-relative path in replay");
    assert_eq!(
        prepared.outcome,
        RecoveryOutcome::Replayed {
            origin: ReplayOrigin::SessionEntry
        }
    );
    assert_eq!(
        prepared.scene.dialogue.as_ref().unwrap().text,
        "Inside subdirectory"
    );
}

#[test]
fn full_lifecycle_save_edit_soft_release_rebranch_resave_edit_recover_again() {
    let shared = "global var affinity = 10";
    let choice_ui = r#"
        global fn main() -> UiNode {
            box { text("Pick") }
        }
    "#;
    let ch1 = r#"
        ui.set(roles.choice, @choice_ui.main)
        let s = @shared
        s.affinity = 10
        "Prologue"
        story.goto(@ch2, .{ reset: .none, preload: false })
    "#;
    // Version 1: player picks Left (index 0) and advances to "Left ending".
    let ch2_v1 = r#"
        let s = @shared
        global var route = 0
        "Ch2 start"
        choice {
            prompt("Fork")
            option("Left") { route = 1; s.affinity += 5; "Left path" }
            option("Right") { route = 2; s.affinity += 1; "Right path" }
        }
        "Left ending"
    "#;
    // Version 2: choice options changed -> soft-release at the Fork choice!
    let ch2_v2 = r#"
        let s = @shared
        global var route = 0
        "Ch2 start"
        choice {
            prompt("Fork")
            option("Left (new)") { route = 1; s.affinity += 5; "Left path" }
            option("Right") { route = 2; s.affinity += 20; "Right path" }
        }
        "After fork"
    "#;
    // Version 3: player chose Right in v2 and saved at "After fork"; now v3 edits
    // the script harmlessly (changing bytecode) while keeping the Right path!
    let ch2_v3 = r#"
        let s = @shared
        let patchRevision = 3
        global var route = 0
        "Ch2 start"
        choice {
            prompt("Fork")
            option("Left (new)") { route = 1; s.affinity += 5; "Left path" }
            option("Right") { route = 2; s.affinity += 20; "Right path" }
        }
        "After fork"
    "#;

    // 1. Play v1 and create Save 1.
    let vfs_v1 = fixture(&[
        ("shared.hks", shared),
        ("choice_ui.hks", choice_ui),
        ("ch1.hks", ch1),
        ("ch2.hks", ch2_v1),
    ]);
    let mut drv = SessionDriver::start(vfs_v1, "hdp://fixture.hdp/ch1.hks");
    drv.run_actions([
        ScriptAction::Advance, // Prologue -> goto ch2
        ScriptAction::Advance, // Ch2 start
        ScriptAction::Choice(0), // Pick Left
        ScriptAction::Advance, // Left path
        ScriptAction::StopAtBoundary, // Left ending
    ]);
    let save1 = drv.save_roundtrip();

    // 2. Modify script to v2 -> recover & soft-release at Fork!
    let vfs_v2 = fixture(&[
        ("shared.hks", shared),
        ("choice_ui.hks", choice_ui),
        ("ch1.hks", ch1),
        ("ch2.hks", ch2_v2),
    ]);
    let mut prep2: PreparedLoad = prepare_story_load(
        &vfs_v2,
        save1,
        &UserSettings::default(),
        None,
        RecoveryMode::Soft,
    )
    .expect("recover v1 save on v2 script");
    assert_eq!(
        prep2.outcome,
        RecoveryOutcome::Released {
            origin: ReplayOrigin::ScriptEntry,
            reason: DivergenceReason::ChoiceChanged,
        }
    );
    // Verify no v1 future text leaked into history.
    assert!(
        !prep2
            .history
            .entries
            .iter()
            .any(|e| e.text.contains("Left path") || e.text.contains("Left ending")),
        "discarded Left branch must not appear in history"
    );

    // 3. Player chooses a DIFFERENT branch (Right = index 1) and advances to "After fork", then saves again!
    let story2 = prep2.runtime.story_mut().unwrap();
    let choice_ev = step_until_boundary(story2);
    assert!(matches!(choice_ev, StoryRuntimeEvent::Choice { .. }));
    let choice_pt = prep2
        .runtime
        .replay
        .as_ref()
        .unwrap()
        .destination
        .clone()
        .expect("choice destination");
    prep2
        .runtime
        .replay
        .as_mut()
        .unwrap()
        .input(InputKind::Choice, choice_pt, StoredValue::Int(1));
    prep2
        .runtime
        .story_mut()
        .unwrap()
        .resume(Value::Int(1))
        .expect("select Right branch");

    // Step through "Right path" and advance to "After fork".
    let mut sig = String::new();
    let mut arrived_after_fork = false;
    for _ in 0..200 {
        let Some(ev) = prep2.runtime.story_mut().unwrap().step().unwrap() else {
            continue;
        };
        if let Some(pt) = boundary("hdp://fixture.hdp/ch2.hks", &mut sig, &ev).unwrap() {
            if matches!(ev, StoryRuntimeEvent::Wait(StoryWait::DialogueAdvance)) {
                if pt.signature.contains("Right path") {
                    prep2
                        .runtime
                        .replay
                        .as_mut()
                        .unwrap()
                        .dialogue(&pt)
                        .unwrap();
                    prep2
                        .runtime
                        .story_mut()
                        .unwrap()
                        .resume(Value::Unit)
                        .unwrap();
                } else {
                    prep2.runtime.replay.as_mut().unwrap().destination = Some(pt);
                    arrived_after_fork = true;
                    break;
                }
            }
        }
    }
    assert!(arrived_after_fork);

    // Save 2 immediately on v2 (encoding & decoding through storage!).
    let save2_raw = SaveGameData {
        version: crate::state::CURRENT_SAVE_VERSION,
        resume_script: "hdp://fixture.hdp/ch2.hks".into(),
        scene: prep2.scene.clone(),
        vm_snapshot: Some(prep2.runtime.story().unwrap().snapshot().unwrap()),
        replay: prep2.runtime.replay.clone(),
        entry_baseline: prep2.runtime.entry_baseline.clone(),
        dialogue_history: prep2.history.entries.clone(),
        history_records: prep2.history.records.clone(),
        seek_points: prep2.history.seek_points.clone(),
        seek_cursor: prep2.history.seek_cursor,
        ..Default::default()
    };
    let save2 = decode_save_data(&encode_save_data(&save2_raw)).expect("roundtrip save 2");

    // 4. Exact restore of Save 2 on v2 succeeds with ExactCheckpoint!
    let exact2 = prepare_story_load(
        &vfs_v2,
        save2.clone(),
        &UserSettings::default(),
        None,
        RecoveryMode::Soft,
    )
    .expect("exact restore of save2 on v2");
    assert_eq!(exact2.outcome, RecoveryOutcome::ExactCheckpoint);

    // 5. Modify script AGAIN to v3 -> recover Save 2 using the corrected Right prefix!
    let vfs_v3 = fixture(&[
        ("shared.hks", shared),
        ("choice_ui.hks", choice_ui),
        ("ch1.hks", ch1),
        ("ch2.hks", ch2_v3),
    ]);
    let prep3 = prepare_story_load(
        &vfs_v3,
        save2,
        &UserSettings::default(),
        None,
        RecoveryMode::Soft,
    )
    .expect("recover save2 on v3 using corrected prefix");
    assert_eq!(
        prep3.outcome,
        RecoveryOutcome::Replayed {
            origin: ReplayOrigin::ScriptEntry
        }
    );
    assert_eq!(
        prep3
            .runtime
            .story()
            .unwrap()
            .export_global("ch2.route")
            .unwrap(),
        Some(Value::Int(2)),
        "second recovery must replay the newly chosen Right branch"
    );
    assert_eq!(
        prep3
            .runtime
            .story()
            .unwrap()
            .export_global("shared.affinity")
            .unwrap(),
        Some(Value::Int(30)),
        "affinity must reflect prologue (10) + Right branch (20)"
    );
    assert_eq!(prep3.scene.dialogue.as_ref().unwrap().text, "After fork");
}

#[test]
fn local_recovery_rebuilds_nested_story_call_stack_and_terminal_goto_drops_orphaned_loop() {
    // 1. Nested story.call inside a chapter with entry baseline.
    let ch1 = "story.goto(@ch2, .{ reset: .none, preload: false })";
    let ch2_v1 = "global var marker = 1\nstory.call(@sub)\n\"After sub\"";
    let ch2_v2 = "let edited = 1\nglobal var marker = 2\nstory.call(@sub)\n\"After sub\"";
    let sub = "global var subVal = 99\n\"Inside sub\"";
    let mut drv = SessionDriver::start(
        fixture(&[("ch1.hks", ch1), ("ch2.hks", ch2_v1), ("sub.hks", sub)]),
        "hdp://fixture.hdp/ch1.hks",
    );
    drv.run_actions([ScriptAction::StopAtBoundary]);
    let save = drv.save_roundtrip();
    let prep = prepare_story_load(
        &fixture(&[("ch1.hks", ch1), ("ch2.hks", ch2_v2), ("sub.hks", sub)]),
        save,
        &UserSettings::default(),
        None,
        RecoveryMode::Soft,
    )
    .expect("local recovery inside nested story.call");
    assert_eq!(
        prep.outcome,
        RecoveryOutcome::Replayed {
            origin: ReplayOrigin::ScriptEntry
        }
    );
    assert_eq!(
        prep.runtime.current_script.as_deref(),
        Some("hdp://fixture.hdp/sub.hks")
    );
    assert_eq!(
        prep.runtime.story().unwrap().call_paths(),
        vec!["hdp://fixture.hdp/ch2.hks".to_owned()]
    );
    assert_eq!(
        prep.runtime.story().unwrap().export_global("sub.subVal").unwrap(),
        Some(Value::Int(99))
    );

    // 2. Terminal goto with active story loop leaves no orphaned loop restored!
    let sfx_hson = r#"{ name: "rain", audio: "rain.ogg" }"#;
    let loop_ch1 = r#"
        sfx("rain").channel("env").looped()
        story.goto(@ch2, .{ reset: .none, preload: false })
    "#;
    let loop_ch2_v1 = "\"Dry indoors\"";
    let loop_ch2_v2 = "let edit = 1\n\"Dry indoors\"";
    let mut drv_loop = SessionDriver::start(
        fixture(&[
            ("audio/sfx/rain.sfx.hson", sfx_hson),
            ("ch1.hks", loop_ch1),
            ("ch2.hks", loop_ch2_v1),
        ]),
        "hdp://fixture.hdp/ch1.hks",
    );
    drv_loop.run_actions([ScriptAction::StopAtBoundary]);
    let mut save_loop = drv_loop.save_roundtrip();
    // Force full replay across the terminal goto with active story loop.
    save_loop.vm_snapshot = None;
    save_loop.entry_baseline = None;
    let prep_loop = prepare_story_load(
        &fixture(&[
            ("audio/sfx/rain.sfx.hson", sfx_hson),
            ("ch1.hks", loop_ch1),
            ("ch2.hks", loop_ch2_v2),
        ]),
        save_loop,
        &UserSettings::default(),
        None,
        RecoveryMode::Soft,
    )
    .expect("terminal goto with active loop");
    assert!(
        prep_loop.scene.story_loops.is_empty(),
        "no orphaned story loop may survive a terminal goto"
    );
}

#[test]
fn old_v51_save_without_baseline_and_changed_closure_owner_fall_back_to_full_replay() {
    // 1. Old v51 save with no entry baseline decodes cleanly and retains full replay.
    let v1 = "global var count = 1\n\"Step 1\"\ncount += 2\n\"Step 2\"";
    let v2 = "let edit = 1\nglobal var count = 1\n\"Step 1\"\ncount += 2\n\"Step 2\"";
    let mut drv = SessionDriver::start(fixture(&[("main.hks", v1)]), "hdp://fixture.hdp/main.hks");
    drv.run_actions([ScriptAction::Advance, ScriptAction::StopAtBoundary]);
    let mut legacy = drv.save_roundtrip();
    legacy.entry_baseline = None;
    let legacy = decode_save_data(&encode_save_data(&legacy)).expect("decode v51 without baseline");
    assert!(legacy.entry_baseline.is_none());
    let prep = prepare_story_load(
        &fixture(&[("main.hks", v2)]),
        legacy,
        &UserSettings::default(),
        None,
        RecoveryMode::Soft,
    )
    .expect("old v51 save without baseline must retain full replay");
    assert_eq!(
        prep.outcome,
        RecoveryOutcome::Replayed {
            origin: ReplayOrigin::SessionEntry
        }
    );
    assert_eq!(
        prep.runtime.story().unwrap().export_global("main.count").unwrap(),
        Some(Value::Int(3))
    );

    // 2. Changed retained closure owner rejects unsafe local import and falls back to full replay.
    let cb_v1 = r#"
        global var callback: () -> Int = { 10 }
        global fn makeCb() -> () -> Int { { 10 } }
    "#;
    let cb_v2 = r#"
        global var callback: () -> Int = { 20 }
        global fn makeCb() -> () -> Int { { 20 } }
    "#;
    let ch1 = r#"
        let cb = @cb
        cb.callback = cb.makeCb()
        "Before jump"
        story.goto(@ch2, .{ reset: .none, preload: false })
    "#;
    let ch2 = r#"
        let cb = @cb
        global let out = cb.callback()
        "After jump"
    "#;
    let mut drv_cb = SessionDriver::start(
        fixture(&[("cb.hks", cb_v1), ("ch1.hks", ch1), ("ch2.hks", ch2)]),
        "hdp://fixture.hdp/ch1.hks",
    );
    drv_cb.run_actions([ScriptAction::Advance, ScriptAction::StopAtBoundary]);
    let save_cb = drv_cb.save_roundtrip();
    let prep_cb = prepare_story_load(
        &fixture(&[("cb.hks", cb_v2), ("ch1.hks", ch1), ("ch2.hks", ch2)]),
        save_cb,
        &UserSettings::default(),
        None,
        RecoveryMode::Soft,
    )
    .expect("changed closure owner must reject local import and fall back to full replay");
    assert_eq!(
        prep_cb.outcome,
        RecoveryOutcome::Replayed {
            origin: ReplayOrigin::SessionEntry
        }
    );
    assert_eq!(
        prep_cb.runtime.story().unwrap().export_global("ch2.out").unwrap(),
        Some(Value::Int(20))
    );
}

#[test]
fn legacy_compressed_dialogue_run_rewinds_when_choice_or_random_inserted_mid_run() {
    let choice_ui = r#"
        global fn main() -> UiNode {
            box { text("Pick") }
        }
    "#;
    let v1 = "ui.set(roles.choice, @choice_ui.main)\n\"A\"\n\"B\"\n\"C\"\n\"D\"";
    let v2_choice = r#"
        ui.set(roles.choice, @choice_ui.main)
        "A"
        choice {
            prompt("Inserted")
            option("Yes") { "B" }
            option("No") { "C" }
        }
        "D"
    "#;
    let v2_random = "ui.set(roles.choice, @choice_ui.main)\n\"A\"\nlet r = randomInt(1, 5)\n\"B\"\n\"C\"\n\"D\"";

    let mut drv = SessionDriver::start(
        fixture(&[("main.hks", v1), ("choice_ui.hks", choice_ui)]),
        "hdp://fixture.hdp/main.hks",
    );
    drv.run_actions([
        ScriptAction::Advance,
        ScriptAction::Advance,
        ScriptAction::Advance,
        ScriptAction::StopAtBoundary,
    ]);
    let mut save = drv.save_roundtrip();
    save.entry_baseline = None;
    save.vm_snapshot = None;
    let p_a = ReplayPoint {
        script: "hdp://fixture.hdp/main.hks".into(),
        signature: "dialogue:say:(\"\",\"A\")".into(),
    };
    let p_b = ReplayPoint {
        script: "hdp://fixture.hdp/main.hks".into(),
        signature: "dialogue:say:(\"\",\"B\")".into(),
    };
    let p_c = ReplayPoint {
        script: "hdp://fixture.hdp/main.hks".into(),
        signature: "dialogue:say:(\"\",\"C\")".into(),
    };
    let mut digest = String::new();
    for p in [&p_a, &p_b, &p_c] {
        let enc = hiraku_script::hson::to_vec(p).unwrap();
        let mut h = blake3::Hasher::new();
        h.update(b"hiraku/replay/dialogue/v1\0");
        h.update(digest.as_bytes());
        h.update(&enc);
        digest = h.finalize().to_hex().to_string();
    }
    save.replay.as_mut().unwrap().events =
        ReplayEvents::from_shared(vec![Arc::new(ReplayEvent::Dialogue { count: 3, digest })]);

    for (label, v2) in [("choice", v2_choice), ("random", v2_random)] {
        let prepared = prepare_story_load(
            &fixture(&[("main.hks", v2), ("choice_ui.hks", choice_ui)]),
            save.clone(),
            &UserSettings::default(),
            None,
            RecoveryMode::Soft,
        )
        .unwrap_or_else(|e| panic!("mid-run {label} must rewind cleanly: {e}"));
        assert_eq!(
            prepared.outcome,
            RecoveryOutcome::Released {
                origin: ReplayOrigin::SessionEntry,
                reason: DivergenceReason::LegacyDialogueRunChanged,
            },
            "mid-run {label} must classify as LegacyDialogueRunChanged"
        );
        assert_eq!(
            prepared.scene.dialogue.as_ref().unwrap().text,
            "A",
            "mid-run {label} must rewind to run start `A`, never committing unverified advance"
        );
        assert!(
            prepared.runtime.replay.as_ref().unwrap().events.is_empty(),
            "journal must contain 0 events when rewound to run start"
        );
    }
}

#[test]
fn choice_boundary_without_registered_choice_ui_rewinds_instead_of_committing() {
    let v1 = r#"
        "Safe before choice"
        choice {
            prompt("Pick")
            option("Alpha") { "Alpha" }
            option("Beta") { "Beta" }
        }
    "#;
    let v2 = r#"
        "Safe before choice"
        choice {
            prompt("Pick")
            option("Alpha") { "Alpha" }
            option("Gamma") { "Gamma" }
        }
    "#;
    let mut drv = SessionDriver::start(fixture(&[("main.hks", v1)]), "hdp://fixture.hdp/main.hks");
    drv.run_actions([
        ScriptAction::Advance,
        ScriptAction::Choice(1),
        ScriptAction::StopAtBoundary,
    ]);
    let save = drv.save_roundtrip();
    assert!(!save.ui_registry.contains_key("choice"));

    let prepared = prepare_story_load(
        &fixture(&[("main.hks", v2)]),
        save,
        &UserSettings::default(),
        None,
        RecoveryMode::Soft,
    )
    .expect("missing choice UI must rewind to preceding safe dialogue");
    assert!(matches!(
        prepared.outcome,
        RecoveryOutcome::Released {
            origin: ReplayOrigin::ScriptEntry,
            reason: DivergenceReason::MissingUi(_),
        }
    ));
    assert_eq!(
        prepared.scene.dialogue.as_ref().unwrap().text,
        "Safe before choice",
        "must rewind to safe dialogue instead of committing an unrenderable choice"
    );
}

#[test]
fn early_session_reset_goto_starts_fresh_journal_for_new_session() {
    let ch1 = "\"Prologue\"\nstory.goto(@ch2, .{ reset: .none, preload: false })";
    let ch2_v1 = "\"Chapter 2\"";
    let ch2_v2 = "story.goto(@ch3, .{ reset: .session, preload: false })";
    let ch3 = "\"Fresh chapter 3\"";

    let mut drv = SessionDriver::start(
        fixture(&[("ch1.hks", ch1), ("ch2.hks", ch2_v1), ("ch3.hks", ch3)]),
        "hdp://fixture.hdp/ch1.hks",
    );
    drv.run_actions([ScriptAction::Advance, ScriptAction::StopAtBoundary]);
    let save = drv.save_roundtrip();
    assert_eq!(
        save.replay.as_ref().unwrap().entry_script,
        "hdp://fixture.hdp/ch1.hks"
    );

    let prepared = prepare_story_load(
        &fixture(&[("ch1.hks", ch1), ("ch2.hks", ch2_v2), ("ch3.hks", ch3)]),
        save,
        &UserSettings::default(),
        None,
        RecoveryMode::Soft,
    )
    .expect("early goto(.session) recovery");
    assert_eq!(
        prepared.outcome,
        RecoveryOutcome::Released {
            origin: ReplayOrigin::ScriptEntry,
            reason: DivergenceReason::NavigationChanged,
        }
    );
    let journal = prepared.runtime.replay.as_ref().unwrap();
    assert_eq!(journal.entry_script, "hdp://fixture.hdp/ch3.hks");
    assert!(journal.events.is_empty());
    assert!(journal.complete);
    assert!(prepared.history.entries.is_empty());
}

#[test]
fn history_id_floor_survives_full_pre_entry_eviction_and_mark_scene_consumes_at_intermediate_lines() {
    // 1. Full pre-entry history eviction + release before new dialogue still propagates min_next_id!
    let choice_ui = r#"
        global fn main() -> UiNode {
            box { text("Pick") }
        }
    "#;
    let ch1 = "ui.set(roles.choice, @choice_ui.main)\n\"Old line 1\"\n\"Old line 2\"\nstory.goto(@ch2, .{ reset: .none, preload: false })";
    let ch2_v1 = r#"
        choice {
            prompt("Pick")
            option("A") { "After A" }
            option("B") { "After B" }
        }
    "#;
    let ch2_v2 = r#"
        choice {
            prompt("Pick")
            option("A") { "After A" }
            option("C") { "After C" }
        }
    "#;
    let mut drv = SessionDriver::start(
        fixture(&[
            ("choice_ui.hks", choice_ui),
            ("ch1.hks", ch1),
            ("ch2.hks", ch2_v1),
        ]),
        "hdp://fixture.hdp/ch1.hks",
    );
    drv.run_actions([
        ScriptAction::Advance,
        ScriptAction::Advance,
        ScriptAction::Choice(0),
        ScriptAction::StopAtBoundary,
    ]);
    let mut save = drv.save_roundtrip();
    // Simulate all pre-entry history entries being evicted from the bounded window!
    save.dialogue_history.clear();
    save.history_records.clear();
    let baseline_end = save.entry_baseline.as_ref().unwrap().history.history_end;
    assert_eq!(baseline_end, 2);

    let prepared = prepare_story_load(
        &fixture(&[
            ("choice_ui.hks", choice_ui),
            ("ch1.hks", ch1),
            ("ch2.hks", ch2_v2),
        ]),
        save,
        &UserSettings::default(),
        None,
        RecoveryMode::Soft,
    )
    .expect("recovery with evicted pre-entry history");
    assert_eq!(prepared.history.min_next_id, baseline_end + 1);
    let mut live_history = DialogueHistoryState::default();
    live_history.install_aligned(prepared.history.entries, prepared.history.records);
    live_history.set_next_id_at_least(prepared.history.min_next_id);
    live_history.push(crate::state::DialogueSnapshot {
        speaker: "".into(),
        text: "Post-recovery line".into(),
        ..Default::default()
    });
    assert!(
        live_history.records.last().unwrap().id > baseline_end,
        "post-recovery utterance must never receive an ID <= baseline history_end"
    );

    // 2. Intermediate replayed markScene() is consumed by its own dialogue advance
    //    and does NOT stay armed for a later line!
    let mark_v1 = "story.markScene()\n\"Scene start\"\n\"Second line\"";
    let mark_v2 = "let edit = 1\nstory.markScene()\n\"Scene start\"\n\"Second line\"";
    let mut drv_m = SessionDriver::start(
        fixture(&[("main.hks", mark_v1)]),
        "hdp://fixture.hdp/main.hks",
    );
    drv_m.run_actions([ScriptAction::Advance, ScriptAction::StopAtBoundary]);
    let save_m = drv_m.save_roundtrip();
    let prep_m = prepare_story_load(
        &fixture(&[("main.hks", mark_v2)]),
        save_m,
        &UserSettings::default(),
        None,
        RecoveryMode::Soft,
    )
    .expect("replayed markScene consumption");
    assert!(
        !prep_m.history.seek_cursor.armed && !prep_m.history.seek_cursor.origin_armed,
        "markScene before Line 1 must be consumed at Line 1 and not bleed onto Line 2"
    );
}

#[test]
fn presentation_clears_inherited_actor_clip_motion_and_folds_animate_x_offset() {
    use crate::script::actor_motion::ActorClipMotionState;
    let ch1 = r#"
        scene.picture("card", "room/a").at(.rel(10, 20))
        story.goto(@ch2, .{ reset: .none, preload: false })
    "#;
    let ch2_v1 = r#"
        char("alice").clearMotion()
        scene.animatePictureX("card", [5, 15], 100ms)
        "Settled"
    "#;
    let ch2_v2 = format!("let edit = 1\n{ch2_v1}");
    let mut drv = SessionDriver::start(
        fixture(&[("ch1.hks", ch1), ("ch2.hks", ch2_v1)]),
        "hdp://fixture.hdp/ch1.hks",
    );
    // Seed an inherited looping clip motion in the baseline scene before running ch2.
    drv.run_actions([ScriptAction::StopAtBoundary]);
    let mut save = drv.save_roundtrip();
    let mut baseline = (*save.entry_baseline.unwrap()).clone();
    baseline.scene.actor_clip_motions.insert(
        "alice".into(),
        ActorClipMotionState {
            character_name: "alice".into(),
            motion: Some("idle".into()),
            one_shot: None,
            elapsed: 0.25,
            revision: 1,
            speed: 1.0,
            finished: false,
            animation_id: None,
        },
    );
    save.entry_baseline = Some(Arc::new(baseline));

    let prepared = prepare_story_load(
        &fixture(&[("ch1.hks", ch1), ("ch2.hks", &ch2_v2)]),
        save,
        &UserSettings::default(),
        None,
        RecoveryMode::Soft,
    )
    .expect("clearMotion + AnimateX baseline recovery");
    assert!(
        !prepared.scene.actor_clip_motions.contains_key("alice"),
        "clearMotion() must remove inherited baseline actor_clip_motions"
    );
    let card = prepared.scene.pictures.get("card").expect("card picture");
    assert_eq!(
        card.position,
        [25.0, 20.0],
        "AnimateX must fold its final offset into picture position"
    );
    assert!(card.motion.is_none(), "zero-step AnimateX must clear motion");
}

#[test]
fn malformed_u64_max_history_and_seek_ids_do_not_panic_on_restore_or_next_push() {
    // 1. EntryHistoryAnchor / ScriptEntryBaseline reject u64::MAX watermarks cleanly.
    let bad_history = EntryHistoryAnchor {
        history_end: u64::MAX,
        tail: None,
    };
    assert!(bad_history.validate().is_err());

    // 2. DialogueHistoryState::restore_records / install_aligned renumber u64::MAX without panicking.
    let mut history = DialogueHistoryState::default();
    let entries = vec![crate::state::DialogueSnapshot {
        speaker: "alice".into(),
        text: "crafted".into(),
        ..Default::default()
    }];
    let records = vec![crate::state::HistoryRecord {
        id: u64::MAX,
        checkpoint: None,
        text: Vec::new(),
        speaker: None,
    }];
    history.install_aligned(entries, records);
    history.push(crate::state::DialogueSnapshot {
        speaker: "alice".into(),
        text: "next".into(),
        ..Default::default()
    });
    assert_eq!(history.entries.len(), 2);

    // 3. SeekState::restore_raw renumbers u64::MAX point_id so next settle never panics.
    let cp = Arc::new(SaveGameData {
        seek_cursor: crate::state::SeekCursor {
            count: 1,
            scene: true,
            point_id: u64::MAX,
            ..Default::default()
        },
        ..Default::default()
    });
    let cursor = crate::state::SeekCursor {
        count: 1,
        scene: true,
        point_id: u64::MAX,
        ..Default::default()
    };
    history.seek.restore(vec![cp], cursor);
    history.seek.armed = true;
    let _ = history.seek.settle(ScriptRequestId(99), true, 2);
}

#[test]
fn unchanged_choice_destination_without_choice_ui_rewinds_and_strict_rejects() {
    let choice_ui = r#"
        global fn main() -> UiNode {
            box { text("Pick") }
        }
    "#;
    let v1 = r#"
        ui.set(roles.choice, @choice_ui.main)
        "Before choice"
        choice {
            prompt("Pick")
            option("Alpha") { "Alpha" }
            option("Beta") { "Beta" }
        }
    "#;
    // Choice UI registration removed in v2, while choice destination itself is unchanged!
    let v2 = r#"
        "Before choice"
        choice {
            prompt("Pick")
            option("Alpha") { "Alpha" }
            option("Beta") { "Beta" }
        }
    "#;
    let mut drv = SessionDriver::start(
        fixture(&[("main.hks", v1), ("choice_ui.hks", choice_ui)]),
        "hdp://fixture.hdp/main.hks",
    );
    drv.run_actions([ScriptAction::Advance, ScriptAction::StopAtBoundary]);
    let save = drv.save_roundtrip();

    let vfs_v2 = fixture(&[("main.hks", v2), ("choice_ui.hks", choice_ui)]);
    assert!(
        prepare_story_load(
            &vfs_v2,
            save.clone(),
            &UserSettings::default(),
            None,
            RecoveryMode::Strict
        )
        .is_err(),
        "Strict mode must reject exact choice destination whose choice UI role was removed"
    );
    let prepared = prepare_story_load(
        &vfs_v2,
        save,
        &UserSettings::default(),
        None,
        RecoveryMode::Soft,
    )
    .expect("Soft mode must rewind to Before choice instead of committing unrenderable Choice");
    assert!(matches!(
        prepared.outcome,
        RecoveryOutcome::Released {
            origin: ReplayOrigin::ScriptEntry,
            reason: DivergenceReason::MissingUi(_),
        }
    ));
    assert_eq!(
        prepared.scene.dialogue.as_ref().unwrap().text,
        "Before choice"
    );
}

#[test]
fn exact_load_preserves_baseline_history_id_floor_after_full_eviction() {
    let choice_ui = r#"
        global fn main() -> UiNode {
            box { text("Pick") }
        }
    "#;
    let ch1 = "ui.set(roles.choice, @choice_ui.main)\n\"Old 1\"\n\"Old 2\"\nstory.goto(@ch2, .{ reset: .none, preload: false })";
    let ch2 = r#"
        choice {
            prompt("Pick")
            option("A") { "After A" }
            option("B") { "After B" }
        }
    "#;
    let vfs = fixture(&[
        ("choice_ui.hks", choice_ui),
        ("ch1.hks", ch1),
        ("ch2.hks", ch2),
    ]);
    let mut drv = SessionDriver::start(vfs.clone(), "hdp://fixture.hdp/ch1.hks");
    drv.run_actions([
        ScriptAction::Advance,
        ScriptAction::Advance,
        ScriptAction::StopAtBoundary,
    ]);
    let mut save = drv.save_roundtrip();
    save.dialogue_history.clear();
    save.history_records.clear();
    let baseline_end = save.entry_baseline.as_ref().unwrap().history.history_end;
    assert_eq!(baseline_end, 2);

    let exact = prepare_story_load(&vfs, save, &UserSettings::default(), None, RecoveryMode::Soft)
        .expect("exact load succeeds");
    assert_eq!(exact.outcome, RecoveryOutcome::ExactCheckpoint);
    assert_eq!(
        exact.history.min_next_id,
        baseline_end + 1,
        "exact load must preserve baseline history_end + 1 floor even when saved history window is empty"
    );
}

#[test]
fn recorded_ui_navigation_consumes_settled_mark_scene_markers() {
    let ch1 = "story.markScene()\n\"Line with marker\"\n\"Never reached\"";
    let ch2 = "\"Target after nav\"";
    let vfs = fixture(&[("ch1.hks", ch1), ("ch2.hks", ch2)]);

    let mut journal = ReplayJournal::recording("hdp://fixture.hdp/ch1.hks".into());
    let source_point = ReplayPoint {
        script: "hdp://fixture.hdp/ch1.hks".into(),
        signature: format!(
            "dialogue:say:{}",
            hiraku_script::hson::to_string(&("", "Line with marker")).unwrap()
        ),
    };
    let nav_request = crate::script::navigation::NavigationRequest {
        path: "ch2.hks".into(),
        kind: NavigationKind::Goto,
        reset: NavigationReset::None,
        preload: Some(false),
        origin: Some("hdp://fixture.hdp/ch1.hks".into()),
    };
    journal.input(
        InputKind::Navigation,
        source_point,
        StoredValue::String(hiraku_script::hson::to_string(&nav_request).unwrap()),
    );
    journal.destination = Some(ReplayPoint {
        script: "hdp://fixture.hdp/ch2.hks".into(),
        signature: format!(
            "dialogue:say:{}",
            hiraku_script::hson::to_string(&("", "Target after nav")).unwrap()
        ),
    });
    let save = SaveGameData {
        version: crate::state::CURRENT_SAVE_VERSION,
        resume_script: "hdp://fixture.hdp/ch2.hks".into(),
        replay: Some(journal),
        ..Default::default()
    };

    let prepared = prepare_story_load(&vfs, save, &UserSettings::default(), None, RecoveryMode::Strict)
        .expect("recorded navigation replays cleanly");
    assert_eq!(
        prepared.outcome,
        RecoveryOutcome::Replayed {
            origin: ReplayOrigin::SessionEntry
        }
    );
    assert!(
        !prepared.history.seek_cursor.armed && !prepared.history.seek_cursor.origin_armed,
        "markScene from the pre-navigation line must be consumed before recorded UI navigation"
    );
}

#[test]
fn stop_actor_motion_preserves_inherited_persistent_offset_while_clearing_clip_motion() {
    use crate::script::actor_motion::{ActorClipMotionState, ActorMotion};
    let ch1 = "story.goto(@ch2, .{ reset: .none, preload: false })";
    let ch2_v1 = "char(\"alice\").stopMotion()\n\"Still\"";
    let ch2_v2 = format!("let edit = 1\n{ch2_v1}");

    let mut drv = SessionDriver::start(
        fixture(&[("ch1.hks", ch1), ("ch2.hks", ch2_v1)]),
        "hdp://fixture.hdp/ch1.hks",
    );
    drv.run_actions([ScriptAction::StopAtBoundary]);
    let mut save = drv.save_roundtrip();

    let mut baseline = (*save.entry_baseline.unwrap()).clone();
    let mut inherited_motion = ActorMotion::stationary();
    inherited_motion.offset = [42.0, -18.0];
    baseline
        .scene
        .actor_motions
        .insert("alice".into(), inherited_motion);
    baseline.scene.actor_clip_motions.insert(
        "alice".into(),
        ActorClipMotionState {
            character_name: "alice".into(),
            motion: Some("idle".into()),
            one_shot: None,
            elapsed: 0.5,
            revision: 1,
            speed: 1.0,
            finished: false,
            animation_id: None,
        },
    );
    save.entry_baseline = Some(Arc::new(baseline));

    let prepared = prepare_story_load(
        &fixture(&[("ch1.hks", ch1), ("ch2.hks", &ch2_v2)]),
        save,
        &UserSettings::default(),
        None,
        RecoveryMode::Soft,
    )
    .expect("stopMotion baseline recovery");
    assert!(
        !prepared.scene.actor_clip_motions.contains_key("alice"),
        "stopMotion must clear inherited clip motion"
    );
    let motion = prepared
        .scene
        .actor_motions
        .get("alice")
        .expect("stopMotion must preserve ActorMotion entry with its settled offset");
    assert_eq!(motion.offset, [42.0, -18.0]);
}

#[test]
fn first_choice_without_ui_refuses_entry_restart_on_changed_selection() {
    let original = r#"choice {
        prompt("Pick")
        option("One") { "First" }
        option("Two") { "Second" }
    }"#;
    let mut driver = SessionDriver::start(
        fixture(&[("main.hks", original)]),
        "hdp://fixture.hdp/main.hks",
    );
    driver.run_actions([ScriptAction::Choice(1), ScriptAction::StopAtBoundary]);
    let mut save = driver.save_roundtrip();
    save.vm_snapshot = None;
    let changed = original.replace("Two", "Changed");
    let error = prepare_story_load(
        &fixture(&[("main.hks", &changed)]),
        save,
        &UserSettings::default(),
        None,
        RecoveryMode::Soft,
    )
    .err()
    .expect("missing first choice UI must prevent restart");
    assert!(error.contains("UI role `choice` has no binding"), "{error}");
}

#[test]
fn deleted_inherited_ui_rejects_destination_and_only_rewinds_to_safe_dialogue() {
    let choice = r#"choice {
        prompt("Pick")
        option("One") { "First" }
        option("Two") { "Second" }
    }"#;
    let screen = r#"@:context(modal: Modal<Unit, Unit>) global fn main() -> UiNode { box { text("Screen") }.onBack { modal.closer.close(()) } }"#;
    let settings = UserSettings::default();
    for (role, interaction) in [("choice", choice), ("menu", "ui.openRole(roles.menu, ())")] {
        for component in ["screen::main", "hdp://fixture.hdp/screen.hks"] {
            for prior in [false, true] {
                let script = if prior {
                    format!("\"Safe\"\n{interaction}")
                } else {
                    interaction.to_owned()
                };
                let mut driver = SessionDriver::start(
                    fixture(&[("main.hks", &script), ("screen.hks", screen)]),
                    "hdp://fixture.hdp/main.hks",
                );
                driver.ui_registry.insert(role.into(), component.into());
                driver.capture_baseline();
                if prior {
                    driver.run_actions([ScriptAction::Advance, ScriptAction::StopAtBoundary]);
                } else {
                    driver.run_actions([ScriptAction::StopAtBoundary]);
                }
                let mut save = driver.save_roundtrip();
                save.vm_snapshot = None;
                prepare_story_load(
                    &driver.vfs,
                    save.clone(),
                    &settings,
                    None,
                    RecoveryMode::Strict,
                )
                .expect("the original component must resolve");

                let deleted = fixture(&[("main.hks", &script)]);
                let strict = prepare_story_load(
                    &deleted,
                    save.clone(),
                    &settings,
                    None,
                    RecoveryMode::Strict,
                )
                .err()
                .expect("strict replay must reject deleted UI");
                assert!(strict.contains("is missing"), "{strict}");
                let soft = prepare_story_load(&deleted, save, &settings, None, RecoveryMode::Soft);
                if prior {
                    let prepared = soft.expect("rewind to safe dialogue");
                    assert!(matches!(
                        prepared.outcome,
                        RecoveryOutcome::Released {
                            reason: DivergenceReason::MissingUi(_),
                            ..
                        }
                    ));
                    assert_eq!(prepared.scene.dialogue.as_ref().unwrap().text, "Safe");
                } else {
                    let error = soft.err().expect("cannot restart into a deleted UI");
                    assert!(error.contains("interaction UI unavailable"), "{error}");
                }
            }
        }
    }
}

#[test]
fn renamed_ui_entry_rejects_first_interaction_or_rewinds_to_safe_dialogue() {
    let entry = "hdp://fixture.hdp/main.hks";
    let settings = UserSettings::default();
    for prior in [false, true] {
        let script = if prior {
            "\"Safe\"\nui.openRole(roles.menu, ())"
        } else {
            "ui.openRole(roles.menu, ())"
        };
        let project = |name: &str| {
            let screen = format!(r#"@:context(modal: Modal<Unit, Unit>) global fn {name}() -> UiNode {{ box {{ text("Screen") }}.onBack {{ modal.closer.close(()) }} }}"#);
            fixture(&[("main.hks", script), ("screen.hks", &screen)])
        };
        let mut driver = SessionDriver::start(project("main"), entry);
        driver.ui_registry.insert("menu".into(), "screen::main".into());
        driver.capture_baseline();
        if prior {
            driver.run_actions([ScriptAction::Advance, ScriptAction::StopAtBoundary]);
        } else {
            driver.run_actions([ScriptAction::StopAtBoundary]);
        }
        let mut save = driver.save_roundtrip();
        save.vm_snapshot = None;
        let renamed = project("other_main");
        let strict = prepare_story_load(&renamed, save.clone(), &settings, None, RecoveryMode::Strict)
            .err()
            .expect("strict replay must reject the missing entrypoint");
        assert!(strict.contains("function `main` not found"), "{strict}");

        let soft = prepare_story_load(&renamed, save, &settings, None, RecoveryMode::Soft);
        if prior {
            let prepared = soft.expect("rewind to the previous dialogue");
            assert!(matches!(
                prepared.outcome,
                RecoveryOutcome::Released {
                    reason: DivergenceReason::MissingUi(_),
                    ..
                }
            ));
            assert_eq!(prepared.scene.dialogue.as_ref().unwrap().text, "Safe");
        } else {
            let error = soft.err().expect("no safe boundary to rewind to");
            assert!(error.contains("interaction UI unavailable"), "{error}");
        }
    }
}
