use super::state::{
    InspectorState, InspectorTab, OpenFullProjectSettingsBtn, OpenProjectScriptRow,
};
use crate::icons;
use crate::icons::Icon;
use crate::model::EditorProject;
use crate::model::project::OpenProjectSettingsRequest;
use crate::theme::colors;
use bevy::feathers::constants::fonts;
use bevy::picking::cursor::EntityCursor;
use bevy::prelude::*;
use bevy::text::FontSourceTemplate;
use bevy::window::{RequestRedraw, SystemCursorIcon};

fn on_project_script_press(
    mut press: On<PointerPress>,
    rows: Query<&OpenProjectScriptRow>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<InspectorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(row) = rows.get(press.event_target()) {
        project.open_script(&row.path);
        state.tab = InspectorTab::Command;
        press.propagate(false);
    }
}

#[derive(Component, Clone, Copy, Default)]
struct ProjectCanvasSizePresetBtn(u32, u32);

#[derive(Component, Clone, Default)]
struct ProjectStartupScriptBtn(String);

fn on_project_canvas_size_press(
    mut press: On<PointerPress>,
    q: Query<&ProjectCanvasSizePresetBtn>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(preset) = q.get(press.event_target()) {
        if let Err(err) = project.update_project_canvas_size(preset.0, preset.1) {
            project.log_error(err);
        }
        press.propagate(false);
    }
}

fn on_project_startup_script_press(
    mut press: On<PointerPress>,
    q: Query<&ProjectStartupScriptBtn>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(btn) = q.get(press.event_target()) {
        if let Err(err) = project.update_project_startup_script(&btn.0) {
            project.log_error(err);
        }
        press.propagate(false);
    }
}

fn on_open_full_project_settings_press(
    mut press: On<PointerPress>,
    mut open_settings: MessageWriter<OpenProjectSettingsRequest>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    open_settings.write(OpenProjectSettingsRequest);
    redraw.write(RequestRedraw);
    press.propagate(false);
}

pub(super) fn spawn_project_overview(
    commands: &mut Commands,
    parent: Entity,
    project: &EditorProject,
) {
    let mut header_info = format!(
        "Workspace: {}\nAssets: {}\nResolution: {}×{}  |  Startup: {}\nScripts: {}  |  Textures: {}  |  Audio: {}",
        project.workspace_root.display(),
        project.root.display(),
        project.canvas_size.0,
        project.canvas_size.1,
        project.startup_script,
        project.documents.len(),
        project.assets.textures.len(),
        project.assets.audio.len(),
    );
    if let Some(icon) = &project.settings_icon {
        header_info.push_str(&format!("\nIcon: {icon}"));
    }
    if !project.metadata.author.is_empty() {
        header_info.push_str(&format!("\nAuthor: {}", project.metadata.author));
    }
    if !project.metadata.description.is_empty() {
        header_info.push_str(&format!("\nDescription: {}", project.metadata.description));
    }
    let summary = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                min_width: px(0),
                padding: UiRect::all(px(8)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(5)),
                overflow: Overflow::clip(),
            }
            BackgroundColor({colors::GRAPH_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Text({header_info})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(11.0),
                }
                TextColor({colors::TEXT_PRIMARY})
                TextLayout { linebreak: LineBreak::AnyCharacter }
            ]
        })
        .id();
    commands.entity(parent).add_child(summary);

    // Interactive Project Settings (Canvas Size & Startup Script)
    let settings_card = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(8)),
                row_gap: px(7),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(5)),
            }
            BackgroundColor({colors::TOOLBAR_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Text("Project Settings")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(11.5),
                }
                TextColor({colors::TEXT_PRIMARY})
            ]
        })
        .id();

    let res_label = commands
        .spawn_scene(bsn! {
            Text("Canvas Resolution")
            TextFont {
                font: FontSourceTemplate::Handle(fonts::BOLD),
                font_size: FontSize::Px(10.0),
            }
            TextColor({colors::TEXT_MUTED})
        })
        .id();
    commands.entity(settings_card).add_child(res_label);

    let res_row = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            column_gap: px(4),
            ..default()
        })
        .id();
    for (w, h, lbl) in [
        (1280u32, 720u32, "1280×720"),
        (1920u32, 1080u32, "1920×1080"),
        (1600u32, 900u32, "1600×900"),
    ] {
        let active = project.canvas_size == (w, h);
        let pill = commands
            .spawn_scene(bsn! {
                Node {
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    height: px(24),
                    display: Display::Flex,
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                ProjectCanvasSizePresetBtn(w, h)
                BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG.with_alpha(0.45) }})
                BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_project_canvas_size_press)
                Children [
                    Text({lbl})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(res_row).add_child(pill);
    }
    commands.entity(settings_card).add_child(res_row);

    let startup_label = commands
        .spawn_scene(bsn! {
            Text("Startup Script")
            TextFont {
                font: FontSourceTemplate::Handle(fonts::BOLD),
                font_size: FontSize::Px(10.0),
            }
            TextColor({colors::TEXT_MUTED})
        })
        .id();
    commands.entity(settings_card).add_child(startup_label);

    let startup_row = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Wrap,
            column_gap: px(4),
            row_gap: px(4),
            ..default()
        })
        .id();
    for (path, doc) in &project.documents {
        if doc.is_ui_script || path.contains('/') {
            continue;
        }
        let active = project.startup_script == *path;
        let lbl = path.clone();
        let pill = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(7), px(3)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                ProjectStartupScriptBtn({path.clone()})
                BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG.with_alpha(0.45) }})
                BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_project_startup_script_press)
                Children [
                    Text({lbl})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(startup_row).add_child(pill);
    }
    commands.entity(settings_card).add_child(startup_row);

    let full_settings_btn = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                column_gap: px(6),
                padding: UiRect::axes(px(8), px(6)),
                margin: UiRect::top(px(4)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({colors::TAB_ACTIVE_BG})
            BorderColor::all(colors::TAB_ACTIVE_BORDER)
            OpenFullProjectSettingsBtn
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_open_full_project_settings_press)
            Children [
                @{icons::icon(Icon::Settings, 12.5, colors::TEXT_PRIMARY)}
                --
                Text("Edit Full Project Settings...")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(11.0),
                }
                TextColor({colors::TEXT_PRIMARY})
                Pickable::IGNORE
            ]
        })
        .id();
    commands.entity(settings_card).add_child(full_settings_btn);
    commands.entity(parent).add_child(settings_card);

    // Diagnostics section
    let err_count = project.error_count();
    let warn_count = project.warning_count();
    let diag_title = if warn_count > 0 && err_count == 0 {
        format!("Diagnostics (0 errors, {warn_count} warnings)")
    } else {
        format!("Diagnostics ({})", project.diagnostics.len())
    };
    let hdr_color = if err_count > 0 {
        colors::ERROR_RED
    } else if warn_count > 0 {
        colors::PAUSE_AMBER
    } else {
        colors::PLAY_GREEN
    };
    let diag_hdr = commands
        .spawn_scene(bsn! {
            Text({diag_title})
            TextFont {
                font: FontSourceTemplate::Handle(fonts::BOLD),
                font_size: FontSize::Px(12.0),
            }
            TextColor({hdr_color})
        })
        .id();
    commands.entity(parent).add_child(diag_hdr);

    for diag in project.diagnostics.iter().take(12) {
        let msg = format!("{}: {}", diag.display_location(), diag.message);
        let diag_path = diag.path.clone();
        let (glyph, accent, bg) = match diag.severity {
            crate::model::DiagnosticSeverity::Error => (
                Icon::CircleAlert,
                colors::ERROR_RED,
                Color::srgba(0.45, 0.14, 0.14, 0.35),
            ),
            crate::model::DiagnosticSeverity::Warning => (
                Icon::TriangleAlert,
                colors::PAUSE_AMBER,
                Color::srgba(0.45, 0.34, 0.08, 0.28),
            ),
            crate::model::DiagnosticSeverity::Info => (
                Icon::Info,
                colors::TEXT_MUTED,
                colors::GRAPH_PORT_BG.with_alpha(0.45),
            ),
        };
        let row = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::FlexStart,
                    column_gap: px(6),
                    padding: UiRect::all(px(6)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({bg})
                OpenProjectScriptRow { path: {diag_path} }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_project_script_press)
                Children [
                    @{icons::icon(glyph, 12.5, accent)}
                    --
                    Text({msg})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({accent})
                ]
            })
            .id();
        commands.entity(parent).add_child(row);
    }

    // Project scripts browser (filtered by search query and capped so 600-script projects stay instant)
    const MAX_PROJECT_SCRIPTS_SHOWN: usize = 80;
    let query = project.search_query.trim().to_ascii_lowercase();
    let matching: Vec<(&String, &crate::model::ScriptDocument)> = project
        .documents
        .iter()
        .filter(|(p, _)| query.is_empty() || p.to_ascii_lowercase().contains(&query))
        .collect();
    let total_matching = matching.len();
    let scripts_hdr = commands
        .spawn_scene(bsn! {
            Text({if query.is_empty() {
                format!("Project Scripts ({total_matching})")
            } else {
                format!("Project Scripts ({total_matching} matching)")
            }})
            TextFont {
                font: FontSourceTemplate::Handle(fonts::BOLD),
                font_size: FontSize::Px(12.0),
            }
            TextColor({colors::TEXT_PRIMARY})
        })
        .id();
    commands.entity(parent).add_child(scripts_hdr);

    for (path, doc) in matching.iter().take(MAX_PROJECT_SCRIPTS_SHOWN) {
        let active = project.active_tab.as_deref() == Some(path.as_str());
        let label = if doc.dirty {
            format!("{path} *")
        } else {
            (*path).clone()
        };
        let row = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(6),
                    padding: UiRect::axes(px(8), px(4)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({if active { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if active { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                OpenProjectScriptRow { path: {(*path).clone()} }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_project_script_press)
                Children [
                    @{icons::icon(
                        if project.is_ui_script(path) { Icon::LayoutPanelTop } else { Icon::FileText },
                        12.0,
                        if active { colors::GRAPH_NODE_SELECTED_BORDER } else { colors::TEXT_MUTED },
                    )}
                    --
                    Text({label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(11.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                ]
            })
            .id();
        commands.entity(parent).add_child(row);
    }

    if total_matching > MAX_PROJECT_SCRIPTS_SHOWN {
        let extra = total_matching - MAX_PROJECT_SCRIPTS_SHOWN;
        let more_note = commands
            .spawn_scene(bsn! {
                Text({format!("+{extra} more scripts — use the top Search bar to filter")})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(10.5),
                }
                TextColor({colors::TEXT_MUTED})
            })
            .id();
        commands.entity(parent).add_child(more_note);
    }
}
