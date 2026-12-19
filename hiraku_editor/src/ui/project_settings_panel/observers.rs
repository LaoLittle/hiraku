use super::persistence::{non_empty_opt, save_settings_to_project, toggle_opt_bool};
use super::state::{
    AutoVoiceCycleChip, CanvasPresetBtn, DebandDitherChip, GamepadModeChip, PreferencesSectionBtn,
    QuickFillCharVoiceChip, RemoveCharVoiceVolBtn, RemoveLangBtn, SetOriginalLangChip,
    SettingsBoolToggle, SettingsFieldInput, SettingsFieldKey, SettingsTabBtn, StartupScriptChip,
    TonemappingModeChip,
};
use super::*;

// ---------------------------------------------------------------------------
// Observers & Event Handlers
// ---------------------------------------------------------------------------

pub(super) fn on_settings_close_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    state.open = false;
    project.show_project_settings = false;
    state.dirty = true;
}

pub(super) fn on_settings_reload_clicked(
    _: On<Activate>,
    project: Res<EditorProject>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    state.load_from_project(&project);
    state.status_message = Some("Reloaded settings.hson from disk".to_string());
    state.status_is_error = false;
}

pub(super) fn on_settings_save_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    save_settings_to_project(&mut state, &mut project);
}

pub(super) fn on_settings_tab_clicked(
    mut press: On<PointerPress>,
    q_tabs: Query<&SettingsTabBtn>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(&SettingsTabBtn(tab)) = q_tabs.get(press.event_target()) {
        if state.active_tab != tab {
            let _ = state.apply_numeric_buffers();
            state.active_tab = tab;
            state.pending_scroll_top = true;
            state.dirty = true;
        }
        press.propagate(false);
    }
}

pub(super) fn on_browse_icon_clicked(
    _: On<Activate>,
    mut file_dialog: MessageWriter<OpenFileDialogRequest>,
) {
    file_dialog.write(OpenFileDialogRequest {
        title: "Import Project Icon (.png, .ico, .icns)".to_string(),
        mode: FileDialogMode::OpenFile,
        initial_dir: None,
        filters: vec![FileDialogFilter::new(
            "Icon Images",
            &["png", "ico", "icns", "webp", "jpg", "jpeg"],
        )],
        purpose: FileDialogPurpose::AssetImportIcon,
    });
}

pub(super) fn on_preferences_section_clicked(
    mut press: On<PointerPress>,
    q_btns: Query<&PreferencesSectionBtn>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(&PreferencesSectionBtn(sec)) = q_btns.get(press.event_target()) {
        if state.section != sec {
            state.section = sec;
            state.dirty = true;
            state.pending_scroll_top = true;
        }
        press.propagate(false);
    }
}

pub(super) fn on_canvas_preset_clicked(
    mut press: On<PointerPress>,
    q_btns: Query<&CanvasPresetBtn>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(&CanvasPresetBtn(preset)) = q_btns.get(press.event_target()) {
        state.canvas_preset = preset;
        if let Some((w, h)) = preset.dimensions() {
            state.doc.canvas_size = Some([w, h]);
            state.canvas_w_text = w.to_string();
            state.canvas_h_text = h.to_string();
        }
        state.dirty = true;
        press.propagate(false);
    }
}

pub(super) fn on_startup_script_chip_clicked(
    mut press: On<PointerPress>,
    q_chips: Query<&StartupScriptChip>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(StartupScriptChip(path)) = q_chips.get(press.event_target()) {
        state.doc.startup = Some(path.clone());
        state.doc.boot_startup = None;
        state.dirty = true;
        press.propagate(false);
    }
}

pub(super) fn on_gamepad_mode_clicked(
    mut press: On<PointerPress>,
    q_chips: Query<&GamepadModeChip>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(&mode) = q_chips.get(press.event_target()) {
        let prev_cfg = state.doc.gamepad_navigation.config_or_default();
        state.doc.gamepad_navigation = match mode {
            GamepadModeChip::Disabled => GamepadNavigationDoc::Disabled,
            GamepadModeChip::EnabledDefault => GamepadNavigationDoc::EnabledDefault,
            GamepadModeChip::Custom => GamepadNavigationDoc::Custom(prev_cfg),
        };
        state.sync_buffers_from_doc();
        state.dirty = true;
        press.propagate(false);
    }
}

pub(super) fn on_bool_toggle_clicked(
    mut press: On<PointerPress>,
    q_toggles: Query<&SettingsBoolToggle>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(&toggle) = q_toggles.get(press.event_target()) else {
        return;
    };
    press.propagate(false);

    match toggle {
        SettingsBoolToggle::KeyboardFocus => {
            state.doc.keyboard_focus = !state.doc.keyboard_focus;
        }
        SettingsBoolToggle::RenderingHdr => {
            state.doc.rendering.hdr = !state.doc.rendering.hdr;
        }
        SettingsBoolToggle::GpNintendoConfirmEast => {
            if let GamepadNavigationDoc::Custom(ref mut cfg) = state.doc.gamepad_navigation {
                cfg.nintendo_confirm_east = !cfg.nintendo_confirm_east;
            }
        }
        SettingsBoolToggle::GpLeftTriggerConfirms => {
            if let GamepadNavigationDoc::Custom(ref mut cfg) = state.doc.gamepad_navigation {
                cfg.left_trigger_confirms = !cfg.left_trigger_confirms;
            }
        }
        SettingsBoolToggle::GpRightTriggerSkips => {
            if let GamepadNavigationDoc::Custom(ref mut cfg) = state.doc.gamepad_navigation {
                cfg.right_trigger_skips = !cfg.right_trigger_skips;
            }
        }
        SettingsBoolToggle::GpCardinalNav => {
            if let GamepadNavigationDoc::Custom(ref mut cfg) = state.doc.gamepad_navigation {
                cfg.cardinal_navigation = !cfg.cardinal_navigation;
            }
        }
        SettingsBoolToggle::PrinterClearOnAdvance => {
            state.doc.printer.clear_on_advance = !state.doc.printer.clear_on_advance;
        }
        SettingsBoolToggle::LocalizationEnabled => {
            if state.doc.localization.is_some() {
                state.doc.localization = None;
            } else {
                state.doc.localization = Some(LocalizationDoc {
                    original: "en".to_string(),
                    languages: vec![LanguageEntryDoc {
                        id: "en".to_string(),
                        name: "English".to_string(),
                        fallback: None,
                    }],
                });
            }
        }
        SettingsBoolToggle::PrefMasterMuted => {
            toggle_opt_bool(&mut state.doc.user_preferences.master_muted, false);
        }
        SettingsBoolToggle::PrefBgmMuted => {
            toggle_opt_bool(&mut state.doc.user_preferences.bgm_muted, false);
        }
        SettingsBoolToggle::PrefVoiceMuted => {
            toggle_opt_bool(&mut state.doc.user_preferences.voice_muted, false);
        }
        SettingsBoolToggle::PrefSfxMuted => {
            toggle_opt_bool(&mut state.doc.user_preferences.sfx_muted, false);
        }
        SettingsBoolToggle::PrefMovieMuted => {
            toggle_opt_bool(&mut state.doc.user_preferences.movie_muted, false);
        }
        SettingsBoolToggle::PrefGuideMuted => {
            toggle_opt_bool(&mut state.doc.user_preferences.guide_muted, false);
        }
        SettingsBoolToggle::PrefDuckBgm => {
            toggle_opt_bool(&mut state.doc.user_preferences.duck_bgm, false);
        }
        SettingsBoolToggle::PrefSyncVoiceSpeed => {
            toggle_opt_bool(&mut state.doc.user_preferences.sync_voice_speed, false);
        }
        SettingsBoolToggle::PrefCutVoiceOnAdvance => {
            toggle_opt_bool(&mut state.doc.user_preferences.cut_voice_on_advance, false);
        }
        SettingsBoolToggle::PrefScreenEffects => {
            toggle_opt_bool(&mut state.doc.user_preferences.screen_effects, true);
        }
        SettingsBoolToggle::PrefFullscreen => {
            toggle_opt_bool(&mut state.doc.user_preferences.fullscreen, false);
        }
        SettingsBoolToggle::PrefHighlightRead => {
            toggle_opt_bool(
                &mut state.doc.user_preferences.reading.highlight_read,
                false,
            );
        }
        SettingsBoolToggle::PrefSkipUnread => {
            toggle_opt_bool(&mut state.doc.user_preferences.reading.skip_unread, false);
        }
        SettingsBoolToggle::PrefSkipAfterChoice => {
            toggle_opt_bool(
                &mut state.doc.user_preferences.reading.skip_after_choice,
                false,
            );
        }
        SettingsBoolToggle::PrefAutoAfterChoice => {
            toggle_opt_bool(
                &mut state.doc.user_preferences.reading.auto_after_choice,
                true,
            );
        }
    }
    state.dirty = true;
}

pub(super) fn on_tonemapping_chip_clicked(
    mut press: On<PointerPress>,
    q_chips: Query<&TonemappingModeChip>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(&TonemappingModeChip(mode)) = q_chips.get(press.event_target()) {
        state.doc.rendering.tonemapping = mode;
        state.dirty = true;
        press.propagate(false);
    }
}

pub(super) fn on_deband_dither_chip_clicked(
    mut press: On<PointerPress>,
    q_chips: Query<&DebandDitherChip>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(&DebandDitherChip(value)) = q_chips.get(press.event_target()) {
        state.doc.rendering.deband_dither = value;
        state.dirty = true;
        press.propagate(false);
    }
}

pub(super) fn on_set_original_lang_clicked(
    mut press: On<PointerPress>,
    q_chips: Query<&SetOriginalLangChip>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(SetOriginalLangChip(id)) = q_chips.get(press.event_target())
        && let Some(ref mut loc) = state.doc.localization
    {
        loc.original = id.clone();
        state.dirty = true;
        press.propagate(false);
    }
}

pub(super) fn on_remove_lang_clicked(
    activate: On<Activate>,
    q_btns: Query<&RemoveLangBtn>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    if let Ok(&RemoveLangBtn(idx)) = q_btns.get(activate.event_target())
        && let Some(ref mut loc) = state.doc.localization
        && idx < loc.languages.len()
    {
        loc.languages.remove(idx);
        state.dirty = true;
    }
}

pub(super) fn on_add_lang_clicked(_: On<Activate>, mut state: ResMut<ProjectSettingsPanelState>) {
    let id = state.new_lang_id.trim().to_string();
    let name = state.new_lang_name.trim().to_string();
    let fb = non_empty_opt(&state.new_lang_fallback);
    if id.is_empty() || name.is_empty() {
        state.status_message = Some("Enter both a language ID and display name.".to_string());
        state.status_is_error = true;
        state.dirty = true;
        return;
    }
    if let Some(ref mut loc) = state.doc.localization {
        loc.languages.push(LanguageEntryDoc {
            id,
            name,
            fallback: fb,
        });
        state.new_lang_id.clear();
        state.new_lang_name.clear();
        state.new_lang_fallback.clear();
        state.status_message = None;
        state.status_is_error = false;
        state.dirty = true;
    }
}

pub(super) fn on_auto_voice_chip_clicked(
    mut press: On<PointerPress>,
    q_chips: Query<&AutoVoiceCycleChip>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(AutoVoiceCycleChip(val)) = q_chips.get(press.event_target()) {
        state.doc.user_preferences.reading.auto_voice = val.clone();
        state.dirty = true;
        press.propagate(false);
    }
}

pub(super) fn on_add_char_voice_vol_clicked(_: On<Activate>, mut state: ResMut<ProjectSettingsPanelState>) {
    let cid = state.new_char_voice_id.trim().to_string();
    if cid.is_empty() {
        state.status_message = Some("Enter a character ID for voice volume.".to_string());
        state.status_is_error = true;
        state.dirty = true;
        return;
    }
    let vol: f32 = match state.new_char_voice_vol.trim().parse::<f32>() {
        Ok(v) if v.is_finite() && (0.0..=1.0).contains(&v) => v,
        _ => {
            state.status_message =
                Some("Character voice volume must be a number between 0.0 and 1.0.".to_string());
            state.status_is_error = true;
            state.dirty = true;
            return;
        }
    };
    state
        .doc
        .user_preferences
        .character_voice_volumes
        .insert(cid, vol);
    state.new_char_voice_id.clear();
    state.new_char_voice_vol = "1.0".to_string();
    state.status_message = None;
    state.status_is_error = false;
    state.dirty = true;
}

pub(super) fn on_quick_fill_char_voice_clicked(
    mut press: On<PointerPress>,
    q_chips: Query<&QuickFillCharVoiceChip>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(QuickFillCharVoiceChip(cid)) = q_chips.get(press.event_target()) {
        state
            .doc
            .user_preferences
            .character_voice_volumes
            .insert(cid.clone(), 1.0);
        state.dirty = true;
        press.propagate(false);
    }
}

pub(super) fn on_remove_char_voice_vol_clicked(
    activate: On<Activate>,
    q_btns: Query<&RemoveCharVoiceVolBtn>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    if let Ok(RemoveCharVoiceVolBtn(cid)) = q_btns.get(activate.event_target()) {
        state
            .doc
            .user_preferences
            .character_voice_volumes
            .remove(cid);
        state.dirty = true;
    }
}

pub(super) fn on_settings_field_changed(
    change: On<TextEditChange>,
    focus: Res<InputFocus>,
    q_inputs: Query<(&EditableText, &SettingsFieldInput)>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    if state.pending_seed || focus.get() != Some(change.event_target()) {
        return;
    }
    let Ok((editable, SettingsFieldInput(key))) = q_inputs.get(change.event_target()) else {
        return;
    };
    let val = editable.value().to_string();

    match key {
        SettingsFieldKey::Name => state.doc.name = non_empty_opt(&val),
        SettingsFieldKey::Id => state.doc.id = non_empty_opt(&val),
        SettingsFieldKey::Icon => state.doc.icon = non_empty_opt(&val),
        SettingsFieldKey::CanvasW => state.canvas_w_text = val,
        SettingsFieldKey::CanvasH => state.canvas_h_text = val,
        SettingsFieldKey::Startup => {
            state.doc.startup = non_empty_opt(&val);
            state.doc.boot_startup = None;
        }
        SettingsFieldKey::StartupFilter => {
            if state.startup_filter != val {
                state.startup_filter = val;
                state.startup_chips_dirty = true;
            }
        }
        SettingsFieldKey::TexturesDir => state.doc.textures_dir = non_empty_opt(&val),
        SettingsFieldKey::CharactersDir => state.doc.characters_dir = non_empty_opt(&val),
        SettingsFieldKey::BackgroundsDir => state.doc.backgrounds_dir = non_empty_opt(&val),
        SettingsFieldKey::BgmDir => state.doc.bgm_dir = non_empty_opt(&val),
        SettingsFieldKey::SoundeffectsDir => state.doc.soundeffects_dir = non_empty_opt(&val),
        SettingsFieldKey::VoiceDir => state.doc.voice_dir = non_empty_opt(&val),
        SettingsFieldKey::MoviesDir => state.doc.movies_dir = non_empty_opt(&val),
        SettingsFieldKey::ResRoot => state.doc.res_root = non_empty_opt(&val),
        SettingsFieldKey::FontsPath => state.doc.fonts_path = non_empty_opt(&val),
        SettingsFieldKey::StickThreshold => state.stick_threshold_text = val,
        SettingsFieldKey::RepeatIntervalMs => state.repeat_interval_text = val,
        SettingsFieldKey::PrinterHideMs => state.printer_hide_ms_text = val,
        SettingsFieldKey::LocOriginal => {
            if let Some(ref mut loc) = state.doc.localization {
                loc.original = val.trim().to_string();
            }
        }
        SettingsFieldKey::LocLangId(idx) => {
            if let Some(ref mut loc) = state.doc.localization
                && let Some(entry) = loc.languages.get_mut(*idx)
            {
                entry.id = val.trim().to_string();
            }
        }
        SettingsFieldKey::LocLangName(idx) => {
            if let Some(ref mut loc) = state.doc.localization
                && let Some(entry) = loc.languages.get_mut(*idx)
            {
                entry.name = val;
            }
        }
        SettingsFieldKey::LocLangFallback(idx) => {
            if let Some(ref mut loc) = state.doc.localization
                && let Some(entry) = loc.languages.get_mut(*idx)
            {
                entry.fallback = non_empty_opt(&val);
            }
        }
        SettingsFieldKey::NewLangId => state.new_lang_id = val,
        SettingsFieldKey::NewLangName => state.new_lang_name = val,
        SettingsFieldKey::NewLangFallback => state.new_lang_fallback = val,
        SettingsFieldKey::PrefMasterVol => state.pref_master_vol = val,
        SettingsFieldKey::PrefBgmVol => state.pref_bgm_vol = val,
        SettingsFieldKey::PrefVoiceVol => state.pref_voice_vol = val,
        SettingsFieldKey::PrefSfxVol => state.pref_sfx_vol = val,
        SettingsFieldKey::PrefMovieVol => state.pref_movie_vol = val,
        SettingsFieldKey::PrefGuideVol => state.pref_guide_vol = val,
        SettingsFieldKey::PrefDuckBgmLevel => state.pref_duck_bgm_level = val,
        SettingsFieldKey::PrefTextInterval => state.pref_text_interval = val,
        SettingsFieldKey::PrefAutoDelay => state.pref_auto_delay = val,
        SettingsFieldKey::PrefStoryDurationScale => state.pref_story_duration_scale = val,
        SettingsFieldKey::PrefVoiceSpeed => state.pref_voice_speed = val,
        SettingsFieldKey::PrefSkipTimeScale => state.pref_skip_time_scale = val,
        SettingsFieldKey::CharVoiceVol(cid) => {
            if let Ok(parsed) = val.trim().parse::<f32>()
                && parsed.is_finite()
            {
                state
                    .doc
                    .user_preferences
                    .character_voice_volumes
                    .insert(cid.clone(), parsed);
            }
        }
        SettingsFieldKey::NewCharVoiceId => state.new_char_voice_id = val,
        SettingsFieldKey::NewCharVoiceVol => state.new_char_voice_vol = val,
    }
}
