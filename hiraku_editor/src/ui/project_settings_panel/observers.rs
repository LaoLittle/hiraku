use super::persistence::{non_empty_opt, save_settings_to_project, toggle_opt_bool};
use super::state::{
    PreferencesSectionBtn, RemoveCharVoiceVolBtn, RemoveLangBtn, SettingsBoolToggle,
    SettingsFieldInput, SettingsFieldKey, SettingsTab,
};
use super::tabs_general_dirs::{
    AUTO_VOICE_CHOICES, DEBAND_CHOICES, TONEMAPPING_CHOICES, blend_space_id, deband_id,
    tonemapping_id,
};
use super::*;

// ---------------------------------------------------------------------------
// Observers & Event Handlers
// ---------------------------------------------------------------------------

pub(super) fn on_settings_close_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ProjectSettingsPanelState>,
    mut shells: Query<&mut DialogShell, With<ProjectSettingsBackdrop>>,
) {
    close_preferences(&mut state, &mut project, &mut shells);
}

/// `DialogShell` close intent (Escape after `OverlayStack`, or programmatic).
pub(super) fn on_preferences_dialog_close_requested(
    _: On<DialogCloseRequested>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ProjectSettingsPanelState>,
    mut shells: Query<&mut DialogShell, With<ProjectSettingsBackdrop>>,
) {
    close_preferences(&mut state, &mut project, &mut shells);
}

pub(super) fn close_preferences(
    state: &mut ProjectSettingsPanelState,
    project: &mut EditorProject,
    shells: &mut Query<&mut DialogShell, With<ProjectSettingsBackdrop>>,
) {
    state.open = false;
    project.show_project_settings = false;
    state.dirty = true;
    for mut shell in shells {
        shell.open = false;
    }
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
    mut blend_space: Option<ResMut<hiraku_engine::BlendSpace>>,
    mut rendering: Option<ResMut<hiraku_engine::RenderingSettings>>,
    mut preview_requests: Option<ResMut<Messages<crate::ui::toolbar::PreviewLaunchRequest>>>,
) {
    if save_settings_to_project(&mut state, &mut project) {
        if let Some(bs) = blend_space.as_mut() {
            bs.set_if_neq(state.doc.blend_space);
        }
        if let Some(rs) = rendering.as_mut() {
            rs.set_if_neq(state.doc.rendering);
        }
        if let Some(msgs) = preview_requests.as_deref_mut() {
            msgs.write(crate::ui::toolbar::PreviewLaunchRequest {
                origin_project_root: project.root.clone(),
                origin_project_epoch: project.session_id,
                script_path: None,
                target_line: None,
                preserve_pause: true,
            });
        }
    }
}

pub(super) fn select_settings_tab(state: &mut ProjectSettingsPanelState, id: &str) {
    if let Some(tab) = SettingsTab::from_id(id)
        && state.active_tab != tab
    {
        let _ = state.apply_numeric_buffers();
        state.active_tab = tab;
        state.pending_scroll_top = true;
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

pub(super) fn select_canvas_preset(state: &mut ProjectSettingsPanelState, id: &str) {
    let Some(preset) = CanvasSizePreset::ALL
        .into_iter()
        .find(|preset| preset.i18n_key() == id)
    else {
        return;
    };
    state.canvas_preset = preset;
    if let Some((w, h)) = preset.dimensions() {
        state.doc.canvas_size = Some([w, h]);
        state.canvas_w_text = w.to_string();
        state.canvas_h_text = h.to_string();
    }
}

pub(super) fn select_startup_script(state: &mut ProjectSettingsPanelState, path: &str) {
    state.doc.startup = Some(path.to_string());
    state.doc.boot_startup = None;
}

pub(super) fn select_gamepad_mode(state: &mut ProjectSettingsPanelState, id: &str) {
    let prev_cfg = state.doc.gamepad_navigation.config_or_default();
    state.doc.gamepad_navigation = match id {
        "disabled" => GamepadNavigationDoc::Disabled,
        "default" => GamepadNavigationDoc::EnabledDefault,
        "custom" => GamepadNavigationDoc::Custom(prev_cfg),
        _ => return,
    };
    state.sync_buffers_from_doc();
}

pub(super) fn apply_bool_toggle(
    state: &mut ProjectSettingsPanelState,
    toggle: SettingsBoolToggle,
) {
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
}

pub(super) fn select_blend_space(state: &mut ProjectSettingsPanelState, id: &str) {
    if let Some(mode) = hiraku_engine::BlendSpace::ALL
        .into_iter()
        .find(|mode| blend_space_id(*mode) == id)
    {
        state.doc.blend_space = mode;
    }
}

pub(super) fn select_tonemapping(state: &mut ProjectSettingsPanelState, id: &str) {
    if let Some((mode, _)) = TONEMAPPING_CHOICES
        .iter()
        .find(|(mode, _)| tonemapping_id(*mode) == id)
    {
        state.doc.rendering.tonemapping = *mode;
    }
}

pub(super) fn select_deband(state: &mut ProjectSettingsPanelState, id: &str) {
    if let Some((value, _)) = DEBAND_CHOICES.iter().find(|(value, _)| deband_id(*value) == id) {
        state.doc.rendering.deband_dither = *value;
    }
}

pub(super) fn select_original_language(state: &mut ProjectSettingsPanelState, id: &str) {
    if let Some(ref mut loc) = state.doc.localization {
        loc.original = id.to_string();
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

pub(super) fn select_auto_voice(state: &mut ProjectSettingsPanelState, id: &str) {
    if let Some((value, _)) = AUTO_VOICE_CHOICES
        .iter()
        .find(|(value, _)| value.unwrap_or("") == id)
    {
        state.doc.user_preferences.reading.auto_voice = value.map(ToString::to_string);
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

pub(super) fn quick_fill_char_voice(state: &mut ProjectSettingsPanelState, cid: &str) {
    state
        .doc
        .user_preferences
        .character_voice_volumes
        .insert(cid.to_string(), 1.0);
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

/// Live text edits from shared `TextField`s (`FieldSync` filters seeding and caret moves).
pub(super) fn on_settings_field_committed(
    ev: On<TextFieldCommitted>,
    q_inputs: Query<&SettingsFieldInput>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    if let Ok(SettingsFieldInput(key)) = q_inputs.get(ev.entity) {
        apply_settings_field(&mut state, key, ev.value.clone());
    }
}

pub(super) fn apply_settings_field(
    state: &mut ProjectSettingsPanelState,
    key: &SettingsFieldKey,
    val: String,
) {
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
