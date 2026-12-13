//! Script-level playthrough: genuine VM, native IO, branch callbacks and navigation,
//! with a deterministic virtual presentation clock and no window/audio device.
mod actors;
mod presentation;

use std::{collections::{BTreeMap, HashMap}, fmt::Display, time::{Duration, Instant}};
use hiraku_script::Value;
use crate::{glossary::TermCatalog, input::policy::InputMode, script::{capabilities::{self, StoryEffect as E, StoryWait},
    navigation::{NavigationKind, NavigationRequest, NavigationReset}, replay::{ReplayJournal, boundary},
    story::{compile_story_program, EffectInstanceId, ResponseDisposition, ScriptRequestId, ScriptResponse, StoryRuntime, StoryRuntimeEvent as Event}},
    state::{DialogueSnapshot, MountedUiOverlay, SaveGameData, SceneSnapshot, StoredValue}, storage::{self, UserSettings},
    texture::TextureCatalog, ui::UiEffect, vfs::HdpVfs};
use super::interaction::Player;
pub(super) use presentation::Catalogs;
use presentation::Pacing;

const FRAME: Duration = Duration::from_millis(16);
const IO_TIMEOUT: Duration = Duration::from_secs(60);

fn msg(error: impl Display) -> String { error.to_string() }

#[derive(Default, Debug)]
struct Counts { events: u64, dialogue: u64, advances: u64, choices: u64, screens: u64, random: u64,
    native_inputs: u64, unrecordable: u64, io_polls: u64, tasks: u64, cancelled: u64, saves: u64,
    presentation: u64, navigation: u64, text_records: u64 }

#[derive(Debug)]
enum Wake { At(Duration), CameraShakeUntil(Duration), Dialogue, Repeating(String), Hiding(Duration),
    Actor { actor: String, channel: actors::Channel, deadline: Option<Duration> } }

#[derive(Default, PartialEq)]
enum Composition {
    #[default]
    Idle,
    Capturing(ScriptRequestId),
    Held,
    Revealing(ScriptRequestId),
}

#[derive(PartialEq)]
enum VoiceVisit { Watching, Armed, Visited }

struct Driver<'a> {
    vfs: &'a HdpVfs, textures: &'a TextureCatalog, terms: &'a TermCatalog, player: &'a mut Player,
    assets: Catalogs, settings: UserSettings, printer_settings: crate::vfs::settings::PrinterSettings, keep_on_advance: bool, scene: SceneSnapshot, overlays: BTreeMap<String, MountedUiOverlay>,
    story: StoryRuntime, journal: ReplayJournal, current: String, title: String, start_at: Option<String>, stop_at: Option<String>,
    request: u64, now: Duration, pending: BTreeMap<ScriptRequestId, Wake>, reply: Option<(ScriptRequestId, ScriptResponse)>,
    composition: Composition,
    actors: actors::Actors,
    choice_model: Option<StoredValue>,
    interrupted: bool,
    history: Option<crate::DialogueHistoryState>,
    voice_visit: VoiceVisit,
    visits: HashMap<(String, String), u32>, interactions: HashMap<(String, Vec<(String, usize)>), u32>,
    counts: Counts, played: bool, bad_end: bool, credits: bool, completed: bool, trace: bool,
}

pub(super) fn run(vfs: &HdpVfs, entry: &str, textures: &TextureCatalog, terms: &TermCatalog, policy: &mut Player) -> Result<Duration, String> {
    let startup = vfs.load_startup_script_path().map_err(msg)?;
    let settings = storage::read_user_settings(vfs.user_preferences().map_err(msg)?).map_err(msg)?;
    let printer_settings = vfs.printer_settings().map_err(msg)?;
    let mut story = StoryRuntime::new(compile_story_program(vfs, &startup)?).map_err(msg)?;
    story.set_canvas_size(crate::script::story::canvas_size_from_vfs(vfs));
    story.set_globals(capabilities::engine_globals(&settings)).map_err(msg)?;
    story.initialize_input_mode(&InputMode::default());
    policy.roles.clear();
    let target = vfs.resolve_path(Some(&startup), entry);
    let start_at = (target != startup).then_some(target);
    let stop_at = std::env::var("HIRAKU_STOP_AT").ok().filter(|s| !s.is_empty()).map(|s| vfs.resolve_path(Some(&startup), &s));
    let seed = std::env::var("HIRAKU_SEED").ok().map(|s| s.parse::<u64>().map_err(msg)).transpose()?.unwrap_or(1);
    let assets = Catalogs::load(vfs, &startup, textures, policy.plan.is_some())?;
    let history = policy.plan.as_ref().is_some_and(|p| p.resume.is_some() || p.voice_history.is_some())
        .then(crate::DialogueHistoryState::default);
    let mut d = Driver {
        vfs, textures, terms, player: policy, assets, settings, printer_settings, keep_on_advance: false, scene: Default::default(),
        overlays: Default::default(), story, journal: ReplayJournal::new(startup.clone(), seed),
        title: vfs.resolve_path(Some(&startup), "system.hks"), current: startup, start_at, stop_at, counts: Default::default(),
        request: 0, now: Duration::ZERO, pending: Default::default(), reply: None, visits: Default::default(), interactions: Default::default(),
        composition: Composition::Idle,
        actors: Default::default(),
        choice_model: None,
        interrupted: false, history, voice_visit: VoiceVisit::Watching,
        played: false, bad_end: false, credits: false, completed: false, trace: std::env::var("HIRAKU_TRACE").is_ok_and(|v| v != "0"),
    };
    eprintln!("PATH kind=start target={} seed={seed}", d.current);
    if let Some(plan) = &mut d.player.plan { plan.navigate(&d.current)?; }
    let ending = loop {
        let result = d.play();
        let end = result.map_err(|why| d.diagnostic(&why))?;
        if end != "interrupt" { break end; }
        let probe = d.player.plan.as_ref().and_then(|p| p.resume.as_ref()).expect("armed resume probe");
        if d.story.suspend_slot() != Some(probe.suspend_slot.as_str()) || d.composition != Composition::Idle {
            return Err(d.diagnostic("no settled, game-registered suspend boundary"));
        }
        let mut runtime = crate::script::story::ScriptRuntimeState::default();
        runtime.start_story(d.story);
        runtime.current_script = Some(d.current.clone());
        runtime.ui_registry.clone_from(&d.player.roles);
        runtime.mounted_ui_overlays.clone_from(&d.overlays);
        let shared = crate::state::SceneSharedState(d.scene);
        let role = if probe.choices.is_empty() { "dialogue" } else { "choice" };
        let path = d.player.roles.get(role).ok_or("missing input role")?.clone();
        let effect = d.player.interrupt(d.vfs, &runtime, &path, &shared, d.history.as_ref().unwrap(),
            d.choice_model.take(), d.textures, d.terms, &d.assets, &mut d.settings)?;
        d.story = runtime.take_story().unwrap();
        d.scene = shared.0;
        d.interrupted = true;
        match effect {
            UiEffect::Navigate(nav) => { if let Some(end) = d.navigate(nav, false)? { break end; } }
            UiEffect::Load { slot } => { d.verify_load(&slot)?; break "restored"; }
            other => return Err(d.diagnostic(&format!("boundary UI did not navigate or load: {other:?}"))),
        }
    };
    if d.stop_at.is_some() && ending != "checkpoint" {
        return Err(d.diagnostic(&format!("reached {ending} before expected navigation to {:?}", d.stop_at)));
    }
    if let Ok(expected) = std::env::var("HIRAKU_EXPECT_END") && expected != ending {
        return Err(d.diagnostic(&format!("expected {expected}, reached {ending}")));
    }
    if let Some(probe) = d.player.plan.as_ref().and_then(|p| p.voice_history.as_ref())
        && d.voice_visit != VoiceVisit::Visited {
        return Err(d.diagnostic(&format!("never visited settled voice {:?} at {}: {:?}", probe.voice, probe.path, probe.line)));
    }
    if let Some(plan) = &d.player.plan { plan.finish(vfs).map_err(|e| d.diagnostic(&e))?; }
    let (live, peak) = crate::runtime_benchmarks::take_heap();
    eprintln!("END kind={ending} path={} scene_ms={} {:?} media=simulated-not-rendered heap_live={live} heap_peak={peak}", d.current, d.now.as_millis(), d.counts);
    Ok(d.now)
}

impl Driver<'_> {
    fn resume_probe(&self) -> Option<&super::plan::Resume> {
        self.player.plan.as_ref()?.resume.as_ref().filter(|p| !self.interrupted && p.path == self.current)
    }

    fn visit_voiced_page(&mut self, id: ScriptRequestId) -> Result<(), String> {
        let probe = self.player.plan.as_ref().and_then(|p| p.voice_history.as_ref()).expect("armed voice visit");
        let history = self.history.as_ref().expect("armed voice history");
        let utterance = history.entries.last().ok_or("voiced page has no recorded history")?;
        let plain = hiraku_text::parse(&utterance.text).map_err(msg)?.text;
        let page = self.scene.dialogue.as_ref().ok_or("voiced page has no dialogue")?;
        if self.current != probe.path || plain != probe.line || utterance.voice != probe.voice || page.voice != probe.voice
            || !page.text.ends_with(&utterance.text) {
            return Err(format!("{}: expected {:?} / {:?} at {}; recorded {:?} / {:?}, page {page:?}",
                self.current, probe.line, probe.voice, probe.path, plain, utterance.voice));
        }
        let mount = self.overlays.get(crate::scene::screen_ui::printer_visibility::DIALOGUE_OVERLAY)
            .ok_or("voiced page has no mounted printer")?;
        if !self.scene.printer_visible || self.player.roles.get("dialogue") != Some(&mount.component) {
            return Err("voiced page is not showing its registered dialogue UI".into());
        }
        let before = page.clone();
        let cursor = self.story.resource_positions();
        self.player.visit_dialogue(self.vfs, &self.story, &mount.component, &self.scene, history,
            self.textures, self.terms, &self.assets, &mut self.settings)?;
        if self.story.pending_request() != Some(id) || self.story.resource_positions() != cursor
            || !matches!(self.pending.get(&id), Some(Wake::Dialogue))
            || !self.scene.dialogue.as_ref().is_some_and(|page| page.speaker == before.speaker
                && page.text == before.text && page.voice == before.voice && page.summary == before.summary) {
            return Err("voice history visit changed the pending dialogue, story cursor, or current page".into());
        }
        self.voice_visit = VoiceVisit::Visited;
        eprintln!("VOICE_HISTORY path={} line={plain:?} cursor={cursor:?} voice={:?} request={id:?}", self.current, before.voice);
        Ok(())
    }

    fn verify_load(&self, slot: &str) -> Result<(), String> {
        let probe = self.player.plan.as_ref().and_then(|p| p.resume.as_ref()).ok_or("unexpected slot load")?;
        if !self.interrupted || slot != probe.slot { return Err(format!("unexpected slot {slot}, wanted {}", probe.slot)); }
        crate::scene::assert_loaded_surface(slot, crate::vfs::VfsResource(self.vfs.clone().into()), self.settings.clone(),
            self.textures.clone(), self.terms.clone(), &probe.path, probe.line.as_deref(), &probe.choices, &probe.toolbar)?;
        eprintln!("RESTORED slot={slot} path={} player_inputs_after_load=0", probe.path);
        Ok(())
    }
    fn diagnostic(&self, why: &str) -> String {
        let positions = self.story.resource_positions();
        format!("{why}\npath={} call_stack={:?} source_byte_positions={positions:?} last_dialogue={:?} mode={:?} clock={:?} countdowns={:?} pending={:?} counts={:?}",
            self.current, self.story.call_paths(), self.scene.dialogue, self.scene.input_mode, self.now, self.story.named_countdowns(), self.pending, self.counts)
    }

    fn play(&mut self) -> Result<&'static str, String> {
        let mut io_start = None;
        let mut computation_slices = 0;
        let mut clock_only = 0;
        let mut local_events = 0u64;
        loop {
            self.story.poll_native_io().map_err(msg)?;
            let mut budget = 10_000;
            self.story.set_screen_effects(self.settings.screen_effects);
            let event = self.story.step_with_budget(&mut budget).map_err(msg)?;
            let (trace, incomplete) = self.story.take_native_trace();
            self.counts.native_inputs += trace.len() as u64;
            self.counts.unrecordable += u64::from(incomplete);
            // Without a graphical history consumer these owned records would accumulate indefinitely.
            self.counts.text_records += self.story.take_text_records().len() as u64;
            if let Some(path) = self.story.narrative_path() && self.current != path {
                eprintln!("PATH kind=return from={} target={path} event={}", self.current, self.counts.events);
                self.current = path.to_owned();
                local_events = 0;
            }
            if self.story.has_pending_native_io() {
                self.counts.io_polls += 1;
                if io_start.get_or_insert_with(Instant::now).elapsed() >= IO_TIMEOUT { return Err("native IO timed out".into()); }
                if event.is_none() { std::thread::sleep(Duration::from_millis(1)); continue; }
            } else { io_start = None; }
            if let Some(event) = event {
                self.counts.events += 1;
                local_events += 1;
                if self.counts.events > 10_000_000 || local_events > 250_000 { return Err("story event loop limit reached".into()); }
                if self.counts.events % 10_000 == 0 {
                    let (live, peak) = crate::runtime_benchmarks::take_heap();
                    eprintln!("PROGRESS path={} events={} dialogue={} screens={} heap_live={live} heap_peak={peak}", self.current, self.counts.events, self.counts.dialogue, self.counts.screens);
                }
                computation_slices = 0;
                clock_only = 0;
                let navigation = self.counts.navigation;
                if let Some(end) = self.event(event)? { return Ok(end); }
                if navigation != self.counts.navigation { local_events = 0; }
                continue;
            }
            if budget == 0 {
                computation_slices += 1;
                if computation_slices > 512 { return Err("VM repeatedly exhausted its instruction allowance without yielding an event".into()); }
                continue;
            }
            // The VM saw the advanced scene clock before any delayed UI/animation response.
            // In particular a countdown can navigate away while a modal is still open.
            if let Some((id, response)) = self.reply.take() {
                self.respond(id, response, ResponseDisposition::BoundaryResumed)?;
                continue;
            }
            let can_advance = self.scene.input_mode.enabled && self.scene.input_mode.permissions.advance;
            let mut next = None::<Duration>;
            let mut ready = None;
            for (&id, wait) in &self.pending {
                match wait {
                    Wake::At(deadline) | Wake::CameraShakeUntil(deadline) | Wake::Hiding(deadline)
                    | Wake::Actor { deadline: Some(deadline), .. } if *deadline > self.now =>
                        next = Some(next.map_or(*deadline, |v| v.min(*deadline))),
                    Wake::At(_) | Wake::CameraShakeUntil(_) | Wake::Hiding(_) | Wake::Actor { deadline: Some(_), .. } => { ready = Some(id); break; }
                    Wake::Dialogue if can_advance => { ready = Some(id); break; }
                    Wake::Dialogue | Wake::Repeating(_) | Wake::Actor { deadline: None, .. } => (),
                }
            }
            if let Some(id) = ready {
                if self.voice_visit == VoiceVisit::Armed && matches!(self.pending.get(&id), Some(Wake::Dialogue))
                    && self.story.pending_request() == Some(id) {
                    self.visit_voiced_page(id)?;
                    let elapsed = self.player.take_scene_elapsed();
                    if !elapsed.is_zero() { self.advance(elapsed); continue; }
                }
                if matches!(self.pending.remove(&id), Some(Wake::Dialogue)) {
                    if let Some((section, index)) = self.scene.reading_identity.as_ref() {
                        crate::storage::profile::reading_progress(section, *index, true).map_err(msg)?;
                    }
                    let kept = std::mem::take(&mut self.keep_on_advance);
                    if self.printer_settings.clear_on_advance && !kept {
                        if let Some(page) = &mut self.scene.dialogue { page.clear(); }
                        self.story.clear_dialogue_buffer();
                    }
                    // Scene time is virtual; disk time isn't. Do not inject the
                    // next player's click faster than accepted progress can persist.
                    // A failed write still fails the walkthrough at its own page.
                    futures_lite::future::block_on(hiraku_storage::wait_for_durability()).map_err(msg)?;
                    self.counts.advances += 1;
                }
                if self.composition == Composition::Capturing(id) { self.composition = Composition::Held; }
                else if self.composition == Composition::Revealing(id) { self.composition = Composition::Idle; }
                let disposition = if self.story.pending_request() == Some(id) { ResponseDisposition::BoundaryResumed } else { ResponseDisposition::TaskCompleted };
                self.respond(id, ScriptResponse::Continue, disposition)?;
                continue;
            }
            if let Some(at) = next {
                self.advance(at - self.now);
                continue;
            }
            // A lone running countdown may still navigate: never invent a click for a locked wait.
            if clock_only < 3600 && self.story.advance_time(Duration::from_secs(1)) {
                self.advance_presentation(Duration::from_secs(1));
                clock_only += 1;
                continue;
            }
            if self.completed && self.pending.is_empty() && !self.story.has_executions() { return Ok("completed"); }
            if !can_advance && self.pending.values().any(|w| matches!(w, Wake::Dialogue)) {
                return Err("dialogue requires advance while player input is disabled".into());
            }
            return Err("no runnable story execution, permitted player action, or finite completion".into());
        }
    }

    fn advance_presentation(&mut self, dt: Duration) {
        self.now += dt;
        self.actors.advance(self.now, &mut self.pending, &mut self.scene);
        if !self.scene.pictures.is_empty() {
            self.scene.pictures.retain(|_, picture| crate::scene::pictures::tick_ready_picture(
                picture, true, false, dt.as_secs_f32(),
            ));
        }
    }
    fn advance(&mut self, dt: Duration) { self.advance_presentation(dt); self.story.advance_time(dt); }
    fn id(&mut self) -> ScriptRequestId { self.request += 1; ScriptRequestId(self.request) }
    fn bind(&mut self) -> Result<ScriptRequestId, String> {
        let id = self.id(); self.story.bind_boundary_request(id).map_err(msg)?; Ok(id)
    }
    fn respond(&mut self, id: ScriptRequestId, response: ScriptResponse, expected: ResponseDisposition) -> Result<(), String> {
        let result = self.story.consume_response(id, &response).map_err(msg)?;
        if result != expected { return Err(format!("request {id:?} expected {expected:?}, got {result:?} for {response:?}")); }
        Ok(())
    }
    fn interaction(&mut self, path: &str) -> Result<(), String> {
        let n = self.interactions.entry((path.to_owned(), self.story.resource_positions())).or_default();
        *n += 1;
        if *n > 128 { return Err(format!("interaction loop: {path} visited {n} times at the same story position")); }
        Ok(())
    }
    fn event(&mut self, event: Event) -> Result<Option<&'static str>, String> {
        match event {
            Event::Completed(_) => { self.completed = true; }
            Event::CancelEffect { request, .. } => {
                self.counts.cancelled += 1;
                if let Some(id) = request {
                    if matches!(self.pending.remove(&id), Some(Wake::Hiding(_))) { self.actors.cancel_hide(id); }
                    if self.composition == Composition::Capturing(id) || self.composition == Composition::Revealing(id) {
                        self.composition = Composition::Idle;
                    }
                }
            }
            Event::Effect(effect) => return self.effect(None, effect),
            Event::TaskEffect { instance, effect, .. } => return self.effect(Some(instance), effect),
            Event::Wait(StoryWait::DialogueAdvance) => {
                let id = self.bind()?;
                self.pending.insert(id, Wake::Dialogue);
                if let Some(probe) = self.resume_probe() && let Some(expected) = &probe.line {
                    let line = &self.scene.dialogue.as_ref().ok_or("interrupted without dialogue")?.text;
                    let actual = hiraku_text::parse(line).map_err(msg)?.text;
                    if &actual != expected { return Err(format!("unexpected interrupted dialogue {actual:?}; wanted {expected:?}")); }
                    return Ok(Some("interrupt"));
                }
                self.advance(FRAME);
            }
            event @ Event::RandomInt { min, max } => {
                self.counts.random += 1;
                self.journal.destination = boundary(&self.current, &mut String::new(), &event)?;
                let draw = self.journal.random_int(min, max);
                self.story.resume(Value::Int(draw)).map_err(msg)?;
            }
            Event::Choice { prompt, options, enabled, parameters } => {
                let target = self.player.roles.get("choice").cloned().ok_or("choice has no registered UI")?;
                self.interaction(&target)?;
                self.counts.choices += 1;
                if let Some(probe) = self.resume_probe() {
                    if probe.choices != options || !enabled.iter().all(|&v| v) { return Err(format!("unexpected interrupted choice: {options:?} / {enabled:?}")); }
                    self.choice_model = Some(StoredValue::Map(BTreeMap::from([
                        ("prompt".into(), StoredValue::String(prompt)),
                        ("options".into(), StoredValue::Array(options.into_iter().map(StoredValue::String).collect())),
                        ("enabled".into(), StoredValue::Array(enabled.into_iter().map(StoredValue::Bool).collect())),
                        ("parameters".into(), StoredValue::Map(parameters.into_iter().enumerate().filter_map(|(i,v)| Some((i.to_string(), v?))).collect())),
                    ])));
                    self.bind()?;
                    return Ok(Some("interrupt"));
                }
                let idx = self.player.render_choice(self.vfs, &self.story, &target, &prompt, &options, &enabled, &parameters, &self.scene, self.textures, self.terms, &self.assets, &mut self.settings)?;
                if enabled.get(idx) != Some(&true) { return Err(format!("unavailable choice {idx}: {options:?}, enabled={enabled:?}")); }
                eprintln!("CHOICE path={} selected={idx} label={:?}", self.current, options[idx]);
                let id = self.bind()?;
                self.reply = Some((id, ScriptResponse::Choice(StoredValue::Int(idx as i64))));
                let elapsed = self.player.take_scene_elapsed(); self.advance(elapsed);
            }
            Event::OpenUi { target, origin, arguments } => {
                let target = target.resolve(&self.player.roles, origin.as_deref())?;
                if self.player.plan.is_none() && self.player.roles.get("title") == Some(&target) {
                    if let Some(start) = self.start_at.take() {
                        // A host-selected chapter, not a title button result. Bootstrap really ran
                        // and registered the project's roles; no profile or chapter flags are seeded.
                        let mut request = NavigationRequest::goto(start).map_err(msg)?;
                        request.reset = NavigationReset::Session;
                        return self.navigate(request, true);
                    }
                    if self.played {
                        return Ok(Some(if self.bad_end { "bad-end-title" } else if self.credits { "credits-title" } else { "story-title" }));
                    }
                }
                self.interaction(&target)?;
                self.counts.screens += 1;
                self.bad_end |= target.ends_with("/bad-end-menu.ui.hks");
                self.credits |= target.contains("/credits-");
                if self.trace { eprintln!("UI path={} target={target}", self.current); }
                let effect = self.player.open(self.vfs, &self.story, &target, &arguments, &self.scene, self.textures, self.terms, &self.assets, &mut self.settings)?;
                let elapsed = self.player.take_scene_elapsed(); self.advance(elapsed);
                match effect {
                    UiEffect::CloseUi { value } | UiEffect::CompleteUi { value } => {
                        let id = self.bind()?;
                        if !self.story.prepare_ui_response(id, &value) { return Err(format!("invalid UI result from {target}: {value:?}")); }
                        self.reply = Some((id, ScriptResponse::UiResult(value)));
                    }
                    UiEffect::Navigate(nav) => return self.navigate(nav, false),
                    UiEffect::Load { slot } => { self.verify_load(&slot)?; return Ok(Some("restored")); }
                    UiEffect::Exit => return Ok(Some("exit")),
                    other => return Err(format!("{target} did not return a story response: {other:?}")),
                }
            }
        }
        Ok(None)
    }

    fn navigate(&mut self, request: NavigationRequest, host_selected: bool) -> Result<Option<&'static str>, String> {
        let target = self.vfs.resolve_path(request.origin.as_deref().or(Some(&self.current)), &request.path);
        let n = self.visits.entry((self.current.clone(), target.clone())).or_default();
        *n += 1;
        if *n > 512 { return Err(format!("navigation loop to {target} ({n} visits from {})", self.current)); }
        let kind = if host_selected { "chapter-start" } else if request.kind == NavigationKind::Call { "call" } else { "goto" };
        if self.trace { eprintln!("PREPARE kind={kind} from={} target={target}", self.current); }
        if request.kind == NavigationKind::Call {
            self.story.enter_call(&target).map_err(|e| format!("call {target}: {e}"))?;
        } else {
            let program = match self.story.program_for_path(&target) {
                Some(program) => program, None => compile_story_program(self.vfs, &target)?,
            };
            let mut next = StoryRuntime::prepare_navigation(program, Some(&self.story), &request, &self.settings);
            let mut stage = None;
            while let Err(e) = &next && e.needs_wider_program() && let Some(wider) = crate::script::project::Widening::next(stage) {
                let program = wider.compile(self.vfs, &target, &self.story.library_paths())?;
                next = StoryRuntime::prepare_navigation(program, Some(&self.story), &request, &self.settings);
                stage = Some(wider);
            }
            let mut next = next.map_err(|e| format!("goto {target}: {e}"))?;
            if request.reset == NavigationReset::Session { next.inherit_reset_identities(&self.story); }
            else { next.adopt_session(&mut self.story, request.reset == NavigationReset::Presentation); }
            self.story.cancel_pending_work().map_err(msg)?;
            if request.reset != NavigationReset::None {
                self.scene = SceneSnapshot::default(); self.overlays.clear();
                next.initialize_input_mode(&self.scene.input_mode);
            } else { next.synchronize_input_mode(&self.scene.input_mode); }
            next.synchronize_ui_roles(&self.player.roles);
            self.story = next;
            self.pending.clear(); self.reply = None; self.completed = false;
            self.composition = Composition::Idle;
            self.actors.restore(&self.scene);
        }
        self.counts.navigation += 1;
        eprintln!("PATH kind={kind} from={} target={target} event={}", self.current, self.counts.events);
        if let Some(plan) = &mut self.player.plan { plan.navigate(&target)?; }
        self.played |= (target.starts_with("scripts/") || target.contains("/scripts/")) && target != self.title;
        self.bad_end |= target.contains("/common-bad/") || target.ends_with("/bad-end-menu.hks");
        self.credits |= target.contains("/credits-");
        self.current = target;
        if !host_selected && request.kind == NavigationKind::Goto && self.stop_at.as_ref() == Some(&self.current) { return Ok(Some("checkpoint")); }
        Ok(None)
    }

    fn effect(&mut self, instance: Option<EffectInstanceId>, effect: E) -> Result<Option<&'static str>, String> {
        if let E::Navigate(request) = effect { return self.navigate(request, false); }
        if matches!(effect, E::Exit) { return Ok(Some("exit")); }
        if let Some(plan) = &mut self.player.plan {
            let music = match &effect { E::PlayBgm { path, .. } => Some(Some(path.as_str())), E::StopBgm { .. } => Some(None), _ => None };
            if let Some(key) = music {
                let origin = instance.and_then(|id| self.story.effect_origin(id)).unwrap_or(&self.current);
                plan.observe_music(origin, key)?;
            }
        }
        let mut pacing = presentation::pacing(&effect);
        for wake in self.pending.values_mut() {
            let replaced = match wake {
                Wake::CameraShakeUntil(_) => matches!(effect, E::ShakeCamera { .. } | E::SetPersistentCameraShake(_)),
                Wake::Repeating(channel) => presentation::replaces(&effect, channel),
                _ => false,
            };
            if replaced { *wake = Wake::At(self.now); }
        }
        let id = if let Some(instance) = instance {
            let id = ScriptRequestId(self.request + 1); self.request += 1;
            self.story.bind_effect_request(id, instance).map_err(msg)?;
            self.counts.tasks += 1; Some(id)
        } else { None };
        let actor_wake = self.actors.command(&effect, id, self.now, &mut self.pending, &mut self.scene);
        let new_line = matches!(effect, E::Say { new_line: true, .. });
        match effect {
            E::SceneTitles(titles) => self.scene.scene_titles = titles.into(),
            E::InputMode(mode) => {
                self.story.acknowledge_input_mode(&mode); self.scene.input_mode = mode;
            }
            E::SetUiRole { role, component } => {
                if let Some(path) = component {
                    let asset_path = if let Some((module, _)) = hiraku_ui::parse_component_ref(&path) {
                        crate::script::navigation::resolve_navigation_path(
                            self.vfs,
                            Some(&self.current),
                            &crate::script::navigation::module_name_to_path(module),
                        )
                    } else {
                        path.as_ref().clone()
                    };
                    self.assets.file(&asset_path)?;
                    self.player.roles.insert(role.as_key().into(), path.as_ref().clone());
                }
                else { self.player.roles.remove(role.as_key()); }
            }
            E::Log(line) => {
                if self.player.plan.as_ref().is_some_and(|p| p.reject_log_prefixes.iter().any(|prefix| line.starts_with(prefix))) {
                    return Err(format!("story reported a rejected diagnostic: {line}"));
                }
                if self.trace { eprintln!("STORY path={} message={line:?}", self.current); }
            }
            E::AdjustSetting { name, delta } => {
                let volume = volume_mut(&mut self.settings, &name)?;
                *volume = (*volume + delta).clamp(0., 1.); storage::write_user_settings(&self.settings).map_err(msg)?;
            }
            E::SaveSlot(slot) => {
                if self.composition != Composition::Idle { return Err("cannot checkpoint a frozen stage; finish the composition reveal first".into()); }
                let id = id.ok_or("unbound slot save")?;
                let checkpoint = self.story.snapshot_after_storage_save(id).map_err(msg)?;
                let data = SaveGameData { resume_script: self.story.entry_path().ok_or("save has no entry")?.into(), vm_snapshot: Some(checkpoint),
                    scene: self.scene.clone(), ui_registry: self.player.roles.clone(), mounted_ui_overlays: self.overlays.clone(), ..Default::default() };
                let receipt = storage::write_save_data_to_root(&storage::save_root_path(), &slot, &data).map_err(msg)?;
                wait_receipt(receipt)?; self.counts.saves += 1;
            }
            E::DeleteSlot(slot) => wait_receipt(storage::delete_save_slot(&slot).map_err(msg)?)?,
            E::LoadSlot(slot) => {
                let mut data = storage::load_save_data(&slot).map_err(msg)?;
                let boot = crate::script::story::ScriptBootstrap::take_from_save(&mut data)?;
                let mut runtime = crate::script::story::ScriptRuntimeState::default();
                crate::script::story::start_story_runtime_with_program(&crate::vfs::VfsResource(self.vfs.clone().into()), &mut runtime, boot, &self.settings, None)?;
                let mut next = runtime.take_story().ok_or("loaded slot has no story")?;
                next.preserve_operation_counter(&self.story); self.story = next;
                self.player.roles = runtime.ui_registry; self.scene = data.scene; self.overlays.clear();
                self.story.synchronize_ui_roles(&self.player.roles); self.story.synchronize_input_mode(&self.scene.input_mode);
                self.reply = None; self.pending.clear(); self.completed = false;
                self.composition = Composition::Idle;
                self.actors.restore(&self.scene);
                self.current = self.story.narrative_path().unwrap_or(&data.resume_script).to_owned();
                eprintln!("PATH kind=load target={} slot={slot}", self.current);
                return Ok(None);
            }
            E::Say { speaker, text, voice, voice_channel, voice_suppressed, summary, reading_site, keep_on_advance, .. } => {
                if !self.player.roles.contains_key("dialogue") { return Err("dialogue has no registered UI".into()); }
                self.keep_on_advance = keep_on_advance;
                let muted = !voice.is_empty() && voice_channel
                    .as_deref()
                    .or_else(|| self.assets.voice_character(&voice))
                    .is_some_and(|ch| self.settings.character_voice_muted(ch));
                let voiced = !voice.is_empty() && !voice_suppressed && !muted;
                if let Some((section, index)) = reading_site {
                    let previously_read = crate::storage::profile::reading_progress(&section, index, false).map_err(msg)?;
                    self.scene.reading = Some(crate::state::ReadingPage { previously_read, voiced });
                    self.scene.reading_identity = Some((section, index));
                } else {
                    self.scene.reading = Some(crate::state::ReadingPage { previously_read: false, voiced });
                    self.scene.reading_identity = None;
                }
                let expected = self.player.plan.as_mut().map(|plan| plan.dialogue(&self.current, &text)).transpose()?.flatten();
                self.counts.dialogue += 1;
                if self.voice_visit == VoiceVisit::Armed {
                    return Err("another utterance replaced the voiced line before its dialogue wait".into());
                }
                if self.voice_visit == VoiceVisit::Watching && !voice.is_empty()
                    && self.player.plan.as_ref().and_then(|p| p.voice_history.as_ref())
                        .is_some_and(|probe| probe.path == self.current && probe.voice == voice) {
                    self.voice_visit = VoiceVisit::Armed;
                }
                let line = DialogueSnapshot { speaker, text, voice, summary };
                if let Some(history) = &mut self.history { history.push(line.clone()); }
                self.scene.dialogue.get_or_insert_with(Default::default).publish(line, new_line);
                crate::script::story::restore_dialogue_mount(&mut self.overlays, &self.player.roles["dialogue"])?;
                self.scene.printer_visible = true;
                if let Some(expected) = expected {
                    let args = [crate::script::ui::UiPayload::from_stored(&StoredValue::Map(BTreeMap::new()))?];
                    self.player.overlay(self.vfs, &self.story, &self.player.roles["dialogue"], &args, &self.scene, self.textures, self.terms, &self.assets, &self.settings, Some(&expected))?;
                }
            }
            E::PresentDialogue { speaker, text, voice, summary, .. } => {
                if !self.player.roles.contains_key("dialogue") { return Err("dialogue has no registered UI".into()); }
                self.keep_on_advance = false;
                let expected = self.player.plan.as_mut().map(|plan| plan.dialogue(&self.current, &text)).transpose()?.flatten();
                self.counts.dialogue += 1;
                let line = DialogueSnapshot { speaker, text, voice, summary };
                if let Some(history) = &mut self.history { history.push(line.clone()); }
                self.scene.dialogue.get_or_insert_with(Default::default).publish(line, false);
                crate::script::story::restore_dialogue_mount(&mut self.overlays, &self.player.roles["dialogue"])?;
                self.scene.printer_visible = true;
                if let Some(expected) = expected {
                    let args = [crate::script::ui::UiPayload::from_stored(&StoredValue::Map(BTreeMap::new()))?];
                    self.player.overlay(self.vfs, &self.story, &self.player.roles["dialogue"], &args, &self.scene, self.textures, self.terms, &self.assets, &self.settings, Some(&expected))?;
                }
            }
            E::ContinueDialogue { text, reading_site, keep_on_advance } => {
                self.keep_on_advance = keep_on_advance;
                if let Some((section, index)) = reading_site {
                    let previously_read = crate::storage::profile::reading_progress(&section, index, false).map_err(msg)?;
                    let voiced = self.scene.reading.is_some_and(|p| p.voiced);
                    self.scene.reading = Some(crate::state::ReadingPage { previously_read, voiced });
                    self.scene.reading_identity = Some((section, index));
                }
                self.counts.dialogue += 1; self.scene.dialogue.get_or_insert_with(Default::default).text.push_str(&text); self.scene.printer_visible = true;
            }
            E::WaitForReveal { page_started: true, .. } => {
                // This driver presents the complete page at Say, without a typewriter.
                let id = id.ok_or("unbound printer reveal operation")?;
                self.respond(id, ScriptResponse::Continue, ResponseDisposition::TaskCompleted)?;
                return Ok(None);
            }
            E::ClearDialogueText => {
                self.keep_on_advance = false;
                if let Some(page) = &mut self.scene.dialogue { page.clear(); }
            }
            E::ShowPrinter => { if !self.player.roles.contains_key("dialogue") { return Err("printer has no registered UI".into()); } self.scene.printer_visible = true; }
            E::HidePrinter { duration, clear } => {
                self.scene.printer_visible = false;
                if clear {
                    self.keep_on_advance = false;
                    if let Some(page) = &mut self.scene.dialogue { page.clear(); }
                }
                if duration.is_none() && !self.printer_settings.hide_duration.is_zero() {
                    pacing = Pacing::Time(self.printer_settings.hide_duration);
                }
            }
            E::Composition(mut transition) => {
                use crate::scene::composition::CompositionCommand;
                let id = id.ok_or("unbound composition operation")?;
                transition.resolve_mask(Some(self.textures))?;
                match transition {
                    CompositionCommand::Capture => {
                        match self.composition {
                            Composition::Idle => (),
                            Composition::Revealing(old) => {
                                if !matches!(self.pending.remove(&old), Some(Wake::At(_))) {
                                    return Err("superseded composition reveal lost its timer".into());
                                }
                                self.respond(old, ScriptResponse::Continue, ResponseDisposition::TaskCompleted)?;
                            }
                            Composition::Capturing(_) | Composition::Held => return Err("composition capture already active".into()),
                        }
                        self.composition = Composition::Capturing(id);
                    }
                    CompositionCommand::Reveal { mask, duration, .. } if self.composition == Composition::Held => {
                        if let Some(path) = mask { self.assets.file(&path)?; }
                        pacing = Pacing::Time(FRAME.saturating_add(duration));
                        self.composition = Composition::Revealing(id);
                    }
                    CompositionCommand::Reveal { .. } => return Err("revealComposition requires an awaited composition capture".into()),
                }
                self.counts.presentation += 1;
            }
            E::Picture(command) => {
                self.assets.picture(self.textures, command, &mut self.scene)?;
                self.counts.presentation += 1;
            }
            E::WaitPictureReady(picture) => {
                // This virtual host has verified the show's catalog and package files.
                // Only the live renderer can prove an upload or successful decode.
                if !self.scene.pictures.contains_key(&picture) {
                    return Err(format!("picture `{picture}` does not exist"));
                }
                self.counts.presentation += 1;
            }
            E::Spatial(command) => {
                self.counts.presentation += 1;
                let origin = instance.and_then(|id| self.story.effect_origin(id)).unwrap_or(&self.current);
                if let Some(duration) = self.assets.stage(self.vfs, origin, &mut self.scene.spatial_stage, command)? {
                    pacing = Pacing::Time(duration);
                }
            }
            E::MountUiOverlay { name, component, arguments, lifetime } => {
                self.assets.file(&component)?;
                let arguments = arguments.iter().map(|v| self.story.encode_ui_payload(v)).collect::<Result<Vec<_>,_>>()?;
                if self.player.plan.is_some() {
                    self.player.overlay(self.vfs, &self.story, &component, &arguments, &self.scene, self.textures, self.terms, &self.assets, &self.settings, None)?;
                }
                if lifetime.is_none() { self.overlays.insert(name, MountedUiOverlay { component: component.as_ref().clone(), arguments }); }
                self.counts.presentation += 1;
            }
            E::UnmountUiOverlay { name, .. } => { self.overlays.remove(&name); self.counts.presentation += 1; }
            other => {
                self.counts.presentation += 1;
                let origin = instance.and_then(|id| self.story.effect_origin(id)).unwrap_or(&self.current);
                self.assets.dispatch(self.vfs, Some(origin), self.textures, other, instance.is_some())?;
            }
        }
        if let Some(id) = id {
            self.pending.insert(id, actor_wake.unwrap_or_else(|| match pacing {
                Pacing::Time(duration) => Wake::At(self.now + duration.max(FRAME)),
                Pacing::CameraShake(duration) => Wake::CameraShakeUntil(self.now + duration.max(FRAME)),
                Pacing::Dialogue => Wake::Dialogue,
                Pacing::Repeating(channel) => Wake::Repeating(channel),
            }));
        }
        Ok(None)
    }
}

#[test]
fn timed_actor_hide_retires_all_lanes_only_when_the_fade_finishes() {
    let elapsed = play_fixture(r#"
        let alice = char("alice")
        alice.at(.left).show().await()
        let placement = alice.at(.right).time(4s)
        let motion = alice.offset(.pos(42, 0)).time(5s)
        let tint = alice.tint(255, 0, 0, 255).time(6s)
        let blur = alice.blur(12).time(7s)
        let fade = alice.hide().time(400ms).easing(.easeOut)
        placement.await()
        motion.await()
        tint.await()
        blur.await()
        delay().time(100ms).await()
        fade.await()
    "#).unwrap();
    assert_eq!(elapsed, FRAME + Duration::from_millis(500));
}

#[test]
fn reshow_supersedes_actor_hide_without_shortening_new_motion() {
    let elapsed = play_fixture(r#"
        let alice = char("alice")
        alice.show().await()
        let fade = alice.hide().time(1s)
        delay().time(100ms).await()
        alice.show().await()
        fade.await()
        let travel = alice.offset(.pos(42, 0)).time(2s)
        travel.await()
        delay().time(50ms).await()
    "#).unwrap();
    assert_eq!(elapsed, FRAME * 2 + Duration::from_millis(2150));
}

#[test]
fn immediate_actor_hide_retires_motion_at_dispatch() {
    let elapsed = play_fixture(r#"
        let alice = char("alice")
        alice.show().await()
        let travel = alice.offset(.pos(42, 0)).time(20s)
        alice.hide().time(0ms)
        travel.await()
        delay().time(100ms).await()
    "#).unwrap();
    assert_eq!(elapsed, FRAME + Duration::from_millis(100));
}

pub(super) fn volume_mut<'a>(settings: &'a mut UserSettings, channel: &str) -> Result<&'a mut f32, String> {
    match channel {
        "bgmVolume" => Ok(&mut settings.bgm_volume),
        "sfxVolume" => Ok(&mut settings.sfx_volume),
        "voiceVolume" => Ok(&mut settings.voice_volume),
        _ => Err(format!("unsupported volume channel {channel}")),
    }
}

pub(super) fn write_ui_save(slot: &str, title: String, runtime: &crate::script::story::ScriptRuntimeState,
    scene: &crate::state::SceneSharedState, history: &crate::DialogueHistoryState) -> Result<(), String> {
    let data = if runtime.story().and_then(|story| story.suspend_slot()) == Some(slot) {
        crate::scene::suspend::capture(runtime, scene, history, &Default::default())
            .map_err(msg)?.ok_or("game has no capturable suspend point")?
    } else {
        crate::script::story::capture_runtime_save_with_history(runtime, scene, history).map_err(msg)?
    };
    let details = storage::SlotDetails::capture(title, &data);
    let mut prepared = storage::prepare_save(&storage::save_root_path(), slot, data, details).map_err(msg)?;
    loop {
        match prepared.publish().map_err(msg)? {
            storage::Publication::Queued(receipt) => return wait_receipt(receipt),
            storage::Publication::Refresh(stale) => prepared = stale.refresh().map_err(msg)?,
        }
    }
}

fn wait_receipt(receipt: hiraku_storage::WriteQueued) -> Result<(), String> {
    let started = Instant::now();
    loop {
        if let Some(result) = receipt.try_result() { return result.map_err(msg); }
        if started.elapsed() >= IO_TIMEOUT { return Err("isolated slot write timed out".into()); }
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn printer_reveal_wait_completes_headlessly_while_advance_is_locked() {
    // Only the reveal continuation can unlock input. Answering the dialogue
    // wait first, or waiting for a renderer to publish progress, would stall.
    let source = r#"
        ui.set(.dialogue, @ui.printer.main)
        "already revealed"
        story.input(.{ enabled: false })
        let cue = seq { printer.waitForReveal(99).await(); story.input(.{ enabled: true }) }
        "short"
        cue.await()
    "#;
    play_fixture(source).unwrap();
}

#[test]
fn capture_supersedes_an_unfinished_reveal_without_waiting_out_its_timer() {
    let elapsed = play_fixture(r#"
        scene.captureComposition().await()
        let outgoing = scene.revealComposition().time(60s)
        delay().time(32ms).await()
        scene.captureComposition().await()
        outgoing.await()
        scene.revealComposition().time(0ms).await()
    "#).unwrap();
    assert_eq!(elapsed, FRAME * 3 + Duration::from_millis(32));
}

#[test]
fn duplicate_composition_capture_still_fails_before_reveal() {
    for first in ["scene.captureComposition()", "scene.captureComposition().await()"] {
        let error = play_fixture(&format!("{first}\nscene.captureComposition().await()")).unwrap_err();
        assert!(error.contains("composition capture already active"), "{error}");
    }
}

fn play_fixture(source: &str) -> Result<Duration, String> {
    let dialogue_printer = "global fn main() -> UiNode { canvas { text(dialogue.text) } }";
    play_package_fixture(source, dialogue_printer, &[], &mut Player::default())
}

#[test]
fn helper_dialogue_belongs_to_its_called_scene_and_rich_dialogue_to_its_returned_caller() {
    let source = r##"
        ui.set(.dialogue, @ui.printer.main)
        story.call(@child)
        sayWithReading("", "#emph[#text(\"Rich\")]", "Rich", "en", null)
    "##;
    let helper = r#"
        global fn plainLine(value: String) { sayWithReading("", richText.literal(value), value, "en", null) }
    "#;
    let printer = r##"
        global fn main() -> UiNode { canvas { text("#strong[" + dialogue.text + "]") } }
    "##;
    let plan = hiraku_script::hson::from_str(r#".{
        clicks: [], choices: [], flags: .{}, checkpoints: [], milestones: [],
        first_text: .{"hdp://printer.hdp/child.hks": "Plain", "hdp://printer.hdp/main.hks": "Rich"}
    }"#).unwrap();
    play_package_fixture(source, printer, &[("child.hks", "let h = @helper\nh.plainLine(\"Plain\")"),
        ("helper.hks", helper)], &mut Player::scripted(plan)).unwrap();
}

fn play_package_fixture(source: &str, printer: &str, helpers: &[(&str, &str)], player: &mut Player) -> Result<Duration, String> {
    let mut builder = hiraku_hdp::PackageBuilder::new();
    builder.add_file("main.hks", source.as_bytes()).unwrap();
    builder.add_file("ui/printer.hks", printer.as_bytes()).unwrap();
    for &(path, source) in helpers { builder.add_file(path, source.as_bytes()).unwrap(); }
    let package = builder.build(Default::default()).unwrap();
    let archive = hiraku_hdp::Archive::from_bytes(std::sync::Arc::<[u8]>::from(package.volumes.into_iter().next().unwrap())).unwrap();
    let store = crate::vfs::HdpArchiveStore::default();
    store.publish(archive.into(), "printer.hdp".into()).unwrap();
    let entry = "hdp://printer.hdp/main.hks";
    let vfs = HdpVfs::new_with_config_and_store(std::path::PathBuf::new(), "hdp://printer.hdp/settings.hson", entry, store);
    run(&vfs, entry, &TextureCatalog::default(), &TermCatalog::default(), player)
}
