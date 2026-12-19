use super::dialog::{
    active_palette, spawn_bool_toggle_row, spawn_field_label, spawn_labeled_text_row,
    spawn_muted_note, spawn_section_card, spawn_text_input,
};
use super::observers::{
    on_add_char_voice_vol_clicked, on_auto_voice_chip_clicked, on_browse_icon_clicked,
    on_canvas_preset_clicked, on_deband_dither_chip_clicked, on_quick_fill_char_voice_clicked,
    on_remove_char_voice_vol_clicked, on_startup_script_chip_clicked, on_tonemapping_chip_clicked,
};
use super::state::{
    AutoVoiceCycleChip, CanvasPresetBtn, DebandDitherChip, MAX_STARTUP_SCRIPT_CHIPS,
    QuickFillCharVoiceChip, RemoveCharVoiceVolBtn, SettingsBoolToggle, SettingsFieldKey,
    StartupScriptChip, StartupScriptChipsContainer, TonemappingModeChip,
};
use super::*;

// ---------------------------------------------------------------------------
// Tab Builders
// ---------------------------------------------------------------------------

pub(super) fn build_general_tab(
    commands: &mut Commands,
    parent: Entity,
    project: &EditorProject,
    state: &ProjectSettingsPanelState,
    palette: &EditorPalette,
    spawned_inputs: &mut bool,
) {
    let tab_active_bg = palette.tab_active_bg;
    let tab_active_border = palette.tab_active_border;
    let graph_port_bg = palette.graph_port_bg;
    let panel_border = palette.panel_border;
    let text_primary = palette.text_primary;
    let text_muted = palette.text_muted;

    let meta_sec = spawn_section_card(commands, "Project Metadata", palette);
    spawn_labeled_text_row(
        commands,
        meta_sec,
        "Project Name",
        state.doc.name.as_deref().unwrap_or(""),
        SettingsFieldKey::Name,
        palette,
        spawned_inputs,
    );
    spawn_labeled_text_row(
        commands,
        meta_sec,
        "Project ID",
        state.doc.id.as_deref().unwrap_or(""),
        SettingsFieldKey::Id,
        palette,
        spawned_inputs,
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
        spawned_inputs,
    );
    let browse_btn = commands
        .spawn_scene(bsn! {
            @FeathersButton {
                @caption: bsn! { @caption("Import Icon...") },
                @variant: ButtonVariant::Normal,
            }
            on(on_browse_icon_clicked)
        })
        .id();
    commands
        .entity(icon_row)
        .add_children(&[icon_lbl, icon_inp, browse_btn]);
    commands.entity(meta_sec).add_child(icon_row);
    commands.entity(parent).add_child(meta_sec);

    // Canvas size section (720p / 1080p / 2160p / Custom)
    let res_title = tr("project_settings.canvas_resolution");
    let res_sec = spawn_section_card(commands, &res_title, palette);
    let preset_row = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Wrap,
            column_gap: px(6),
            row_gap: px(6),
            ..default()
        })
        .id();
    for preset in CanvasSizePreset::ALL {
        let active = state.canvas_preset == preset;
        let preset_label = preset.label();
        let pill = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(11), px(5)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(5)),
                }
                BackgroundColor({if active { tab_active_bg } else { graph_port_bg }})
                BorderColor::all(if active { tab_active_border } else { panel_border })
                EntityCursor::System(SystemCursorIcon::Pointer)
                Children [
                    Text({preset_label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(12.0),
                    }
                    TextColor({if active { text_primary } else { text_muted }})
                    Pickable::IGNORE
                ]
            })
            .insert(CanvasPresetBtn(preset))
            .observe(on_canvas_preset_clicked)
            .id();
        commands.entity(preset_row).add_child(pill);
    }
    commands.entity(res_sec).add_child(preset_row);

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
            spawned_inputs,
        );
        let h_lbl = spawn_field_label(commands, &h_lbl_str, 56.0, palette);
        let h_inp = spawn_text_input(
            commands,
            &state.canvas_h_text,
            SettingsFieldKey::CanvasH,
            palette,
            spawned_inputs,
        );
        commands
            .entity(custom_row)
            .add_children(&[w_lbl, w_inp, h_lbl, h_inp]);
        commands.entity(res_sec).add_child(custom_row);
    }
    commands.entity(parent).add_child(res_sec);

    // 3D Rendering (optional HDR + Tonemapping)
    let render_sec = spawn_section_card(commands, "3D Rendering (HDR & Tonemapping)", palette);
    spawn_bool_toggle_row(
        commands,
        render_sec,
        "hdr (16-bit float 3D pipeline)",
        state.doc.rendering.hdr,
        SettingsBoolToggle::RenderingHdr,
        palette,
    );
    let tm_row = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Wrap,
            align_items: AlignItems::Center,
            column_gap: px(6),
            row_gap: px(6),
            ..default()
        })
        .id();
    let tm_lbl = spawn_field_label(commands, "Tonemapping", 120.0, palette);
    commands.entity(tm_row).add_child(tm_lbl);
    for (mode, label) in [
        (hiraku_engine::TonemappingMode::None, "None"),
        (hiraku_engine::TonemappingMode::AgX, "AgX"),
        (hiraku_engine::TonemappingMode::TonyMcMapface, "TonyMcMapface"),
        (hiraku_engine::TonemappingMode::AcesFitted, "ACES Fitted"),
        (hiraku_engine::TonemappingMode::BlenderFilmic, "Blender Filmic"),
        (hiraku_engine::TonemappingMode::Reinhard, "Reinhard"),
        (hiraku_engine::TonemappingMode::ReinhardLuminance, "Reinhard Lum"),
        (hiraku_engine::TonemappingMode::SomewhatBoringDisplayTransform, "SBDT"),
    ] {
        let active = state.doc.rendering.tonemapping == mode;
        let lbl = label.to_string();
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(9), px(4)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({if active { tab_active_bg } else { graph_port_bg }})
                BorderColor::all(if active { tab_active_border } else { panel_border })
                EntityCursor::System(SystemCursorIcon::Pointer)
                Children [
                    Text({lbl})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(11.5),
                    }
                    TextColor({if active { text_primary } else { text_muted }})
                    Pickable::IGNORE
                ]
            })
            .insert(TonemappingModeChip(mode))
            .observe(on_tonemapping_chip_clicked)
            .id();
        commands.entity(tm_row).add_child(chip);
    }
    commands.entity(render_sec).add_child(tm_row);

    let dither_row = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            column_gap: px(6),
            ..default()
        })
        .id();
    let dither_lbl = spawn_field_label(commands, "Deband Dither", 120.0, palette);
    commands.entity(dither_row).add_child(dither_lbl);
    for (value, label) in [(None, "Auto"), (Some(true), "On"), (Some(false), "Off")] {
        let active = state.doc.rendering.deband_dither == value;
        let lbl = label.to_string();
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(9), px(4)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({if active { tab_active_bg } else { graph_port_bg }})
                BorderColor::all(if active { tab_active_border } else { panel_border })
                EntityCursor::System(SystemCursorIcon::Pointer)
                Children [
                    Text({lbl})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(11.5),
                    }
                    TextColor({if active { text_primary } else { text_muted }})
                    Pickable::IGNORE
                ]
            })
            .insert(DebandDitherChip(value))
            .observe(on_deband_dither_chip_clicked)
            .id();
        commands.entity(dither_row).add_child(chip);
    }
    commands.entity(render_sec).add_child(dither_row);
    commands.entity(parent).add_child(render_sec);

    // Startup script picker (any non-UI script, including nested subfolders)
    let startup_sec = spawn_section_card(
        commands,
        "Startup Script (Any Story Script or Subfolder)",
        palette,
    );
    let current_startup = state.doc.effective_startup().unwrap_or("");
    spawn_labeled_text_row(
        commands,
        startup_sec,
        "Startup Path",
        current_startup,
        SettingsFieldKey::Startup,
        palette,
        spawned_inputs,
    );
    spawn_labeled_text_row(
        commands,
        startup_sec,
        "Filter Scripts",
        &state.startup_filter,
        SettingsFieldKey::StartupFilter,
        palette,
        spawned_inputs,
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
    commands.entity(parent).add_child(startup_sec);
}

fn populate_startup_script_chips(
    commands: &mut Commands,
    chips_row: Entity,
    project: &EditorProject,
    current_startup: &str,
    filter: &str,
    palette: &EditorPalette,
) {
    let tab_active_bg = palette.tab_active_bg;
    let tab_active_border = palette.tab_active_border;
    let graph_port_bg = palette.graph_port_bg;
    let panel_border = palette.panel_border;
    let text_primary = palette.text_primary;
    let text_muted = palette.text_muted;

    let needle = filter.trim().to_ascii_lowercase();
    let mut shown = 0usize;
    let mut hidden = 0usize;
    for (path, doc) in &project.documents {
        if doc.is_ui_script {
            continue;
        }
        if !needle.is_empty() && !path.to_ascii_lowercase().contains(&needle) {
            continue;
        }
        if shown >= MAX_STARTUP_SCRIPT_CHIPS {
            hidden += 1;
            continue;
        }
        let active = current_startup == path.as_str();
        let path_label = path.clone();
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(8), px(4)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({if active { tab_active_bg } else { graph_port_bg }})
                BorderColor::all(if active { tab_active_border } else { panel_border })
                EntityCursor::System(SystemCursorIcon::Pointer)
                Children [
                    Text({path_label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(11.5),
                    }
                    TextColor({if active { text_primary } else { text_muted }})
                    Pickable::IGNORE
                ]
            })
            .insert(StartupScriptChip(path.clone()))
            .observe(on_startup_script_chip_clicked)
            .id();
        commands.entity(chips_row).add_child(chip);
        shown += 1;
    }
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
    spawned_inputs: &mut bool,
) {
    let sec = spawn_section_card(
        commands,
        "Asset Directory Overrides (leave blank for engine default)",
        palette,
    );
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
            spawned_inputs,
        );
    }
    commands.entity(parent).add_child(sec);
}

pub(super) fn build_preferences_tab(
    commands: &mut Commands,
    parent: Entity,
    project: &EditorProject,
    state: &ProjectSettingsPanelState,
    palette: &EditorPalette,
    spawned_inputs: &mut bool,
) {
    let tab_active_bg = palette.tab_active_bg;
    let tab_active_border = palette.tab_active_border;
    let graph_port_bg = palette.graph_port_bg;
    let panel_border = palette.panel_border;
    let text_primary = palette.text_primary;
    let text_muted = palette.text_muted;

    let p = &state.doc.user_preferences;

    let vol_sec = spawn_section_card(
        commands,
        "Default Audio Volumes (0.0 - 1.0, blank = default)",
        palette,
    );
    spawn_labeled_text_row(
        commands,
        vol_sec,
        "masterVolume",
        &state.pref_master_vol,
        SettingsFieldKey::PrefMasterVol,
        palette,
        spawned_inputs,
    );
    spawn_labeled_text_row(
        commands,
        vol_sec,
        "bgmVolume",
        &state.pref_bgm_vol,
        SettingsFieldKey::PrefBgmVol,
        palette,
        spawned_inputs,
    );
    spawn_labeled_text_row(
        commands,
        vol_sec,
        "voiceVolume",
        &state.pref_voice_vol,
        SettingsFieldKey::PrefVoiceVol,
        palette,
        spawned_inputs,
    );
    spawn_labeled_text_row(
        commands,
        vol_sec,
        "sfxVolume",
        &state.pref_sfx_vol,
        SettingsFieldKey::PrefSfxVol,
        palette,
        spawned_inputs,
    );
    spawn_labeled_text_row(
        commands,
        vol_sec,
        "movieVolume",
        &state.pref_movie_vol,
        SettingsFieldKey::PrefMovieVol,
        palette,
        spawned_inputs,
    );
    spawn_labeled_text_row(
        commands,
        vol_sec,
        "guideVolume",
        &state.pref_guide_vol,
        SettingsFieldKey::PrefGuideVol,
        palette,
        spawned_inputs,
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
        spawned_inputs,
    );
    commands.entity(parent).add_child(vol_sec);

    // Default Mute toggles
    let mute_sec = spawn_section_card(commands, "Default Channel Mutes & Display", palette);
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
    commands.entity(parent).add_child(mute_sec);

    // Pacing & Reading preferences
    let pace_sec = spawn_section_card(commands, "Text Pacing & Reading Defaults", palette);
    spawn_labeled_text_row(
        commands,
        pace_sec,
        "textInterval (sec/char, 0..10)",
        &state.pref_text_interval,
        SettingsFieldKey::PrefTextInterval,
        palette,
        spawned_inputs,
    );
    spawn_labeled_text_row(
        commands,
        pace_sec,
        "autoDelay (sec, 0..10)",
        &state.pref_auto_delay,
        SettingsFieldKey::PrefAutoDelay,
        palette,
        spawned_inputs,
    );
    spawn_labeled_text_row(
        commands,
        pace_sec,
        "storyDurationScale (0..2)",
        &state.pref_story_duration_scale,
        SettingsFieldKey::PrefStoryDurationScale,
        palette,
        spawned_inputs,
    );
    spawn_labeled_text_row(
        commands,
        pace_sec,
        "voiceSpeed (1..3)",
        &state.pref_voice_speed,
        SettingsFieldKey::PrefVoiceSpeed,
        palette,
        spawned_inputs,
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
        spawned_inputs,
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
    let av_row = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Wrap,
            align_items: AlignItems::Center,
            column_gap: px(5),
            ..default()
        })
        .id();
    let av_lbl = spawn_field_label(commands, "reading.autoVoice", 160.0, palette);
    commands.entity(av_row).add_child(av_lbl);
    for (opt_val, label) in [
        (None, "Default"),
        (Some("always"), "always"),
        (Some("nextVoiced"), "nextVoiced"),
        (Some("never"), "never"),
    ] {
        let active = p.reading.auto_voice.as_deref() == opt_val;
        let av_label = label.to_string();
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(8), px(4)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({if active { tab_active_bg } else { graph_port_bg }})
                BorderColor::all(if active { tab_active_border } else { panel_border })
                EntityCursor::System(SystemCursorIcon::Pointer)
                Children [
                    Text({av_label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(11.5),
                    }
                    TextColor({if active { text_primary } else { text_muted }})
                    Pickable::IGNORE
                ]
            })
            .insert(AutoVoiceCycleChip(opt_val.map(ToString::to_string)))
            .observe(on_auto_voice_chip_clicked)
            .id();
        commands.entity(av_row).add_child(chip);
    }
    commands.entity(pace_sec).add_child(av_row);
    commands.entity(parent).add_child(pace_sec);

    // characterVoiceVolumes section
    let cv_sec = spawn_section_card(
        commands,
        "Character Voice Volumes (characterVoiceVolumes)",
        palette,
    );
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
                spawned_inputs,
            );
            let rm_btn = commands
                .spawn_scene(bsn! {
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::Trash2, 12.0)} },
                        @variant: ButtonVariant::Plain,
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
        spawned_inputs,
    );
    let new_vol_inp = spawn_text_input(
        commands,
        &state.new_char_voice_vol,
        SettingsFieldKey::NewCharVoiceVol,
        palette,
        spawned_inputs,
    );
    let add_cv_btn = commands
        .spawn_scene(bsn! {
            @FeathersButton {
                @caption: bsn! { @caption("+ Add") },
                @variant: ButtonVariant::Normal,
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
        let qrow = commands
            .spawn(Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                align_items: AlignItems::Center,
                column_gap: px(5),
                row_gap: px(5),
                ..default()
            })
            .id();
        let lbl = spawn_muted_note(commands, "Quick add:", palette);
        commands.entity(qrow).add_child(lbl);
        for cid in quick_chars {
            let chip_label = format!("+ {cid}");
            let chip = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(8), px(3)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({graph_port_bg})
                    BorderColor::all(panel_border)
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    Children [
                        Text({chip_label})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(11.5),
                        }
                        TextColor({text_primary})
                        Pickable::IGNORE
                    ]
                })
                .insert(QuickFillCharVoiceChip(cid.to_string()))
                .observe(on_quick_fill_char_voice_clicked)
                .id();
            commands.entity(qrow).add_child(chip);
        }
        commands.entity(cv_sec).add_child(qrow);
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

    commands.entity(parent).add_child(cv_sec);
}
