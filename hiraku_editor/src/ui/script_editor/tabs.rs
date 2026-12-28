use super::components::{
    CodeEditorReadOnlyBanner, CodeEditorReadOnlyBannerIcon, CodeEditorReadOnlyBannerText,
    CodeEditorSurface, CodeEditorTabBtn, CodeEditorTabCloseBtn, CodeEditorTabsRow,
};
use super::explorer::active_palette;
use super::keyboard_ime::sync_edit_to_project;
use super::lsp::canonical_module_name;
use super::state::ScriptEditorState;
use super::template_support::overlay_template_highlights;
use crate::icons;
use crate::icons::Icon;
use crate::layout::WorkbenchWorkspaceTab;
use crate::model::EditorProject;
use crate::theme::{ThemeManager, colors};
use bevy::feathers::constants::fonts;
use bevy::input_focus::{FocusCause, InputFocus};
use bevy::picking::cursor::EntityCursor;
use bevy::prelude::{
    AlignItems, BackgroundColor, BorderColor, BorderRadius, Children, Color, Commands,
    CommandsSceneExt, Display, Entity, EntityEvent, FlexDirection, FontSize, JustifyContent,
    MessageWriter, Node, On, Pickable, PointerButton, PointerPress, Query, Res, ResMut, Text,
    TextColor, TextFont, TextLayout, UiRect, With, Without, bsn, on, px,
};
use bevy::text::FontSourceTemplate;
use bevy::window::{RequestRedraw, SystemCursorIcon};
use hiraku_lsp::{DocumentKind, is_builtin_uri};
use hiraku_script::format::FormatOptions;

// ---------------------------------------------------------------------------
// Yellow Read-Only Built-in Library Banner
// ---------------------------------------------------------------------------

#[allow(clippy::type_complexity)]
pub(super) fn sync_code_editor_readonly_banner(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    theme_mgr: Option<Res<ThemeManager>>,
    mut state: ResMut<ScriptEditorState>,
    mut q_banner: Query<
        (&mut Node, &mut BackgroundColor, &mut BorderColor),
        With<CodeEditorReadOnlyBanner>,
    >,
    mut q_icon: Query<
        &mut TextColor,
        (
            With<CodeEditorReadOnlyBannerIcon>,
            Without<CodeEditorReadOnlyBannerText>,
        ),
    >,
    mut q_text: Query<
        (&mut Text, &mut TextColor),
        (
            With<CodeEditorReadOnlyBannerText>,
            Without<CodeEditorReadOnlyBannerIcon>,
        ),
    >,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Ok((mut node, mut bg, mut border)) = q_banner.single_mut() else {
        return;
    };

    if *workspace_tab != WorkbenchWorkspaceTab::Script {
        node.display = Display::None;
        return;
    }

    if !state.banner_dirty {
        return;
    }
    state.banner_dirty = false;

    let Some((path, entry)) = state.active_entry() else {
        node.display = Display::None;
        return;
    };

    if !entry.read_only {
        node.display = Display::None;
        return;
    }

    let palette = active_palette(theme_mgr.as_deref());
    let (banner_bg, banner_border, banner_fg) = if palette.is_dark {
        (
            Color::srgb(0.32, 0.25, 0.06),
            Color::srgb(0.76, 0.58, 0.12),
            Color::srgb(1.0, 0.92, 0.62),
        )
    } else {
        (
            Color::srgb(0.996, 0.953, 0.780),
            Color::srgb(0.85, 0.65, 0.14),
            Color::srgb(0.42, 0.26, 0.02),
        )
    };

    node.display = Display::Flex;
    bg.0 = banner_bg;
    *border = BorderColor::all(banner_border);
    if let Ok(mut ic_col) = q_icon.single_mut() {
        ic_col.0 = banner_fg;
    }
    if let Ok((mut txt, mut txt_col)) = q_text.single_mut() {
        txt.0 = format!("Read-only built-in library ({path})");
        txt_col.0 = banner_fg;
    }
    redraw.write(RequestRedraw);
}

// ---------------------------------------------------------------------------
// Open Tabs Bar & Top Actions
// ---------------------------------------------------------------------------

pub(super) fn on_code_tab_press(
    mut press: On<PointerPress>,
    q: Query<&CodeEditorTabBtn>,
    q_surface: Query<Entity, With<CodeEditorSurface>>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ScriptEditorState>,
    mut focus: ResMut<InputFocus>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(tab) = q.get(press.event_target()) {
        let path = tab.file_path.clone();
        state.open_file(&project, &path, None);
        if !is_builtin_uri(&path) && project.documents.contains_key(&path) {
            project.open_script(&path);
        }
        if let Ok(surface) = q_surface.single() {
            focus.set(surface, FocusCause::Pressed);
        }
        press.propagate(false);
    }
}

pub(super) fn on_code_tab_close_press(
    mut press: On<PointerPress>,
    q: Query<&CodeEditorTabCloseBtn>,
    mut state: ResMut<ScriptEditorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(btn) = q.get(press.event_target()) {
        let path = btn.file_path.clone();
        state.close_tab(&path);
        press.propagate(false);
    }
}

pub(super) fn format_active_code_buffer(state: &mut ScriptEditorState, project: &mut EditorProject) {
    let Some(path) = state.active_file.clone() else {
        return;
    };
    if state.buffers.get(&path).is_some_and(|e| e.read_only) {
        return;
    }
    state.ensure_active_lsp_synced();
    match state.service.format(&path, FormatOptions::default()) {
        Ok(formatted) => {
            let mut changed_kind = None;
            if let Some(entry) = state.buffers.get_mut(&path)
                && entry.buffer.text() != formatted
            {
                entry.buffer.replace_all_text(&formatted, true);
                entry.dirty = true;
                changed_kind = Some(entry.kind);
            }
            if let Some(kind) = changed_kind {
                let updated = state.buffers[&path].buffer.text().to_string();
                let mod_name = (kind == DocumentKind::Hks)
                    .then(|| canonical_module_name(&path))
                    .flatten();
                let snap = state
                    .service
                    .update_for_editor(&path, kind, mod_name.as_deref(), &updated);
                let new_diags = snap.diagnostics.clone();
                let new_templates = snap.text_templates.clone();
                let new_inlay_hints = snap.inlay_hints.clone();
                let new_highlights = if kind == DocumentKind::Hks {
                    overlay_template_highlights(&updated, snap.highlights.clone(), &new_templates)
                } else {
                    snap.highlights.clone()
                };
                if let Some(entry) = state.buffers.get_mut(&path) {
                    entry.diagnostics = new_diags;
                    entry.highlights = new_highlights;
                    entry.text_templates = new_templates;
                    entry.set_synced_inlay_hints(new_inlay_hints);
                    entry.lsp_synced = true;
                    entry.diag_revision = entry.diag_revision.wrapping_add(1);
                    if kind == DocumentKind::Hks {
                        sync_edit_to_project(project, &path, &updated);
                        entry.project_synced = true;
                        entry.synced_project_revision = project.revision;
                    }
                }
                if kind == DocumentKind::Hks {
                    state.indexed_project_revision = project.revision;
                }
                state.pending_lsp_refresh = None;
                state.completion.close();
                state.reset_caret_blink();
                state.tabs_dirty = true;
                state.tree_dirty = true;
                state.content_dirty = true;
                state.overlay_dirty = true;
                state.completion_dirty = true;
            }
        }
        Err(err) => {
            project.log_warn(format!("Format skipped ({path}): {err}"));
        }
    }
}

pub(super) fn rebuild_code_editor_tabs(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    theme_mgr: Option<Res<ThemeManager>>,
    mut state: ResMut<ScriptEditorState>,
    q_tabs: Query<Entity, With<CodeEditorTabsRow>>,
    mut commands: Commands,
) {
    if *workspace_tab != WorkbenchWorkspaceTab::Script || !state.tabs_dirty {
        return;
    }
    let Ok(row_ent) = q_tabs.single() else {
        return;
    };
    state.tabs_dirty = false;
    commands.entity(row_ent).despawn_children();
    let palette = active_palette(theme_mgr.as_deref());

    for path in state.open_tabs.clone() {
        let active = state.active_file.as_deref() == Some(path.as_str());
        let read_only = state
            .buffers
            .get(&path)
            .is_some_and(|b| b.read_only);
        let dirty = !read_only && state.buffers.get(&path).is_some_and(|b| b.dirty);
        let label = path.rsplit('/').next().unwrap_or(&path).to_string();
        let bg = if active {
            palette.tab_active_bg
        } else {
            palette.tab_inactive_bg
        };
        let border = if active {
            palette.tab_active_border
        } else {
            palette.panel_border
        };
        let text_col = if active {
            palette.text_primary
        } else {
            palette.text_muted
        };
        let lock_col = if palette.is_dark {
            Color::srgb(0.95, 0.78, 0.28)
        } else {
            Color::srgb(0.68, 0.45, 0.04)
        };
        let tab_path = path.clone();
        let close_path = path.clone();

        let tab = commands
            .spawn_scene(bsn! {
                Node {
                    height: px(22),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    padding: UiRect::horizontal(px(7)),
                    column_gap: px(5),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                    flex_shrink: 0.0,
                }
                CodeEditorTabBtn { file_path: {tab_path} }
                BackgroundColor({bg})
                BorderColor::all(border)
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_code_tab_press)
                Children [
                    Node {
                        display: {if read_only { Display::Flex } else { Display::None }},
                        align_items: AlignItems::Center,
                    }
                    Pickable::IGNORE
                    Children [
                        @{icons::icon(Icon::Lock, 10.5, lock_col)}
                    ]
                    --
                    Text({label})
                    TextLayout::no_wrap()
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({text_col})
                    Pickable::IGNORE
                    --
                    Node {
                        width: px(6),
                        height: px(6),
                        border_radius: BorderRadius::all(px(3)),
                        display: {if dirty { Display::Flex } else { Display::None }},
                    }
                    BackgroundColor({colors::DIRTY_DOT})
                    Pickable::IGNORE
                    --
                    Node {
                        width: px(14),
                        height: px(14),
                        justify_content: JustifyContent::Center,
                        align_items: AlignItems::Center,
                        border_radius: BorderRadius::all(px(3)),
                    }
                    CodeEditorTabCloseBtn { file_path: {close_path} }
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_code_tab_close_press)
                    Children [
                        @{icons::icon(Icon::X, 10.0, palette.text_muted)}
                    ]
                ]
            })
            .id();
        commands.entity(row_ent).add_child(tab);
    }
}
