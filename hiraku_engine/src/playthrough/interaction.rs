mod controls;
mod route;
mod printer_tests;

use std::{collections::BTreeMap, time::Duration};
use hiraku_script::{ScriptDuration, Value};
use crate::{glossary::TermCatalog, script::{self, story::StoryRuntime, ui::{self, UiContext, UiPayload}}, state::{SceneSnapshot, StoredValue}, texture::TextureCatalog, ui::{UiCallback, UiEffect, UiModels}, vfs::HdpVfs};
use crate::storage::UserSettings;
use controls::{Control, collect};
use route::{Action, Route};
use super::{driver::Catalogs, plan::Plan};

#[derive(Default)]
pub(super) struct Player {
    pub(super) roles: BTreeMap<String, String>,
    pub(super) plan: Option<Plan>,
    route: Route,
    elapsed: Duration,
}

struct Session<'a> {
    vfs: &'a HdpVfs,
    textures: &'a TextureCatalog,
    assets: &'a Catalogs,
    terms: &'a TermCatalog,
    story: &'a StoryRuntime,
    capture: Option<(&'a crate::script::story::ScriptRuntimeState, &'a crate::state::SceneSharedState, &'a crate::DialogueHistoryState)>,
    models: UiModels,
    user_input: bool,
    visiting_dialogue: bool,
    // Shortcut suppression outlives the modal that issued it. Use host time,
    // not scene time (a modal can pause the underlying scene).
    host_time: Duration,
    shortcut_blocks: Vec<(crate::input::shortcut::Chord, Duration)>,
}

/// Every probed screen renders in the player's languages; parse the catalog once per run.
pub(super) fn cached_localization(vfs: &HdpVfs, settings: &UserSettings) -> Result<crate::localization::Localization, String> {
    type Key = (usize, Option<String>, Option<String>);
    thread_local! {
        static CACHE: std::cell::RefCell<Option<(Key, crate::localization::Localization)>> = const { std::cell::RefCell::new(None) };
    }
    let key = (std::ptr::from_ref(vfs) as usize, settings.language.clone(), settings.secondary_language.clone());
    CACHE.with_borrow_mut(|cache| {
        if let Some((cached, localization)) = cache.as_ref() && *cached == key {
            return Ok(localization.clone());
        }
        let localization = crate::localization::Localization::load(vfs, key.1.as_deref(), key.2.as_deref())?;
        *cache = Some((key, localization.clone()));
        Ok(localization)
    })
}

impl<'a> Session<'a> {
    #[allow(clippy::too_many_arguments)]
    fn new(vfs: &'a HdpVfs, story: &'a StoryRuntime, scene: &SceneSnapshot, textures: &'a TextureCatalog, terms: &'a TermCatalog, assets: &'a Catalogs, settings: &UserSettings, probe_history: Option<&crate::DialogueHistoryState>) -> Result<Self, String> {
        let mut models = UiModels::default();
        models.set_localization(cached_localization(vfs, settings)?);
        models.set_voice_characters(assets.voice_characters());
        models.set_preferences(settings);
        let globals = story.export_globals().map_err(|e| e.to_string())?;
        for (name, value) in script::hks_globals_to_stored(&globals).map_err(|e| e.to_string())? { models.set(name, value); }
        let mode = &scene.input_mode;
        models.set("input", mode.model());
        models.set_countdowns(story.named_countdowns());
        models.set_current_music(scene);
        models.set("dialogue", crate::scene::initial_dialogue_model(Some(scene)));
        // This host does not capture seek points. The rows and their IDs come
        // from the same recorder and projection as in the live history UI.
        let localization = models.localization.clone();
        models.set("history", probe_history.map_or_else(|| crate::scene::initial_history_model(Some(scene)), |history| history.ui_model(scene, [false; 4], &localization)));
        Ok(Self { vfs, story, textures, terms, assets, models, capture: None, user_input: mode.enabled && !story.blocks_ui_input(),
            visiting_dialogue: probe_history.is_some(), host_time: Duration::ZERO, shortcut_blocks: Vec::new() })
    }

    fn compose(&self, path: &str, args: &[UiPayload]) -> Result<crate::ui::ScreenSpec, String> {
        let mut context = UiContext::default();
        context.update_models(&self.models);
        ui::evaluate_ui_project_with_args(self.vfs, path, context, self.textures, self.terms, args)
            .map_err(|e| format!("mount {path}: {e}"))
    }
}

impl Player {
    pub(super) fn scripted(plan: Plan) -> Self { Self { plan: Some(plan), ..Default::default() } }
    pub(super) fn take_scene_elapsed(&mut self) -> Duration { std::mem::take(&mut self.elapsed) }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn overlay(&self, vfs: &HdpVfs, story: &StoryRuntime, path: &str, args: &[UiPayload], scene: &crate::state::SceneSnapshot, textures: &TextureCatalog, terms: &TermCatalog, assets: &Catalogs, settings: &UserSettings, expected: Option<&str>) -> Result<(), String> {
        let session = Session::new(vfs, story, scene, textures, terms, assets, settings, None)?;
        let screen = session.compose(path, args)?;
        if let Some(expected) = expected
            && (screen.layout.hidden || !controls::visible_text(&screen.children, expected)) {
            return Err(format!("{path}: displayed dialogue does not contain {expected:?}"));
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn visit_dialogue(&mut self, vfs: &HdpVfs, story: &StoryRuntime, path: &str, scene: &SceneSnapshot, history: &crate::DialogueHistoryState, textures: &TextureCatalog, terms: &TermCatalog, assets: &Catalogs, settings: &mut UserSettings) -> Result<(), String> {
        let probe = self.plan.as_ref().and_then(|p| p.voice_history.as_ref()).ok_or("no voice history probe planned")?;
        let recorded = history.entries.last().ok_or("settled dialogue has no history entry")?;
        if history.records.len() != history.entries.len() || history.records.last().is_none_or(|r| r.id == 0)
            || recorded.voice != probe.voice || hiraku_text::parse(&recorded.text).map_err(|e| e.to_string())?.text != probe.line {
            return Err(format!("{path}: recorder does not contain the expected current line: {recorded:?}"));
        }
        let mut session = Session::new(vfs, story, scene, textures, terms, assets, settings, Some(history))?;
        let args = [UiPayload::from_stored(&StoredValue::Map(BTreeMap::new()))?];
        match self.run_screen(&mut session, settings, path, &args, 0, false, None)? {
            None => Ok(()),
            Some(effect) => Err(format!("{path}: expected to reveal the original dialogue, got {effect:?}")),
        }
    }

    pub(super) fn choice(&mut self, path: &str, prompt: &str, labels: &[String], enabled: &[bool]) -> Result<usize, String> {
        self.route.choice(path, prompt, labels, enabled, &[])
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_choice(&mut self, vfs: &HdpVfs, story: &StoryRuntime, path: &str, prompt: &str, labels: &[String], enabled: &[bool], parameters: &[Option<StoredValue>], scene: &SceneSnapshot, textures: &TextureCatalog, terms: &TermCatalog, assets: &Catalogs, settings: &mut UserSettings) -> Result<usize, String> {
        let source = story.narrative_path().unwrap_or(path);
        let index = if let Some(plan) = &mut self.plan { plan.choice(source, labels, enabled)? }
            else if parameters.is_empty() { self.choice(source, prompt, labels, enabled)? }
            else { self.route.choice(source, prompt, labels, enabled, parameters)? };
        let mut session = Session::new(vfs, story, scene, textures, terms, assets, settings, None)?;
        session.models.set("choice", StoredValue::Map(BTreeMap::from([
            ("parameters".into(), StoredValue::Map(parameters.iter().enumerate().filter_map(|(i, v)| Some((i.to_string(), v.clone()?))).collect())),
            ("enabled".into(), StoredValue::Array(enabled.iter().copied().map(StoredValue::Bool).collect())),
            ("prompt".into(), StoredValue::String(prompt.into())),
            ("options".into(), StoredValue::Array(labels.iter().cloned().map(StoredValue::String).collect())),
        ])));
        let args = [UiPayload::from_stored(&StoredValue::Map(BTreeMap::new()))?];
        let effect = self.modal(&mut session, settings, path, &args, 0, false, Some(index))?;
        let value = match effect { UiEffect::CloseUi { value } | UiEffect::CompleteUi { value } => story.decode_ui_payload(&value)?, other => return Err(format!("choice {path} produced {other:?}")) };
        let Value::Int(actual) = value else { return Err(format!("choice {path} returned {value:?}, expected index")); };
        let actual = usize::try_from(actual).map_err(|_| format!("negative choice index {actual}"))?;
        if enabled.get(actual) != Some(&true) { return Err(format!("choice {path} returned unavailable {actual}")); }
        if self.plan.is_some() && actual != index { return Err(format!("choice {path}: clicked {index}, callback returned {actual}")); }
        Ok(actual)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn open(&mut self, vfs: &HdpVfs, story: &StoryRuntime, path: &str, args: &[UiPayload], scene: &SceneSnapshot, textures: &TextureCatalog, terms: &TermCatalog, assets: &Catalogs, settings: &mut UserSettings) -> Result<UiEffect, String> {
        let mut session = Session::new(vfs, story, scene, textures, terms, assets, settings, None)?;
        self.modal(&mut session, settings, path, args, 0, false, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn interrupt(&mut self, vfs: &HdpVfs, runtime: &crate::script::story::ScriptRuntimeState, path: &str, scene: &crate::state::SceneSharedState, history: &crate::DialogueHistoryState, choice: Option<StoredValue>, textures: &TextureCatalog, terms: &TermCatalog, assets: &Catalogs, settings: &mut UserSettings) -> Result<UiEffect, String> {
        let mut session = Session::new(vfs, runtime.story().ok_or("no interrupted story")?, &scene.0, textures, terms, assets, settings, None)?;
        session.capture = Some((runtime, scene, history));
        if let Some(choice) = choice { session.models.set("choice", choice); }
        let args = [UiPayload::from_stored(&StoredValue::Map(BTreeMap::new()))?];
        self.modal(&mut session, settings, path, &args, 0, false, None)
    }

    fn modal(&mut self, session: &mut Session<'_>, settings: &mut UserSettings, path: &str, args: &[UiPayload], depth: usize, parent_paused: bool, choice: Option<usize>) -> Result<UiEffect, String> {
        self.run_screen(session, settings, path, args, depth, parent_paused, choice)?
            .ok_or_else(|| format!("{path}: modal ended without a UI result"))
    }

    // None stops the test's dispatch loop, not the UI or its story request.
    // Only the retained printer root may stop this way, never a child modal.
    fn run_screen(&mut self, session: &mut Session<'_>, settings: &mut UserSettings, path: &str, args: &[UiPayload], depth: usize, parent_paused: bool, choice: Option<usize>) -> Result<Option<UiEffect>, String> {
        if depth >= 12 { return Err(format!("nested UI limit at {path}")); }
        let mut screen = session.compose(path, args)?;
        let mut local = screen.composition.as_ref().ok_or("UI lost its composition")?.globals.clone();
        let mut input_dependencies = controls::interactive_dependencies(&screen);
        let mut timers = std::mem::take(&mut screen.timers);
        timers.sort_by_key(|(deadline, _)| std::cmp::Reverse(*deadline));
        let mut now = Duration::ZERO;
        let mut hold = false;
        let mut time_only = false;
        let mut advance_sent = false;
        let mut history = Vec::new();
        let mut child_closed = false;
        // A press and release produce separate VM calls with the same proposal.
        // Keep the release callback from the hit widget, not another matching rail.
        let mut slider_release: Option<(UiCallback, f64)> = None;
        let mut site = if self.plan.is_none() { Some(self.route.site(session.vfs, session.story, path, args)?) } else { None };
        for _ in 0..2048 {
            if session.visiting_dialogue && slider_release.is_none() {
                let plan = self.plan.as_ref().expect("dialogue visit requires a plan");
                if depth == 0 && child_closed && plan.clicks.is_empty() {
                    let probe = plan.voice_history.as_ref().expect("dialogue visit requires a probe");
                    if !probe.replays.is_empty() { return Err(format!("{path}: missing voice replays {:?}", probe.replays)); }
                    if screen.layout.hidden || !controls::visible_text(&screen.children, &probe.line) {
                        return Err(format!("{path}: original dialogue not visible after closing history: {:?}", probe.line));
                    }
                    return Ok(None);
                }
                if !session.user_input || plan.clicks.front().is_none_or(|step| step.screen != path) {
                    return Err(format!("{path}: no planned input for active screen; next click {:?}", plan.clicks.front()));
                }
            }
            let mut available = Vec::new();
            if !screen.layout.hidden { collect(&screen.children, session.textures, &mut available); }
            let next_timer = if screen.timers_paused { None } else { timers.last().map(|(t, _)| Duration::from_nanos(t.as_nanos().max(0) as u64)) };
            let mut direct = None;
            let mut callback_args = Vec::new();
            let owned_callback;
            let callback: Option<&UiCallback>;
            if let Some((release, value)) = slider_release.take() {
                owned_callback = release;
                callback = Some(&owned_callback);
                callback_args.push(Value::Number(value));
            } else if next_timer.is_some_and(|deadline| now >= deadline) {
                owned_callback = timers.pop().expect("due timer").1;
                callback = Some(&owned_callback);
            } else if session.user_input && self.plan.as_ref().and_then(|p| p.clicks.front()).is_some_and(|s| s.screen == path && s.target.starts_with("@key:")) {
                let step = self.plan.as_mut().unwrap().clicks.pop_front().unwrap();
                if step.position.is_some() { return Err(format!("{path}: slider position supplied for shortcut {:?}", step.target)); }
                let key = crate::input::shortcut::Chord::parse(&step.target[5..]).ok_or_else(|| format!("unknown chord {}", step.target))?;
                if session.shortcut_blocks.iter().any(|&(chord, until)| chord == key && session.host_time <= until) {
                    return Err(format!("{path}: {} is suppressed by a preceding callback", step.target));
                }
                callback = Some(screen.shortcuts.as_ref().and_then(|bindings| bindings.get(key)).ok_or_else(|| format!("{path}: no binding for {}", step.target))?);
            } else {
                enum Pick<'a> { Action(Action), Slider(&'a crate::ui::InputNode, f64) }
                let pick = if !session.user_input { Pick::Action(Action::Wait) } else if let Some(want) = choice {
                    if self.plan.is_some()
                        && let (Some(StoredValue::Array(options)), Some(StoredValue::Array(enabled))) =
                            (session.models.get("choice.options"), session.models.get("choice.enabled")) {
                        for (i, (label, enabled)) in options.iter().zip(enabled).enumerate() {
                            let button = available.iter().find(|c| matches!(c.value, Some(StoredValue::Int(n)) if usize::try_from(*n) == Ok(i)));
                            let StoredValue::String(label) = label else { return Err("choice label is not text".into()) };
                            if !controls::visible_text(&screen.children, label)
                                || button.is_some() != matches!(enabled, StoredValue::Bool(true))
                                || button.is_some_and(|b| !b.label.split(" / ").any(|word| word == label)) {
                                return Err(format!("{path}: option {i} {label:?} has incorrect enabled state or rendered label"));
                            }
                        }
                    }
                    let target = available.iter().position(|c| matches!(c.value, Some(StoredValue::Int(i)) if usize::try_from(*i) == Ok(want)))
                        .ok_or_else(|| format!("{path}: choice {want} has no enabled button; candidates: {:?}", labels(&available)))?;
                    Pick::Action(Action::Click(target))
                } else if time_only || hold { Pick::Action(Action::Wait) }
                else if let Some(plan) = &mut self.plan {
                    if plan.clicks.front().is_some_and(|step| step.screen == path) {
                        let step = plan.clicks.pop_front().expect("matched input");
                        for image in &step.images {
                            if screen.layout.hidden || !controls::visible_image(&screen.children, session.textures, image) {
                                return Err(format!("{path}: expected visible artwork {image:?}"));
                            }
                        }
                        let matches = |c: &Control<'_>, target: &str| {
                            c.artwork.is_some_and(|art| controls::matches_art(art, session.textures, target))
                                || c.label.split(" / ").any(|word| word == target)
                        };
                        let nodes = if screen.layout.hidden { &[][..] } else { screen.children.as_slice() };
                        let selectable = |target: &str| available.iter().any(|c| matches(c, target))
                            || controls::slider_match(nodes, session.textures, target, 0).0.is_some();
                        for forbidden in &step.unavailable {
                            if selectable(forbidden) { return Err(format!("{path}: {forbidden:?} should not be selectable")); }
                        }
                        for required in &step.available {
                            if !selectable(required) { return Err(format!("{path}: {required:?} should be selectable")); }
                        }
                        if let Some(position) = step.position {
                            let (slider, count) = controls::slider_match(nodes, session.textures, &step.target, step.occurrence.unwrap_or(0));
                            let slider = slider.ok_or_else(|| format!("{path}: slider track {:?} occurrence {} not available ({count} visible enabled matches)", step.target, step.occurrence.unwrap_or(0)))?;
                            if count > 1 && step.occurrence.is_none() { return Err(format!("{path}: ambiguous slider track {:?} ({count} matches)", step.target)); }
                            if slider.on_change.is_none() && slider.on_commit.is_none() { return Err(format!("{path}: slider {:?} has no input callbacks", step.target)); }
                            let value = controls::slider_value(&slider.kind, position).map_err(|e| format!("{path}: {:?}: {e}", step.target))?;
                            eprintln!("SLIDER path={path} target={:?} position={position} value={value}", step.target);
                            history.push(step.target);
                            Pick::Slider(slider, value)
                        } else {
                            let mut hits = available.iter().enumerate().filter(|(_, c)| matches(c, &step.target));
                            let (i, _) = hits.nth(step.occurrence.unwrap_or(0)).ok_or_else(|| format!("{path}: missing {:?}; candidates: {:?}", step.target, labels(&available)))?;
                            if step.occurrence.is_none() && hits.next().is_some() { return Err(format!("{path}: ambiguous target {:?}", step.target)); }
                            eprintln!("CLICK path={path} target={:?}", step.target);
                            Pick::Action(Action::Click(i))
                        }
                    } else if available.is_empty() { Pick::Action(Action::Wait) }
                    else { return Err(format!("{path}: unexpected interactive screen; next click {:?}; candidates: {:?}", plan.clicks.front(), labels(&available))); }
                } else { Pick::Action(self.route.action(site.as_mut().expect("adaptive route"), &available, session.textures)?) };
                match pick {
                    Pick::Slider(slider, value) => {
                        callback_args.push(Value::Number(value));
                        if let Some(change) = &slider.on_change {
                            slider_release = slider.on_commit.clone().map(|release| (release, value));
                            callback = Some(change);
                        } else { callback = slider.on_commit.as_ref(); }
                    }
                    Pick::Action(Action::Click(i)) => {
                        let button = &available[i];
                        if session.visiting_dialogue && (button.click.is_none() || button.value.is_some()) {
                            return Err(format!("{path}: expected an owned click callback, not a direct result or hold: {:?}", button.label));
                        }
                        if history.len() >= 96 { return Err(format!("{path}: input loop; actions: {history:?}, candidates: {:?}", labels(&available))); }
                        history.push(button.label.clone());
                        direct = button.value.map(UiPayload::from_stored).transpose()?;
                        if button.click.is_none() && direct.is_none() && button.press.is_some() {
                            hold = true;
                            callback_args.push(Value::Bool(true));
                            callback = button.press;
                        } else { callback = button.click; }
                    }
                    Pick::Action(Action::Wait) => {
                        if session.visiting_dialogue {
                            return Err(format!("{path}: dialogue visit cannot substitute an advance or back for a planned click"));
                        }
                        // An authored advance is a real alternative to waiting. Only send it once per mount;
                        // if the callback declines, the UI's own timer/update must actually finish.
                        if session.user_input && !advance_sent && !hold && screen.on_advance.is_some() && matches!(session.models.get("input.advance"), Some(StoredValue::Bool(true))) && !site.as_ref().is_some_and(|s| s.force_wait) {
                            advance_sent = true;
                            time_only = true;
                            callback = screen.on_advance.as_ref();
                        } else if !screen.timers_paused && (screen.on_update.is_some() || next_timer.is_some()) {
                            time_only = true;
                            let mut delta = if screen.on_update.is_some() { Duration::from_millis(250) } else { next_timer.unwrap() - now };
                            if let Some(deadline) = next_timer { delta = delta.min(deadline - now); }
                            now += delta;
                            session.host_time += delta;
                            if !parent_paused && !screen.pauses_scene { self.elapsed += delta; }
                            callback_args.push(Value::Duration(ScriptDuration::from_nanos(i64::try_from(delta.as_nanos()).map_err(|_| "UI time overflow")?)));
                            callback = screen.on_update.as_ref();
                        } else if session.user_input && !time_only && screen.on_back.is_some() {
                            time_only = true;
                            callback = screen.on_back.as_ref();
                        } else { return Err(format!("{path}: no progressing input after {history:?}; candidates: {:?}", labels(&available))); }
                    }
                }
            }
            let mut dirty = false;
            let revision = session.models.revision();
            let profile_revision = screen.composition.as_ref().filter(|c| c.observes_service("profile"))
                .map(|_| crate::storage::profile::revision());
            let effects = if let Some(cb) = callback {
                let (effects, state) = ui::evaluate_ui_callback_with_args(cb, &local, &session.models, callback_args).map_err(|e| format!("{path} after {history:?}: {e}"))?;
                for (k, value) in state {
                    if cb.owned_globals.contains(&k) && local.get(&k) != Some(&value) {
                        dirty |= input_dependencies.contains(&k) || !time_only;
                        local.insert(k, value);
                    }
                }
                effects
            } else { Vec::new() };
            let mut terminal = None;
            for effect in effects {
                match effect {
                    UiEffect::CloseUi { .. } | UiEffect::CompleteUi { .. } | UiEffect::Navigate(_) | UiEffect::Exit | UiEffect::Load { .. } => {
                        if terminal.replace(effect).is_some() { return Err(format!("{path}: callback issued multiple terminal effects")); }
                    }
                    UiEffect::OpenUi { target, origin, arguments } => {
                        let nested = target.resolve(&self.roles, origin.as_deref().or(Some(path)))?;
                        if let Some(site) = &mut site { site.observe_confirmation(&nested, &arguments, session.story, session.textures)?; }
                        let result = self.modal(session, settings, &nested, &arguments, depth + 1, parent_paused || screen.pauses_scene, None)?;
                        // Ordinary close reveals the retained parent. Complete unwinds to the story request.
                        if matches!(result, UiEffect::CloseUi { .. }) {
                            child_closed = true;
                        } else if terminal.replace(result).is_some() {
                            return Err(format!("{path}: conflicting nested terminal effects"));
                        }
                    }
                    UiEffect::Save { ref slot } | UiEffect::SaveTitled { ref slot, .. } => {
                        let title = if let UiEffect::SaveTitled { title, .. } = &effect { title.clone() } else { String::new() };
                        let (runtime, scene, history) = session.capture.ok_or("UI save outside a settled playback boundary")?;
                        super::driver::write_ui_save(slot, title, runtime, scene, history)?;
                        dirty = true;
                    }
                    UiEffect::SetPreference(change) => {
                        settings.apply(&change)?;
                        crate::storage::write_user_settings(settings).map_err(|e| e.to_string())?;
                        session.models.set_preferences(settings);
                        if matches!(change, crate::storage::PreferenceChange::Language(_) | crate::storage::PreferenceChange::SecondaryLanguage(_)) {
                            session.models.set_localization(cached_localization(session.vfs, settings)?);
                        }
                    }
                    UiEffect::SetVolume { channel, value } => {
                        *super::driver::volume_mut(settings, &channel)? = value.clamp(0.0, 1.0);
                        crate::storage::write_user_settings(settings).map_err(|e| e.to_string())?;
                        session.models.set_preferences(settings);
                    }
                    UiEffect::PlayVoice { name, .. } => {
                        session.assets.voice(&name)?;
                        if session.visiting_dialogue {
                            let probe = self.plan.as_mut().and_then(|p| p.voice_history.as_mut()).expect("dialogue visit requires a probe");
                            let expected = probe.replays.pop_front();
                            if name != probe.voice || expected.as_deref().and_then(|s| s.split_once(':')) != Some((path, name.as_str())) {
                                return Err(format!("{path}: expected replay {expected:?} for {:?}, got {name:?}", probe.voice));
                            }
                            if screen.layout.hidden || !controls::visible_text(&screen.children, &probe.line) {
                                return Err(format!("{path}: replay {name:?} without visible line {:?}", probe.line));
                            }
                            eprintln!("VOICE_REPLAY path={path} voice={name} line={:?}", probe.line);
                        }
                    }
                    UiEffect::PlayGuide { name } => session.assets.voice(&name)?,
                    UiEffect::SuppressShortcut { name, duration } => {
                        let chord = crate::input::shortcut::Chord::parse(&name).ok_or_else(|| format!("{path}: unknown suppressed shortcut {name:?}"))?;
                        session.shortcut_blocks.retain(|&(key, until)| key != chord && until >= session.host_time);
                        if duration.as_nanos() > 0 {
                            session.shortcut_blocks.push((chord, session.host_time.saturating_add(Duration::from_nanos(duration.as_nanos() as u64))));
                        }
                    }
                    UiEffect::PlaySfx { name, .. } | UiEffect::PlaySfxChannel { name, .. } => {
                        if self.plan.is_some() { session.assets.sfx(&name)?; }
                    }
                    UiEffect::StopSfx { .. } | UiEffect::StopVoice | UiEffect::VoicePaused(_) => {}
                    UiEffect::SetFastForward(false) | UiEffect::SetAutoDialogue(false) => {} // headless playback is manual
                    other => return Err(format!("{path}: refusing unsupported or destructive effect {other:?} after {history:?}")),
                }
            }
            if let Some(result) = terminal.or_else(|| direct.map(|value| UiEffect::CloseUi { value })) {
                if let Some(site) = &site { self.route.finish(site, session.story, &result)?; }
                return Ok(Some(result));
            }
            if profile_revision.is_some_and(|old| old != crate::storage::profile::revision()) {
                session.models.invalidate_service("profile");
            }
            let models_changed = revision != session.models.revision();
            if (dirty || models_changed) && !hold {
                let renderer = screen.composition.as_ref().ok_or("missing retained UI")?;
                let updated;
                let renderer = if models_changed { updated = renderer.with_models(&session.models); &updated } else { renderer.as_ref() };
                screen = renderer.render(&local, session.textures, session.terms).map_err(|e| format!("recompose {path}: {e}"))?;
                input_dependencies = controls::interactive_dependencies(&screen);
                time_only = false;
            }
        }
        Err(format!("{path}: virtual frame limit after {now:?}; candidates/actions: {history:?}"))
    }
}
fn labels<'a>(controls: &'a [Control<'_>]) -> Vec<&'a str> { controls.iter().map(|c| c.label.as_str()).collect() }
