use super::dialog::{
    active_palette, spawn_action_chips, spawn_bool_toggle_row, spawn_choice_chips,
    spawn_choice_row, spawn_field_label, spawn_labeled_text_row, spawn_muted_note,
    spawn_section_card, spawn_text_input,
};
use super::observers::{
    on_add_char_voice_vol_clicked, on_browse_icon_clicked, on_remove_char_voice_vol_clicked,
    quick_fill_char_voice, select_auto_voice, select_blend_space, select_canvas_preset,
    select_deband, select_startup_script, select_tonemapping,
};
use super::state::{
    MAX_STARTUP_SCRIPT_CHIPS, RemoveCharVoiceVolBtn, SettingsBoolToggle, SettingsFieldKey,
    StartupScriptChipsContainer,
};
use super::*;

pub(super) const TONEMAPPING_CHOICES: [(hiraku_engine::TonemappingMode, &str); 8] = [
    (hiraku_engine::TonemappingMode::None, "None"),
    (hiraku_engine::TonemappingMode::AgX, "AgX"),
    (hiraku_engine::TonemappingMode::TonyMcMapface, "TonyMcMapface"),
    (hiraku_engine::TonemappingMode::AcesFitted, "ACES Fitted"),
    (hiraku_engine::TonemappingMode::BlenderFilmic, "Blender Filmic"),
    (hiraku_engine::TonemappingMode::Reinhard, "Reinhard"),
    (hiraku_engine::TonemappingMode::ReinhardLuminance, "Reinhard Lum"),
    (
        hiraku_engine::TonemappingMode::SomewhatBoringDisplayTransform,
        "SBDT",
    ),
];
pub(super) const DEBAND_CHOICES: [(Option<bool>, &str); 3] =
    [(None, "Auto"), (Some(true), "On"), (Some(false), "Off")];
pub(super) const AUTO_VOICE_CHOICES: [(Option<&str>, &str); 4] = [
    (None, "Default"),
    (Some("always"), "always"),
    (Some("nextVoiced"), "nextVoiced"),
    (Some("never"), "never"),
];

/// Stable segment id for a 2D/UI canvas blend space mode (`"linear"` | `"srgb"`).
pub(super) const fn blend_space_id(mode: hiraku_engine::BlendSpace) -> &'static str {
    mode.as_str()
}
/// Localized display label for a `BlendSpace` choice chip.
pub(super) fn blend_space_label(mode: hiraku_engine::BlendSpace) -> String {
    match mode {
        hiraku_engine::BlendSpace::Linear => tr("project_settings.blend_space_linear"),
        hiraku_engine::BlendSpace::Srgb => tr("project_settings.blend_space_srgb"),
    }
}
/// Stable segment id for a tonemapping mode.
pub(super) fn tonemapping_id(mode: hiraku_engine::TonemappingMode) -> String {
    format!("{mode:?}")
}
/// Stable segment id for the tri-state deband dither option.
pub(super) fn deband_id(value: Option<bool>) -> &'static str {
    match value {
        None => "auto",
        Some(true) => "on",
        Some(false) => "off",
    }
}

// ---------------------------------------------------------------------------
// Tab Builders
// ---------------------------------------------------------------------------

pub(super) fn build_general_tab(
    commands: &mut Commands,
    parent: Entity,
    project: &EditorProject,
    state: &ProjectSettingsPanelState,
    palette: &EditorPalette,
) {
    let meta_sec = spawn_section_card(commands, parent, "Project Metadata");
    spawn_labeled_text_row(
        commands,
        meta_sec,
        "Project Name",
        state.doc.name.as_deref().unwrap_or(""),
        SettingsFieldKey::Name,
        palette,
    );
    spawn_labeled_text_row(
        commands,
        meta_sec,
        "Project ID",
        state.doc.id.as_deref().unwrap_or(""),
        SettingsFieldKey::Id,
        palette,
    );

    // Icon path + Browse Icon button
    let icon_row = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            column_gap: px(8),
            ..default()
        })
        .id();
    let icon_lbl = spawn_field_label(commands, "Icon Path", 130.0, palette);
    let icon_inp = spawn_text_input(
        commands,
        state.doc.icon.as_deref().unwrap_or(""),
        SettingsFieldKey::Icon,
        palette,
    );
    let browse_btn = commands
        .spawn_scene(bsn! {
            @PetalsButton {
                @caption: bsn! { @petals_caption("Import Icon...") },
                @variant: PetalsButtonVariant::Normal,
            }
            on(on_browse_icon_clicked)
        })
        .id();
    commands
        .entity(icon_row)
        .add_children(&[icon_lbl, icon_inp, browse_btn]);
    commands.entity(meta_sec).add_child(icon_row);

    // Canvas size section (720p / 1080p / 2160p / Custom)
    let res_title = tr("project_settings.canvas_resolution");
    let res_sec = spawn_section_card(commands, parent, &res_title);
    spawn_choice_chips(
        commands,
        res_sec,
        state.canvas_preset.i18n_key(),
        CanvasSizePreset::ALL
            .map(|preset| (preset.i18n_key().to_string(), preset.label()))
            .to_vec(),
        select_canvas_preset,
    );

    if state.canvas_preset == CanvasSizePreset::Custom {
        let custom_row = commands
            .spawn(Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(8),
                ..default()
            })
            .id();
        let w_lbl_str = tr("new_project.width");
        let h_lbl_str = tr("new_project.height");
        let w_lbl = spawn_field_label(commands, &w_lbl_str, 70.0, palette);
        let w_inp = spawn_text_input(
            commands,
            &state.canvas_w_text,
            SettingsFieldKey::CanvasW,
            palette,
        );
        let h_lbl = spawn_field_label(commands, &h_lbl_str, 56.0, palette);
        let h_inp = spawn_text_input(
            commands,
            &state.canvas_h_text,
            SettingsFieldKey::CanvasH,
            palette,
        );
        commands
            .entity(custom_row)
            .add_children(&[w_lbl, w_inp, h_lbl, h_inp]);
        commands.entity(res_sec).add_child(custom_row);
    }

    // Rendering (2D/UI Blend Space + optional 3D HDR & Tonemapping)
    let render_sec = spawn_section_card(
        commands,
        parent,
        "Rendering (Blend Space, HDR & Tonemapping)",
    );
    let blend_label = tr("project_settings.blend_space");
    let blend_row = spawn_choice_row(commands, render_sec, &blend_label, palette);
    spawn_choice_chips(
        commands,
        blend_row,
        blend_space_id(state.doc.blend_space),
        hiraku_engine::BlendSpace::ALL
            .into_iter()
            .map(|mode| (blend_space_id(mode).to_string(), blend_space_label(mode)))
            .collect(),
        select_blend_space,
    );
    spawn_bool_toggle_row(
        commands,
        render_sec,
        "hdr (16-bit float 3D pipeline)",
        state.doc.rendering.hdr,
        SettingsBoolToggle::RenderingHdr,
        palette,
    );
    let tm_row = spawn_choice_row(commands, render_sec, "Tonemapping", palette);
    spawn_choice_chips(
        commands,
        tm_row,
        &tonemapping_id(state.doc.rendering.tonemapping),
        TONEMAPPING_CHOICES
            .iter()
            .map(|(mode, label)| (tonemapping_id(*mode), label.to_string()))
            .collect(),
        select_tonemapping,
    );

    let dither_row = spawn_choice_row(commands, render_sec, "Deband Dither", palette);
    spawn_choice_chips(
        commands,
        dither_row,
        deband_id(state.doc.rendering.deband_dither),
        DEBAND_CHOICES
            .iter()
            .map(|(value, label)| (deband_id(*value).to_string(), label.to_string()))
            .collect(),
        select_deband,
    );

    // Startup script picker (any non-UI script, including nested subfolders)
    let startup_sec = spawn_section_card(commands, parent, "Startup Script (Any Story Script or Subfolder)");
    let current_startup = state.doc.effective_startup().unwrap_or("");
    spawn_labeled_text_row(
        commands,
        startup_sec,
        "Startup Path",
        current_startup,
        SettingsFieldKey::Startup,
        palette,
    );
    spawn_labeled_text_row(
        commands,
        startup_sec,
        "Filter Scripts",
        &state.startup_filter,
        SettingsFieldKey::StartupFilter,
        palette,
    );

    let chips_row = commands
        .spawn((
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(5),
                row_gap: px(5),
                ..default()
            },
            StartupScriptChipsContainer,
        ))
        .id();
    populate_startup_script_chips(
        commands,
        chips_row,
        project,
        current_startup,
        &state.startup_filter,
        palette,
    );
    commands.entity(startup_sec).add_child(chips_row);
}

fn populate_startup_script_chips(
    commands: &mut Commands,
    chips_row: Entity,
    project: &EditorProject,
    current_startup: &str,
    filter: &str,
    palette: &EditorPalette,
) {
    let needle = filter.trim().to_ascii_lowercase();
    let mut options = Vec::new();
    let mut hidden = 0usize;
    for (path, doc) in &project.documents {
        if doc.is_ui_script {
            continue;
        }
        if !needle.is_empty() && !path.to_ascii_lowercase().contains(&needle) {
            continue;
        }
        if options.len() >= MAX_STARTUP_SCRIPT_CHIPS {
            hidden += 1;
            continue;
        }
        options.push((path.clone(), path.clone()));
    }
    spawn_choice_chips(
        commands,
        chips_row,
        current_startup,
        options,
        select_startup_script,
    );
    if hidden > 0 {
        let note = spawn_muted_note(
            commands,
            &format!("+{hidden} more scripts — use Filter Scripts above to narrow"),
            palette,
        );
        commands.entity(chips_row).add_child(note);
    }
}

pub(super) fn rebuild_startup_script_chips_on_filter(
    project: Res<EditorProject>,
    theme: Option<Res<ThemeManager>>,
    mut state: ResMut<ProjectSettingsPanelState>,
    q_chips_container: Query<Entity, With<StartupScriptChipsContainer>>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if !state.open || !state.startup_chips_dirty {
        return;
    }
    state.startup_chips_dirty = false;
    if let Ok(container) = q_chips_container.single() {
        let palette = active_palette(theme.as_deref());
        commands.entity(container).despawn_children();
        let current_startup = state.doc.effective_startup().unwrap_or("").to_string();
        populate_startup_script_chips(
            &mut commands,
            container,
            &project,
            &current_startup,
            &state.startup_filter,
            &palette,
        );
        redraw.write(RequestRedraw);
    }
}

pub(super) fn build_directories_tab(
    commands: &mut Commands,
    parent: Entity,
    state: &ProjectSettingsPanelState,
    palette: &EditorPalette,
) {
    let sec = spawn_section_card(commands, parent, "Asset Directory Overrides (leave blank for engine default)");
    let rows: &[(&str, Option<&str>, SettingsFieldKey)] = &[
        (
            "texturesDir (textures)",
            state.doc.textures_dir.as_deref(),
            SettingsFieldKey::TexturesDir,
        ),
        (
            "charactersDir (characters)",
            state.doc.characters_dir.as_deref(),
            SettingsFieldKey::CharactersDir,
        ),
        (
            "backgroundsDir (legacy)",
            state.doc.backgrounds_dir.as_deref(),
            SettingsFieldKey::BackgroundsDir,
        ),
        (
            "bgmDir (bgm)",
            state.doc.bgm_dir.as_deref(),
            SettingsFieldKey::BgmDir,
        ),
        (
            "soundeffectsDir (soundeffects)",
            state.doc.soundeffects_dir.as_deref(),
            SettingsFieldKey::SoundeffectsDir,
        ),
        (
            "voiceDir (voice)",
            state.doc.voice_dir.as_deref(),
            SettingsFieldKey::VoiceDir,
        ),
        (
            "moviesDir (movies)",
            state.doc.movies_dir.as_deref(),
            SettingsFieldKey::MoviesDir,
        ),
        (
            "resRoot (optional)",
            state.doc.res_root.as_deref(),
            SettingsFieldKey::ResRoot,
        ),
        (
            "fonts.path (fonts)",
            state.doc.fonts_path.as_deref(),
            SettingsFieldKey::FontsPath,
        ),
    ];
    for (label, val, key) in rows {
        spawn_labeled_text_row(
            commands,
            sec,
            label,
            val.unwrap_or(""),
            key.clone(),
            palette,
        );
    }
}

pub(super) fn build_preferences_tab(
    commands: &mut Commands,
    parent: Entity,
    project: &EditorProject,
    state: &ProjectSettingsPanelState,
    palette: &EditorPalette,
) {
    let p = &state.doc.user_preferences;

    let vol_sec = spawn_section_card(commands, parent, "Default Audio Volumes (0.0 - 1.0, blank = default)");
    spawn_labeled_text_row(
        commands,
        vol_sec,
        "masterVolume",
        &state.pref_master_vol,
        SettingsFieldKey::PrefMasterVol,
        palette,
    );
    spawn_labeled_text_row(
        commands,
        vol_sec,
        "bgmVolume",
        &state.pref_bgm_vol,
        SettingsFieldKey::PrefBgmVol,
        palette,
    );
    spawn_labeled_text_row(
        commands,
        vol_sec,
        "voiceVolume",
        &state.pref_voice_vol,
        SettingsFieldKey::PrefVoiceVol,
        palette,
    );
    spawn_labeled_text_row(
        commands,
        vol_sec,
        "sfxVolume",
        &state.pref_sfx_vol,
        SettingsFieldKey::PrefSfxVol,
        palette,
    );
    spawn_labeled_text_row(
        commands,
        vol_sec,
        "movieVolume",
        &state.pref_movie_vol,
        SettingsFieldKey::PrefMovieVol,
        palette,
    );
    spawn_labeled_text_row(
        commands,
        vol_sec,
        "guideVolume",
        &state.pref_guide_vol,
        SettingsFieldKey::PrefGuideVol,
        palette,
    );
    spawn_bool_toggle_row(
        commands,
        vol_sec,
        "duckBgm (Duck BGM during voice playback)",
        p.duck_bgm.unwrap_or(false),
        SettingsBoolToggle::PrefDuckBgm,
        palette,
    );
    spawn_labeled_text_row(
        commands,
        vol_sec,
        "duckBgmLevel (0.0 - 1.0)",
        &state.pref_duck_bgm_level,
        SettingsFieldKey::PrefDuckBgmLevel,
        palette,
    );

    // Default Mute toggles
    let mute_sec = spawn_section_card(commands, parent, "Default Channel Mutes & Display");
    spawn_bool_toggle_row(
        commands,
        mute_sec,
        "masterMuted",
        p.master_muted.unwrap_or(false),
        SettingsBoolToggle::PrefMasterMuted,
        palette,
    );
    spawn_bool_toggle_row(
        commands,
        mute_sec,
        "bgmMuted",
        p.bgm_muted.unwrap_or(false),
        SettingsBoolToggle::PrefBgmMuted,
        palette,
    );
    spawn_bool_toggle_row(
        commands,
        mute_sec,
        "voiceMuted",
        p.voice_muted.unwrap_or(false),
        SettingsBoolToggle::PrefVoiceMuted,
        palette,
    );
    spawn_bool_toggle_row(
        commands,
        mute_sec,
        "sfxMuted",
        p.sfx_muted.unwrap_or(false),
        SettingsBoolToggle::PrefSfxMuted,
        palette,
    );
    spawn_bool_toggle_row(
        commands,
        mute_sec,
        "movieMuted",
        p.movie_muted.unwrap_or(false),
        SettingsBoolToggle::PrefMovieMuted,
        palette,
    );
    spawn_bool_toggle_row(
        commands,
        mute_sec,
        "guideMuted",
        p.guide_muted.unwrap_or(false),
        SettingsBoolToggle::PrefGuideMuted,
        palette,
    );
    spawn_bool_toggle_row(
        commands,
        mute_sec,
        "screenEffects",
        p.screen_effects.unwrap_or(true),
        SettingsBoolToggle::PrefScreenEffects,
        palette,
    );
    spawn_bool_toggle_row(
        commands,
        mute_sec,
        "fullscreen",
        p.fullscreen.unwrap_or(false),
        SettingsBoolToggle::PrefFullscreen,
        palette,
    );

    // Pacing & Reading preferences
    let pace_sec = spawn_section_card(commands, parent, "Text Pacing & Reading Defaults");
    spawn_labeled_text_row(
        commands,
        pace_sec,
        "textInterval (sec/char, 0..10)",
        &state.pref_text_interval,
        SettingsFieldKey::PrefTextInterval,
        palette,
    );
    spawn_labeled_text_row(
        commands,
        pace_sec,
        "autoDelay (sec, 0..10)",
        &state.pref_auto_delay,
        SettingsFieldKey::PrefAutoDelay,
        palette,
    );
    spawn_labeled_text_row(
        commands,
        pace_sec,
        "storyDurationScale (0..2)",
        &state.pref_story_duration_scale,
        SettingsFieldKey::PrefStoryDurationScale,
        palette,
    );
    spawn_labeled_text_row(
        commands,
        pace_sec,
        "voiceSpeed (1..3)",
        &state.pref_voice_speed,
        SettingsFieldKey::PrefVoiceSpeed,
        palette,
    );
    spawn_bool_toggle_row(
        commands,
        pace_sec,
        "syncVoiceSpeed",
        p.sync_voice_speed.unwrap_or(false),
        SettingsBoolToggle::PrefSyncVoiceSpeed,
        palette,
    );
    spawn_bool_toggle_row(
        commands,
        pace_sec,
        "cutVoiceOnAdvance",
        p.cut_voice_on_advance.unwrap_or(false),
        SettingsBoolToggle::PrefCutVoiceOnAdvance,
        palette,
    );
    spawn_labeled_text_row(
        commands,
        pace_sec,
        "reading.skipTimeScale (0..1)",
        &state.pref_skip_time_scale,
        SettingsFieldKey::PrefSkipTimeScale,
        palette,
    );
    spawn_bool_toggle_row(
        commands,
        pace_sec,
        "reading.highlightRead",
        p.reading.highlight_read.unwrap_or(false),
        SettingsBoolToggle::PrefHighlightRead,
        palette,
    );
    spawn_bool_toggle_row(
        commands,
        pace_sec,
        "reading.skipUnread",
        p.reading.skip_unread.unwrap_or(false),
        SettingsBoolToggle::PrefSkipUnread,
        palette,
    );
    spawn_bool_toggle_row(
        commands,
        pace_sec,
        "reading.skipAfterChoice",
        p.reading.skip_after_choice.unwrap_or(false),
        SettingsBoolToggle::PrefSkipAfterChoice,
        palette,
    );
    spawn_bool_toggle_row(
        commands,
        pace_sec,
        "reading.autoAfterChoice",
        p.reading.auto_after_choice.unwrap_or(true),
        SettingsBoolToggle::PrefAutoAfterChoice,
        palette,
    );

    // reading.autoVoice selector
    let av_row = spawn_choice_row(commands, pace_sec, "reading.autoVoice", palette);
    spawn_choice_chips(
        commands,
        av_row,
        p.reading.auto_voice.as_deref().unwrap_or(""),
        AUTO_VOICE_CHOICES
            .iter()
            .map(|(value, label)| (value.unwrap_or("").to_string(), label.to_string()))
            .collect(),
        select_auto_voice,
    );

    // characterVoiceVolumes section
    let cv_sec = spawn_section_card(commands, parent, "Character Voice Volumes (characterVoiceVolumes)");
    if p.character_voice_volumes.is_empty() {
        let note = spawn_muted_note(
            commands,
            "No per-character voice volume overrides configured yet.",
            palette,
        );
        commands.entity(cv_sec).add_child(note);
    } else {
        for (char_id, vol) in &p.character_voice_volumes {
            let row = commands
                .spawn(Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(8),
                    ..default()
                })
                .id();
            let lbl = spawn_field_label(commands, char_id, 160.0, palette);
            let inp = spawn_text_input(
                commands,
                &format!("{vol}"),
                SettingsFieldKey::CharVoiceVol(char_id.clone()),
                palette,
            );
            let rm_btn = commands
                .spawn_scene(bsn! {
                    @PetalsToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::Trash2, 12.0)} },
                        @variant: PetalsButtonVariant::Plain,
                    }
                    Tooltip("Remove Character Volume Override")
                })
                .insert(RemoveCharVoiceVolBtn(char_id.clone()))
                .observe(on_remove_char_voice_vol_clicked)
                .id();
            commands.entity(row).add_children(&[lbl, inp, rm_btn]);
            commands.entity(cv_sec).add_child(row);
        }
    }

    // Add character voice volume row
    let add_cv_row = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            column_gap: px(6),
            ..default()
        })
        .id();
    let new_ch_inp = spawn_text_input(
        commands,
        &state.new_char_voice_id,
        SettingsFieldKey::NewCharVoiceId,
        palette,
    );
    let new_vol_inp = spawn_text_input(
        commands,
        &state.new_char_voice_vol,
        SettingsFieldKey::NewCharVoiceVol,
        palette,
    );
    let add_cv_btn = commands
        .spawn_scene(bsn! {
            @PetalsButton {
                @caption: bsn! { @petals_caption("+ Add") },
                @variant: PetalsButtonVariant::Normal,
            }
            on(on_add_char_voice_vol_clicked)
        })
        .id();
    commands
        .entity(add_cv_row)
        .add_children(&[new_ch_inp, new_vol_inp, add_cv_btn]);
    commands.entity(cv_sec).add_child(add_cv_row);

    // Quick-fill chips from existing project characters (bounded to 12)
    let quick_chars: Vec<&str> = project
        .assets
        .engine_catalog
        .characters
        .iter()
        .map(|c| c.id.as_str())
        .filter(|id| !p.character_voice_volumes.contains_key(*id))
        .take(12)
        .collect();
    if !quick_chars.is_empty() {
        let qrow = spawn_choice_row(commands, cv_sec, "Quick add:", palette);
        spawn_action_chips(
            commands,
            qrow,
            quick_chars
                .into_iter()
                .map(|cid| (cid.to_string(), format!("+ {cid}")))
                .collect(),
            quick_fill_char_voice,
        );
    }

    if !p.extra.is_empty() || !p.reading.extra.is_empty() {
        let extra_count = p.extra.len() + p.reading.extra.len();
        let note = spawn_muted_note(
            commands,
            &format!("{extra_count} custom userPreferences key(s) will be preserved losslessly on save."),
            palette,
        );
        commands.entity(cv_sec).add_child(note);
    }

}
