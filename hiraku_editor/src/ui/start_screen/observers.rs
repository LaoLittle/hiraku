use super::*;
use super::new_project_modal::create_new_project_from_hub;
use super::state::{
    HubNavItem, HubSearchInput, HubNewNameInput, HubNewLocationInput, HubNewCustomWidthInput,
    HubNewCustomHeightInput, HubProjectRow, HubStarButton, HubRemoveButton, ModalResolutionChip,
    active_palette,
};

// === Event Observers ===

pub(super) fn on_nav_item_press(
    mut press: On<PointerPress>,
    items: Query<&HubNavItem>,
    mut hub: ResMut<HubState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(&HubNavItem(tab)) = items.get(press.event_target()) {
        hub.tab = tab;
        hub.status_message = None;
        hub.bump();
        press.propagate(false);
    }
}

pub(super) fn on_nav_item_over(
    over: On<PointerOver>,
    hub: Res<HubState>,
    theme: Option<Res<ThemeManager>>,
    mut q: Query<(&HubNavItem, &mut BackgroundColor)>,
) {
    if let Ok((&HubNavItem(tab), mut bg)) = q.get_mut(over.event_target())
        && hub.tab != tab
    {
        let palette = active_palette(theme.as_deref());
        bg.0 = palette.hub_sidebar_hover;
    }
}

pub(super) fn on_nav_item_out(
    out: On<PointerOut>,
    hub: Res<HubState>,
    theme: Option<Res<ThemeManager>>,
    mut q: Query<(&HubNavItem, &mut BackgroundColor)>,
) {
    if let Ok((&HubNavItem(tab), mut bg)) = q.get_mut(out.event_target()) {
        let palette = active_palette(theme.as_deref());
        bg.0 = if hub.tab == tab {
            palette.hub_sidebar_active
        } else {
            Color::NONE
        };
    }
}

pub(super) fn on_hub_search_changed(
    _: On<TextEditChange>,
    q_input: Single<&EditableText, With<HubSearchInput>>,
    mut hub: ResMut<HubState>,
) {
    let next = q_input.value().to_string();
    if hub.search_query != next {
        hub.search_query = next;
        hub.bump();
    }
}

pub(super) fn on_import_project_clicked(
    _: On<Activate>,
    hub: Res<HubState>,
    mut file_dialog: MessageWriter<OpenFileDialogRequest>,
) {
    file_dialog.write(OpenFileDialogRequest {
        title: "Import Hiraku Project Folder".to_string(),
        mode: FileDialogMode::PickFolder,
        initial_dir: hub
            .config
            .default_projects_dir
            .is_dir()
            .then(|| hub.config.default_projects_dir.clone()),
        filters: Vec::new(),
        purpose: FileDialogPurpose::HubImportProject,
    });
}

pub(super) fn on_open_new_modal_clicked(_: On<Activate>, mut hub: ResMut<HubState>) {
    hub.open_new_modal();
}

pub(super) fn on_close_new_modal_clicked(_: On<Activate>, mut hub: ResMut<HubState>) {
    hub.new_modal_open = false;
    hub.status_message = None;
    hub.bump();
}

pub(super) fn on_new_name_changed(
    _: On<TextEditChange>,
    q_input: Single<&EditableText, With<HubNewNameInput>>,
    mut hub: ResMut<HubState>,
) {
    let next = q_input.value().to_string();
    if hub.new_name != next {
        hub.new_name = next;
        hub.status_message = None;
        hub.bump();
    }
}

pub(super) fn on_browse_new_location_clicked(
    _: On<Activate>,
    hub: Res<HubState>,
    mut file_dialog: MessageWriter<OpenFileDialogRequest>,
) {
    let initial_dir = if hub.new_location.is_dir() {
        Some(hub.new_location.clone())
    } else {
        hub.new_location
            .parent()
            .filter(|p| p.is_dir())
            .map(Path::to_path_buf)
    };
    file_dialog.write(OpenFileDialogRequest {
        title: "Choose Parent Directory for New Project".to_string(),
        mode: FileDialogMode::PickFolder,
        initial_dir,
        filters: Vec::new(),
        purpose: FileDialogPurpose::HubNewProjectParent,
    });
}

pub(super) fn on_new_location_changed(
    _: On<TextEditChange>,
    q_input: Single<&EditableText, With<HubNewLocationInput>>,
    mut hub: ResMut<HubState>,
) {
    let raw = q_input.value().to_string();
    let next = PathBuf::from(raw.trim());
    if !next.as_os_str().is_empty() && hub.new_location != next {
        hub.new_location = next;
        hub.status_message = None;
        hub.bump();
    }
}

pub(super) fn on_new_custom_w_changed(
    _: On<TextEditChange>,
    q_input: Single<&EditableText, With<HubNewCustomWidthInput>>,
    mut hub: ResMut<HubState>,
) {
    let digits: String = q_input.value().chars().filter(|c| c.is_ascii_digit()).collect();
    if hub.new_custom_w != digits {
        hub.new_custom_w = digits;
        if let Ok(dims) = validate_canvas_dimensions(&hub.new_custom_w, &hub.new_custom_h) {
            hub.new_canvas = dims;
        }
        hub.status_message = None;
        hub.bump();
    }
}

pub(super) fn on_new_custom_h_changed(
    _: On<TextEditChange>,
    q_input: Single<&EditableText, With<HubNewCustomHeightInput>>,
    mut hub: ResMut<HubState>,
) {
    let digits: String = q_input.value().chars().filter(|c| c.is_ascii_digit()).collect();
    if hub.new_custom_h != digits {
        hub.new_custom_h = digits;
        if let Ok(dims) = validate_canvas_dimensions(&hub.new_custom_w, &hub.new_custom_h) {
            hub.new_canvas = dims;
        }
        hub.status_message = None;
        hub.bump();
    }
}

pub(super) fn on_modal_resolution_press(
    mut press: On<PointerPress>,
    chips: Query<&ModalResolutionChip>,
    mut hub: ResMut<HubState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(&ModalResolutionChip(preset)) = chips.get(press.event_target()) {
        hub.new_canvas_preset = preset;
        if let Some(dims) = preset.dimensions() {
            hub.new_canvas = dims;
            hub.new_custom_w = dims.0.to_string();
            hub.new_custom_h = dims.1.to_string();
        } else {
            hub.pending_custom_canvas_seed = true;
        }
        hub.status_message = None;
        hub.bump();
        press.propagate(false);
    }
}

pub(super) fn on_confirm_create_project_clicked(
    _: On<Activate>,
    mut hub: ResMut<HubState>,
    mut open_writer: MessageWriter<OpenProjectRequest>,
) {
    create_new_project_from_hub(&mut hub, &mut open_writer);
}

pub(super) fn on_project_row_press(
    mut press: On<PointerPress>,
    rows: Query<&HubProjectRow>,
    mut hub: ResMut<HubState>,
    mut open_writer: MessageWriter<OpenProjectRequest>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(row) = rows.get(press.event_target()) {
        press.propagate(false);
        if !row.exists {
            hub.set_error(format!(
                "Project directory not found on disk: {}",
                row.path.display()
            ));
            return;
        }
        open_writer.write(OpenProjectRequest {
            dir: row.path.clone(),
            initial_script: None,
        });
    }
}

pub(super) fn on_project_row_over(
    over: On<PointerOver>,
    theme: Option<Res<ThemeManager>>,
    mut q: Query<&mut BackgroundColor, With<HubProjectRow>>,
) {
    if let Ok(mut bg) = q.get_mut(over.event_target()) {
        let palette = active_palette(theme.as_deref());
        bg.0 = palette.hub_row_hover;
    }
}

pub(super) fn on_project_row_out(
    out: On<PointerOut>,
    mut q: Query<&mut BackgroundColor, With<HubProjectRow>>,
) {
    if let Ok(mut bg) = q.get_mut(out.event_target()) {
        bg.0 = Color::NONE;
    }
}

pub(super) fn on_star_button_press(
    mut press: On<PointerPress>,
    btns: Query<&HubStarButton>,
    mut hub: ResMut<HubState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(HubStarButton(path)) = btns.get(press.event_target()) {
        let p = path.clone();
        hub.config.toggle_star(&p);
        let _ = hub.config.save();
        hub.bump();
        press.propagate(false);
    }
}

pub(super) fn on_remove_button_press(
    mut press: On<PointerPress>,
    btns: Query<&HubRemoveButton>,
    mut hub: ResMut<HubState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(HubRemoveButton(path)) = btns.get(press.event_target()) {
        let p = path.clone();
        hub.config.remove_project(&p);
        let _ = hub.config.save();
        hub.bump();
        press.propagate(false);
    }
}

pub fn on_settings_browse_dir_clicked(
    _: On<Activate>,
    hub: Res<HubState>,
    mut file_dialog: MessageWriter<OpenFileDialogRequest>,
) {
    file_dialog.write(OpenFileDialogRequest {
        title: tr("settings.default_projects_dir"),
        mode: FileDialogMode::PickFolder,
        initial_dir: hub
            .config
            .default_projects_dir
            .is_dir()
            .then(|| hub.config.default_projects_dir.clone()),
        filters: Vec::new(),
        purpose: FileDialogPurpose::HubDefaultProjectsDir,
    });
}

pub fn on_settings_language_press(
    mut press: On<PointerPress>,
    chips: Query<&SettingsLanguageChip>,
    mut hub: ResMut<HubState>,
    mut lang_state: ResMut<LanguageState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(&SettingsLanguageChip(lang)) = chips.get(press.event_target()) {
        hub.config.language = lang.code().to_string();
        let _ = hub.config.save();
        lang_state.set(lang);
        hub.bump();
        press.propagate(false);
    }
}

pub fn on_settings_theme_press(
    mut press: On<PointerPress>,
    chips: Query<&SettingsThemeChip>,
    mut hub: ResMut<HubState>,
    mut theme_mgr: ResMut<ThemeManager>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(&SettingsThemeChip(pref)) = chips.get(press.event_target()) {
        hub.config.theme = pref;
        let _ = hub.config.save();
        theme_mgr.set_preference(pref);
        hub.bump();
        press.propagate(false);
    }
}

pub fn on_settings_word_wrap_press(
    mut press: On<PointerPress>,
    mut hub: ResMut<HubState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    hub.config.code_word_wrap = !hub.config.code_word_wrap;
    let _ = hub.config.save();
    hub.bump();
    press.propagate(false);
}

pub(super) fn on_theme_card_over(
    over: On<PointerOver>,
    hub: Res<HubState>,
    theme: Option<Res<ThemeManager>>,
    mut q: Query<(&SettingsThemeChip, &mut BackgroundColor, &mut BorderColor)>,
) {
    if let Ok((&SettingsThemeChip(pref), mut bg, mut border)) = q.get_mut(over.event_target())
        && hub.config.theme != pref
    {
        let palette = active_palette(theme.as_deref());
        bg.0 = palette.row_hover;
        *border = BorderColor::all(palette.field_assigned_border);
    }
}

pub(super) fn on_theme_card_out(
    out: On<PointerOut>,
    hub: Res<HubState>,
    theme: Option<Res<ThemeManager>>,
    mut q: Query<(&SettingsThemeChip, &mut BackgroundColor, &mut BorderColor)>,
) {
    if let Ok((&SettingsThemeChip(pref), mut bg, mut border)) = q.get_mut(out.event_target())
        && hub.config.theme != pref
    {
        let palette = active_palette(theme.as_deref());
        bg.0 = palette.graph_port_bg;
        *border = BorderColor::all(palette.panel_border);
    }
}
