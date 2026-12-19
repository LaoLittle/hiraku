use super::dialog::{
    spawn_bool_toggle_row, spawn_choice_chips, spawn_choice_row, spawn_labeled_text_row,
    spawn_muted_note, spawn_section_card, spawn_text_input,
};
use super::observers::{
    on_add_lang_clicked, on_remove_lang_clicked, select_gamepad_mode, select_original_language,
};
use super::state::{RemoveLangBtn, SettingsBoolToggle, SettingsFieldKey};
use super::*;

pub(super) fn build_input_printer_tab(
    commands: &mut Commands,
    parent: Entity,
    state: &ProjectSettingsPanelState,
    palette: &EditorPalette,
) {
    let input_sec = spawn_section_card(commands, parent, "Keyboard & Gamepad Navigation");
    spawn_bool_toggle_row(
        commands,
        input_sec,
        "keyboardFocus (Physical keyboard UI focus)",
        state.doc.keyboard_focus,
        SettingsBoolToggle::KeyboardFocus,
        palette,
    );

    let gp_row = spawn_choice_row(commands, input_sec, "gamepadNavigation", palette);
    let gp_selected = match state.doc.gamepad_navigation {
        GamepadNavigationDoc::Disabled => "disabled",
        GamepadNavigationDoc::EnabledDefault => "default",
        GamepadNavigationDoc::Custom(_) => "custom",
    };
    spawn_choice_chips(
        commands,
        gp_row,
        gp_selected,
        vec![
            ("disabled".into(), "Disabled".into()),
            ("default".into(), "Enabled (Default)".into()),
            ("custom".into(), "Custom Table".into()),
        ],
        select_gamepad_mode,
    );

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
        );
        spawn_labeled_text_row(
            commands,
            input_sec,
            "repeatIntervalMs (> 0)",
            &state.repeat_interval_text,
            SettingsFieldKey::RepeatIntervalMs,
            palette,
        );
    }

    let printer_sec = spawn_section_card(commands, parent, "Dialogue Printer (printer)");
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
    );
}

pub(super) fn build_localization_tab(
    commands: &mut Commands,
    parent: Entity,
    state: &ProjectSettingsPanelState,
    palette: &EditorPalette,
) {
    let sec = spawn_section_card(commands, parent, "Multi-Language Localization (localization)");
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
        );
        if !loc.languages.is_empty() {
            let orig_row = spawn_choice_row(commands, sec, "Set original:", palette);
            spawn_choice_chips(
                commands,
                orig_row,
                &loc.original,
                loc.languages
                    .iter()
                    .map(|lang| (lang.id.clone(), lang.id.clone()))
                    .collect(),
                select_original_language,
            );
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
            );
            let name_inp = spawn_text_input(
                commands,
                &lang.name,
                SettingsFieldKey::LocLangName(idx),
                palette,
            );
            let fb_inp = spawn_text_input(
                commands,
                lang.fallback.as_deref().unwrap_or(""),
                SettingsFieldKey::LocLangFallback(idx),
                palette,
            );
            let rm_btn = commands
                .spawn_scene(bsn! {
                    @PetalsToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::Trash2, 12.0)} },
                        @variant: PetalsButtonVariant::Plain,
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
        );
        let new_name = spawn_text_input(
            commands,
            &state.new_lang_name,
            SettingsFieldKey::NewLangName,
            palette,
        );
        let new_fb = spawn_text_input(
            commands,
            &state.new_lang_fallback,
            SettingsFieldKey::NewLangFallback,
            palette,
        );
        let add_btn = commands
            .spawn_scene(bsn! {
                @PetalsButton {
                    @caption: bsn! { @petals_caption("+ Add") },
                    @variant: PetalsButtonVariant::Normal,
                }
                on(on_add_lang_clicked)
            })
            .id();
        commands
            .entity(add_row)
            .add_children(&[new_id, new_name, new_fb, add_btn]);
        commands.entity(sec).add_child(add_row);
    }

}
