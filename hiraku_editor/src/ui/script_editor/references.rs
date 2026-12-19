use super::components::{
    CodeEditorReferenceRow, CodeEditorReferencesBackdrop, CodeEditorReferencesCloseBtn,
    CodeEditorReferencesHeader, CodeEditorReferencesList, CodeEditorReferencesPopup,
    CodeEditorReferencesScrollArea, CodeEditorReferencesTitle, CodeEditorSurface,
};
use super::explorer::{active_palette, jump_to_navigation_location};
use super::state::ScriptEditorState;
use crate::layout::WorkbenchWorkspaceTab;
use crate::model::EditorProject;
use crate::theme::ThemeManager;
use crate::ui::widgets::{DialogCloseReason, DialogCloseRequested, DialogShell, OverlayStack};
use bevy::feathers::constants::fonts;
use bevy::input_focus::{FocusCause, InputFocus};
use bevy::picking::cursor::EntityCursor;
use bevy::prelude::{
    AlignItems, AssetServer, BackgroundColor, BorderColor, BorderRadius, ButtonInput, Children,
    Color, Commands, CommandsSceneExt, Display, Entity, EntityEvent, FlexDirection, Font, FontSize,
    JustifyContent, KeyCode, MessageWriter, Node, On, Pickable, PointerButton, PointerOut,
    PointerOver, PointerPress, Query, Res, ResMut, ScrollPosition, Text, TextColor, TextFont,
    TextLayout, TextSpan, UiRect, With, Without, bsn, default, on, percent, px,
};
use bevy::text::{FontSource, FontSourceTemplate};
use bevy::window::{RequestRedraw, SystemCursorIcon};

// ---------------------------------------------------------------------------
// Floating / Modal Go to References Popup
// ---------------------------------------------------------------------------

pub(super) fn sync_references_dialog_shell(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    state: Res<ScriptEditorState>,
    mut q_shell: Query<&mut DialogShell, With<CodeEditorReferencesBackdrop>>,
) {
    let open = *workspace_tab == WorkbenchWorkspaceTab::Script && state.references_popup.open;
    if let Ok(mut shell) = q_shell.single_mut()
        && shell.open != open
    {
        shell.open = open;
    }
}

pub(super) fn on_references_dialog_close_requested(
    ev: On<DialogCloseRequested>,
    q_surface: Query<Entity, With<CodeEditorSurface>>,
    mut state: ResMut<ScriptEditorState>,
    mut focus: ResMut<InputFocus>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if state.references_popup.open {
        state.references_popup.close();
        state.references_popup_consumed_input = true;
        if ev.reason == DialogCloseReason::EscapeKey
            && let Ok(surface) = q_surface.single()
        {
            focus.set(surface, FocusCause::Navigated);
        }
        redraw.write(RequestRedraw);
    }
}

pub(super) fn on_references_backdrop_press(
    mut press: On<PointerPress>,
    q_backdrop: Query<Entity, With<CodeEditorReferencesBackdrop>>,
    mut commands: Commands,
) {
    if press.button == PointerButton::Primary
        && let Ok(entity) = q_backdrop.single()
    {
        commands.trigger(DialogCloseRequested {
            entity,
            reason: DialogCloseReason::BackdropClick,
        });
        press.propagate(false);
    }
}

pub(super) fn on_references_card_press(mut press: On<PointerPress>) {
    // Stop clicks inside the popup card from bubbling up to the backdrop dismiss handler.
    press.propagate(false);
}

pub(super) fn on_references_close_over(
    over: On<PointerOver>,
    theme_mgr: Option<Res<ThemeManager>>,
    mut q_bg: Query<&mut BackgroundColor, With<CodeEditorReferencesCloseBtn>>,
) {
    if let Ok(mut bg) = q_bg.get_mut(over.event_target()) {
        bg.0 = active_palette(theme_mgr.as_deref()).row_hover;
    }
}

pub(super) fn on_references_close_out(
    out: On<PointerOut>,
    mut q_bg: Query<&mut BackgroundColor, With<CodeEditorReferencesCloseBtn>>,
) {
    if let Ok(mut bg) = q_bg.get_mut(out.event_target()) {
        bg.0 = Color::NONE;
    }
}

pub(super) fn on_references_close_press(
    mut press: On<PointerPress>,
    q_backdrop: Query<Entity, With<CodeEditorReferencesBackdrop>>,
    mut commands: Commands,
) {
    if press.button == PointerButton::Primary
        && let Ok(entity) = q_backdrop.single()
    {
        commands.trigger(DialogCloseRequested {
            entity,
            reason: DialogCloseReason::CloseButton,
        });
        press.propagate(false);
    }
}

pub(super) fn on_reference_row_over(
    over: On<PointerOver>,
    theme_mgr: Option<Res<ThemeManager>>,
    state: Res<ScriptEditorState>,
    mut q_row: Query<(&CodeEditorReferenceRow, &mut BackgroundColor)>,
) {
    if let Ok((row, mut bg)) = q_row.get_mut(over.event_target()) {
        let palette = active_palette(theme_mgr.as_deref());
        bg.0 = if row.0 == state.references_popup.selected {
            palette.row_selected_bg
        } else {
            palette.row_hover
        };
    }
}

pub(super) fn on_reference_row_out(
    out: On<PointerOut>,
    theme_mgr: Option<Res<ThemeManager>>,
    state: Res<ScriptEditorState>,
    mut q_row: Query<(&CodeEditorReferenceRow, &mut BackgroundColor)>,
) {
    if let Ok((row, mut bg)) = q_row.get_mut(out.event_target()) {
        let palette = active_palette(theme_mgr.as_deref());
        bg.0 = if row.0 == state.references_popup.selected {
            palette.row_selected_bg
        } else {
            Color::NONE
        };
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn on_reference_row_press(
    mut press: On<PointerPress>,
    q_row: Query<&CodeEditorReferenceRow>,
    q_surface: Query<Entity, With<CodeEditorSurface>>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ScriptEditorState>,
    mut focus: ResMut<InputFocus>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(row) = q_row.get(press.event_target()) else {
        return;
    };
    if let Some(loc) = state.references_popup.references.get(row.0).cloned() {
        jump_to_navigation_location(&mut state, &mut project, &loc);
        if let Ok(surface) = q_surface.single() {
            focus.set(surface, FocusCause::Pressed);
        }
        redraw.write(RequestRedraw);
    }
    press.propagate(false);
}

/// Splits a trimmed preview line into `(before, matched, after)` around `symbol_name` so the
/// References Popup can highlight the matched symbol token inside the code preview.
pub(super) fn split_preview_match<'a>(preview: &'a str, symbol_name: &str) -> (&'a str, &'a str, &'a str) {
    let needle = symbol_name.trim();
    if needle.is_empty() {
        return (preview, "", "");
    }
    let candidate = if preview.contains(needle) {
        needle
    } else if let Some(stripped) = needle.strip_prefix('@')
        && !stripped.is_empty()
        && preview.contains(stripped)
    {
        stripped
    } else if let Some(leaf) = needle.rsplit('.').next()
        && !leaf.is_empty()
        && preview.contains(leaf)
    {
        leaf
    } else {
        return (preview, "", "");
    };

    // Prefer an identifier-boundary match when possible.
    let mut best_idx = None;
    let mut search_from = 0usize;
    while let Some(rel) = preview[search_from..].find(candidate) {
        let idx = search_from + rel;
        let end = idx + candidate.len();
        let left_ok = idx == 0
            || preview[..idx]
                .chars()
                .next_back()
                .is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
        let right_ok = end == preview.len()
            || preview[end..]
                .chars()
                .next()
                .is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
        if left_ok && right_ok {
            best_idx = Some(idx);
            break;
        }
        if best_idx.is_none() {
            best_idx = Some(idx);
        }
        search_from = end;
    }

    match best_idx {
        Some(idx) => (
            &preview[..idx],
            &preview[idx..idx + candidate.len()],
            &preview[idx + candidate.len()..],
        ),
        None => (preview, "", ""),
    }
}

/// Handles keyboard navigation inside the Go to References modal (`ArrowUp`, `ArrowDown`, `Enter`).
/// Wheel scrolling is routed via `ScrollContainer` (`On<PointerScroll>`) on
/// `CodeEditorReferencesScrollArea`, and Escape priority is coordinated via `OverlayStack` ->
/// `DialogShell` (with a direct fallback for headless unit tests without `EditorWidgetsPlugin`).
#[allow(clippy::too_many_arguments)]
pub(super) fn handle_references_popup_input(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    keys: Res<ButtonInput<KeyCode>>,
    overlays: Option<Res<OverlayStack>>,
    q_surface: Query<Entity, With<CodeEditorSurface>>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ScriptEditorState>,
    mut focus: ResMut<InputFocus>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if *workspace_tab != WorkbenchWorkspaceTab::Script || !state.references_popup.open {
        return;
    }

    // Prevent any keystroke handled while the modal is open (including `Enter`/`Escape` that
    // close it and refocus `CodeEditorSurface`) from leaking into the code editor on this frame.
    state.references_popup_consumed_input = true;

    if overlays.is_none() && keys.just_pressed(KeyCode::Escape) {
        state.references_popup.close();
        if let Ok(surface) = q_surface.single() {
            focus.set(surface, FocusCause::Navigated);
        }
        redraw.write(RequestRedraw);
        return;
    }
    if keys.just_pressed(KeyCode::ArrowDown) {
        state.references_popup.select_next();
        redraw.write(RequestRedraw);
        return;
    }
    if keys.just_pressed(KeyCode::ArrowUp) {
        state.references_popup.select_prev();
        redraw.write(RequestRedraw);
        return;
    }
    if keys.just_pressed(KeyCode::Enter) || keys.just_pressed(KeyCode::NumpadEnter) {
        if let Some(loc) = state.references_popup.selected_location().cloned() {
            jump_to_navigation_location(&mut state, &mut project, &loc);
            if let Ok(surface) = q_surface.single() {
                focus.set(surface, FocusCause::Navigated);
            }
            redraw.write(RequestRedraw);
        }
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(super) fn rebuild_code_references_popup(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    theme_mgr: Option<Res<ThemeManager>>,
    asset_server: Res<AssetServer>,
    mut state: ResMut<ScriptEditorState>,
    mut q_backdrop: Query<
        (&mut Node, &mut BackgroundColor),
        (
            With<CodeEditorReferencesBackdrop>,
            Without<CodeEditorReferencesPopup>,
            Without<CodeEditorReferencesHeader>,
        ),
    >,
    mut q_card: Query<
        (&mut BackgroundColor, &mut BorderColor),
        (
            With<CodeEditorReferencesPopup>,
            Without<CodeEditorReferencesBackdrop>,
            Without<CodeEditorReferencesHeader>,
        ),
    >,
    mut q_header: Query<
        (&mut BackgroundColor, &mut BorderColor),
        (
            With<CodeEditorReferencesHeader>,
            Without<CodeEditorReferencesBackdrop>,
            Without<CodeEditorReferencesPopup>,
        ),
    >,
    mut q_title: Query<(&mut Text, &mut TextColor), With<CodeEditorReferencesTitle>>,
    mut q_scroll: Query<&mut ScrollPosition, With<CodeEditorReferencesScrollArea>>,
    q_list: Query<Entity, With<CodeEditorReferencesList>>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if !state.references_popup.dirty {
        return;
    }
    state.references_popup.dirty = false;

    let Ok((mut backdrop_node, mut backdrop_bg)) = q_backdrop.single_mut() else {
        return;
    };
    let Ok(list_ent) = q_list.single() else {
        return;
    };
    commands.entity(list_ent).despawn_children();

    if *workspace_tab != WorkbenchWorkspaceTab::Script || !state.references_popup.open {
        backdrop_node.display = Display::None;
        return;
    }

    let palette = active_palette(theme_mgr.as_deref());
    backdrop_node.display = Display::Flex;
    backdrop_bg.0 = if palette.is_dark {
        Color::srgba(0.02, 0.03, 0.05, 0.48)
    } else {
        Color::srgba(0.10, 0.14, 0.22, 0.24)
    };
    if let Ok((mut card_bg, mut card_border)) = q_card.single_mut() {
        card_bg.0 = palette.panel_bg;
        *card_border = BorderColor::all(palette.row_selected_border);
    }
    if let Ok((mut header_bg, mut header_border)) = q_header.single_mut() {
        header_bg.0 = palette.panel_header_bg;
        *header_border = BorderColor::all(palette.panel_border);
    }
    if let Ok((mut title_text, mut title_col)) = q_title.single_mut() {
        let sym = if state.references_popup.symbol_name.is_empty() {
            "symbol"
        } else {
            state.references_popup.symbol_name.as_str()
        };
        title_text.0 = format!(
            "References: {sym} ({})",
            state.references_popup.references.len()
        );
        title_col.0 = palette.text_primary;
    }
    if let Ok(mut scroll) = q_scroll.single_mut() {
        if state.references_popup.selected == 0 {
            scroll.y = 0.0;
        }
    }

    let mono_font = FontSource::from(asset_server.load::<Font>(fonts::MONO));
    let symbol_name = state.references_popup.symbol_name.clone();
    let selected_idx = state.references_popup.selected;
    let loc_col = palette.syn_module;
    let col_badge = palette.text_muted;
    let match_col = palette.syn_function;
    let preview_col = palette.text_primary;

    for (idx, r) in state.references_popup.references.iter().enumerate() {
        let is_selected = idx == selected_idx;
        let row_bg = if is_selected {
            palette.row_selected_bg
        } else {
            Color::NONE
        };
        let row_border = if is_selected {
            palette.row_selected_border
        } else {
            Color::NONE
        };
        let loc_label = format!("{}:{}", r.path, r.line);
        let col_label = format!("Col {}", r.column + 1);
        let (before, matched, after) = split_preview_match(&r.preview, &symbol_name);

        let row_ent = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    padding: UiRect::axes(px(10), px(6)),
                    row_gap: px(2),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(5)),
                }
                CodeEditorReferenceRow(idx)
                BackgroundColor({row_bg})
                BorderColor::all(row_border)
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_reference_row_over)
                on(on_reference_row_out)
                on(on_reference_row_press)
                Children [
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        column_gap: px(8),
                    }
                    Pickable::IGNORE
                    Children [
                        Text({loc_label})
                        TextLayout::no_wrap()
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(11.0),
                        }
                        TextColor({loc_col})
                        Pickable::IGNORE
                        --
                        Text({col_label})
                        TextLayout::no_wrap()
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(10.0),
                        }
                        TextColor({col_badge})
                        Pickable::IGNORE
                    ]
                ]
            })
            .id();

        let preview_root = commands
            .spawn((
                Text::new(""),
                TextLayout::no_wrap(),
                TextFont {
                    font: mono_font.clone(),
                    font_size: FontSize::Px(11.0),
                    ..default()
                },
                TextColor(preview_col),
                Pickable::IGNORE,
            ))
            .id();

        if matched.is_empty() {
            let span_ent = commands
                .spawn((
                    TextSpan::new(r.preview.clone()),
                    TextFont {
                        font: mono_font.clone(),
                        font_size: FontSize::Px(11.0),
                        ..default()
                    },
                    TextColor(preview_col),
                    Pickable::IGNORE,
                ))
                .id();
            commands.entity(preview_root).add_child(span_ent);
        } else {
            for (part, col) in [
                (before, palette.text_muted),
                (matched, match_col),
                (after, palette.text_muted),
            ] {
                if part.is_empty() {
                    continue;
                }
                let span_ent = commands
                    .spawn((
                        TextSpan::new(part.to_string()),
                        TextFont {
                            font: mono_font.clone(),
                            font_size: FontSize::Px(11.0),
                            ..default()
                        },
                        TextColor(col),
                        Pickable::IGNORE,
                    ))
                    .id();
                commands.entity(preview_root).add_child(span_ent);
            }
        }

        commands.entity(row_ent).add_child(preview_root);
        commands.entity(list_ent).add_child(row_ent);
    }

    redraw.write(RequestRedraw);
}
