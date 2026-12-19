use super::dialog::{
    spawn_bool_toggle_row, spawn_field_label, spawn_labeled_text_row, spawn_muted_note,
    spawn_section_card, spawn_text_input,
};
use super::observers::{
    on_add_lang_clicked, on_gamepad_mode_clicked, on_remove_lang_clicked,
    on_set_original_lang_clicked,
};
use super::state::{
    GamepadModeChip, RemoveLangBtn, SetOriginalLangChip, SettingsBoolToggle, SettingsFieldKey,
};
use super::*;

pub(super) fn build_input_printer_tab(
    commands: &mut Commands,
    parent: Entity,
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

    let input_sec = spawn_section_card(commands, "Keyboard & Gamepad Navigation", palette);
    spawn_bool_toggle_row(
        commands,
        input_sec,
        "keyboardFocus (Physical keyboard UI focus)",
        state.doc.keyboard_focus,
        SettingsBoolToggle::KeyboardFocus,
        palette,
    );

    let gp_row = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            column_gap: px(6),
            ..default()
        })
        .id();
    let gp_lbl = spawn_field_label(commands, "gamepadNavigation", 160.0, palette);
    commands.entity(gp_row).add_child(gp_lbl);

    for (mode, label) in [
        (GamepadModeChip::Disabled, "Disabled"),
        (GamepadModeChip::EnabledDefault, "Enabled (Default)"),
        (GamepadModeChip::Custom, "Custom Table"),
    ] {
        let active = matches!(
            (mode, state.doc.gamepad_navigation),
            (GamepadModeChip::Disabled, GamepadNavigationDoc::Disabled)
                | (
                    GamepadModeChip::EnabledDefault,
                    GamepadNavigationDoc::EnabledDefault
                )
                | (GamepadModeChip::Custom, GamepadNavigationDoc::Custom(_))
        );
        let mode_label = label.to_string();
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(10), px(5)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({if active { tab_active_bg } else { graph_port_bg }})
                BorderColor::all(if active { tab_active_border } else { panel_border })
                EntityCursor::System(SystemCursorIcon::Pointer)
                Children [
                    Text({mode_label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(12.0),
                    }
                    TextColor({if active { text_primary } else { text_muted }})
                    Pickable::IGNORE
                ]
            })
            .insert(mode)
            .observe(on_gamepad_mode_clicked)
            .id();
        commands.entity(gp_row).add_child(chip);
    }
    commands.entity(input_sec).add_child(gp_row);

    if let GamepadNavigationDoc::Custom(cfg) = state.doc.gamepad_navigation {
        spawn_bool_toggle_row(
            commands,
            input_sec,
            "nintendoConfirmEast",
            cfg.nintendo_confirm_east,
            SettingsBoolToggle::GpNintendoConfirmEast,
            palette,
        );
        spawn_bool_toggle_row(
            commands,
            input_sec,
            "leftTriggerConfirms",
            cfg.left_trigger_confirms,
            SettingsBoolToggle::GpLeftTriggerConfirms,
            palette,
        );
        spawn_bool_toggle_row(
            commands,
            input_sec,
            "rightTriggerSkips",
            cfg.right_trigger_skips,
            SettingsBoolToggle::GpRightTriggerSkips,
            palette,
        );
        spawn_bool_toggle_row(
            commands,
            input_sec,
            "cardinalNavigation",
            cfg.cardinal_navigation,
            SettingsBoolToggle::GpCardinalNav,
            palette,
        );
        spawn_labeled_text_row(
            commands,
            input_sec,
            "stickThreshold (0 < x <= 1)",
            &state.stick_threshold_text,
            SettingsFieldKey::StickThreshold,
            palette,
            spawned_inputs,
        );
        spawn_labeled_text_row(
            commands,
            input_sec,
            "repeatIntervalMs (> 0)",
            &state.repeat_interval_text,
            SettingsFieldKey::RepeatIntervalMs,
            palette,
            spawned_inputs,
        );
    }
    commands.entity(parent).add_child(input_sec);

    let printer_sec = spawn_section_card(commands, "Dialogue Printer (printer)", palette);
    spawn_bool_toggle_row(
        commands,
        printer_sec,
        "clearOnAdvance (Clear text box when advancing)",
        state.doc.printer.clear_on_advance,
        SettingsBoolToggle::PrinterClearOnAdvance,
        palette,
    );
    spawn_labeled_text_row(
        commands,
        printer_sec,
        "hideDurationMs (ms)",
        &state.printer_hide_ms_text,
        SettingsFieldKey::PrinterHideMs,
        palette,
        spawned_inputs,
    );
    commands.entity(parent).add_child(printer_sec);
}

pub(super) fn build_localization_tab(
    commands: &mut Commands,
    parent: Entity,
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

    let sec = spawn_section_card(
        commands,
        "Multi-Language Localization (localization)",
        palette,
    );
    spawn_bool_toggle_row(
        commands,
        sec,
        "Enable Multi-Language Localization",
        state.doc.localization.is_some(),
        SettingsBoolToggle::LocalizationEnabled,
        palette,
    );

    if let Some(ref loc) = state.doc.localization {
        // Validation badge
        let (val_msg, val_color) = match loc.validate() {
            Ok(()) => ("Localization schema valid".to_string(), colors::PLAY_GREEN),
            Err(err) => (format!("Validation error: {err}"), colors::ERROR_RED),
        };
        let badge = commands
            .spawn_scene(bsn! {
                Text({val_msg})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(12.0),
                }
                TextColor({val_color})
            })
            .id();
        commands.entity(sec).add_child(badge);

        // Original language input + quick chips
        spawn_labeled_text_row(
            commands,
            sec,
            "Original Language ID",
            &loc.original,
            SettingsFieldKey::LocOriginal,
            palette,
            spawned_inputs,
        );
        if !loc.languages.is_empty() {
            let orig_row = commands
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
            let note = spawn_muted_note(commands, "Set original:", palette);
            commands.entity(orig_row).add_child(note);
            for lang in &loc.languages {
                let active = loc.original == lang.id;
                let lang_id_label = lang.id.clone();
                let chip = commands
                    .spawn_scene(bsn! {
                        Node {
                            padding: UiRect::axes(px(8), px(3)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(4)),
                        }
                        BackgroundColor({if active { tab_active_bg } else { graph_port_bg }})
                        BorderColor::all(if active { tab_active_border } else { panel_border })
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        Children [
                            Text({lang_id_label})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(11.5),
                            }
                            TextColor({if active { text_primary } else { text_muted }})
                            Pickable::IGNORE
                        ]
                    })
                    .insert(SetOriginalLangChip(lang.id.clone()))
                    .observe(on_set_original_lang_clicked)
                    .id();
                commands.entity(orig_row).add_child(chip);
            }
            commands.entity(sec).add_child(orig_row);
        }

        // Declared languages table
        let hdr = spawn_muted_note(
            commands,
            "Declared Languages (ID | Display Name | Fallback ID)",
            palette,
        );
        commands.entity(sec).add_child(hdr);

        for (idx, lang) in loc.languages.iter().enumerate() {
            let row = commands
                .spawn(Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(6),
                    ..default()
                })
                .id();
            let id_inp = spawn_text_input(
                commands,
                &lang.id,
                SettingsFieldKey::LocLangId(idx),
                palette,
                spawned_inputs,
            );
            let name_inp = spawn_text_input(
                commands,
                &lang.name,
                SettingsFieldKey::LocLangName(idx),
                palette,
                spawned_inputs,
            );
            let fb_inp = spawn_text_input(
                commands,
                lang.fallback.as_deref().unwrap_or(""),
                SettingsFieldKey::LocLangFallback(idx),
                palette,
                spawned_inputs,
            );
            let rm_btn = commands
                .spawn_scene(bsn! {
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::Trash2, 12.0)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Remove Language")
                })
                .insert(RemoveLangBtn(idx))
                .observe(on_remove_lang_clicked)
                .id();
            commands
                .entity(row)
                .add_children(&[id_inp, name_inp, fb_inp, rm_btn]);
            commands.entity(sec).add_child(row);
        }

        // Add new language row
        let add_hdr = spawn_muted_note(
            commands,
            "Add Language (ID, Name, Optional Fallback)",
            palette,
        );
        commands.entity(sec).add_child(add_hdr);
        let add_row = commands
            .spawn(Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(6),
                ..default()
            })
            .id();
        let new_id = spawn_text_input(
            commands,
            &state.new_lang_id,
            SettingsFieldKey::NewLangId,
            palette,
            spawned_inputs,
        );
        let new_name = spawn_text_input(
            commands,
            &state.new_lang_name,
            SettingsFieldKey::NewLangName,
            palette,
            spawned_inputs,
        );
        let new_fb = spawn_text_input(
            commands,
            &state.new_lang_fallback,
            SettingsFieldKey::NewLangFallback,
            palette,
            spawned_inputs,
        );
        let add_btn = commands
            .spawn_scene(bsn! {
                @FeathersButton {
                    @caption: bsn! { @caption("+ Add") },
                    @variant: ButtonVariant::Normal,
                }
                on(on_add_lang_clicked)
            })
            .id();
        commands
            .entity(add_row)
            .add_children(&[new_id, new_name, new_fb, add_btn]);
        commands.entity(sec).add_child(add_row);
    }

    commands.entity(parent).add_child(sec);
}
