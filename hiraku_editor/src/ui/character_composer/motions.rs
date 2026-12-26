use super::components::{
    ComposerConditionalSection, ComposerDynamicContainer, ComposerDynamicLabel, ComposerInputKind,
    ComposerOverrideRole, ComposerScalarRole, DeleteMotionAction, DeleteTransitionAction,
    PickMotionClipAction, PickTransClipAction, PickTransFromAction, PickTransToAction,
    SelectMotionForEditAction, ToggleDefaultMotionAction,
};
use super::scene::{
    compact_input_scene, mini_label, override_bar_scene, revert_btn_scene, scalar_slot_scene,
};
use super::state::{CharacterComposerState, ComposerDialogAction};
use crate::icons::{self, Icon};
use crate::layout::Tooltip;
use crate::model::EditorProject;
use crate::model::asset_import::list_project_video_clips;
use crate::model::character_doc::{ActorKind, CharacterDocument};
use crate::theme::colors;
use crate::ui::character_preview::CharacterPreviewState;
use crate::ui::file_dialog::{
    FileDialogFilter, FileDialogMode, FileDialogPurpose, OpenFileDialogRequest,
};
use bevy::feathers::constants::fonts;
use bevy::picking::cursor::EntityCursor;
use bevy::prelude::*;
use bevy::text::FontSourceTemplate;
use bevy::ui_widgets::Activate;
use bevy::window::{RequestRedraw, SystemCursorIcon};
use hiraku_petals::{PetalsButton, PetalsButtonVariant, PetalsToolButton, petals_caption};

pub(super) fn motions_pane_scene() -> impl Scene {
    bsn! {
        Node {
            width: percent(100),
            display: Display::None,
            flex_direction: FlexDirection::Column,
            row_gap: px(10),
        }
        ComposerConditionalSection::MotionsPane
        Children [
            // Default Fade settings row (PetalsScalarInput + 2px Override bar + Revert)
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(6),
            }
            Children [
                @{override_bar_scene(ComposerOverrideRole::DefaultFadeMs)}
                --
                @{mini_label("Default Fade")}
                --
                @{scalar_slot_scene(ComposerScalarRole::DefaultFadeMs, Some(92.0))}
                --
                @{revert_btn_scene(ComposerOverrideRole::DefaultFadeMs, "Revert default fade override (180ms default)")}
            ]
            --
            // Add / Edit Motion card
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(8)),
                row_gap: px(6),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(5)),
            }
            BackgroundColor({colors::TOOLBAR_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                }
                Children [
                    Text("ADD / EDIT MOTION")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                    --
                    Node {
                        display: Display::None,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                    }
                    ComposerConditionalSection::VideoMotionImportRow
                    Children [
                        @PetalsToolButton {
                            @caption: bsn! { @petals_caption("+ Import Video Clip") },
                            @variant: PetalsButtonVariant::Normal,
                        }
                        Tooltip("Import a .webm or .mp4 clip into movies/actors/")
                        on(on_import_video_motion_clip_clicked)
                    ]
                ]
                --
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(5),
                }
                Children [
                    @{mini_label("ID")}
                    --
                    @{compact_input_scene(ComposerInputKind::MotionId, Some(92.0))}
                    --
                    @{mini_label("Clip")}
                    --
                    @{compact_input_scene(ComposerInputKind::MotionClip, None)}
                ]
                --
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    column_gap: px(3),
                    row_gap: px(3),
                }
                ComposerDynamicContainer::MotionsClipQuickList
                --
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    column_gap: px(4),
                }
                Children [
                    Node {
                        height: px(22),
                        padding: UiRect::horizontal(px(6)),
                        display: Display::Flex,
                        align_items: AlignItems::Center,
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({colors::PANEL_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_toggle_motion_looped_press)
                    Children [
                        Text("Loop: On")
                        ComposerDynamicLabel::MotionLooped
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(9.5),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                    ]
                    --
                    @{mini_label("Spd")}
                    --
                    @{scalar_slot_scene(ComposerScalarRole::MotionSpeed, Some(64.0))}
                    --
                    Node {
                        height: px(22),
                        padding: UiRect::horizontal(px(6)),
                        display: Display::Flex,
                        align_items: AlignItems::Center,
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({colors::PANEL_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    Tooltip("Cycle packed alpha-matte video layout: Auto / Vertical / Horizontal")
                    on(on_cycle_motion_layout_press)
                    Children [
                        Text("Matte: Auto")
                        ComposerDynamicLabel::MotionLayout
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(9.5),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                    ]
                    --
                    @PetalsButton {
                        @caption: bsn! { @petals_caption("Apply") },
                        @variant: PetalsButtonVariant::Primary,
                    }
                    on(on_save_motion_clicked)
                ]
            ]
            --
            // Declared Motions List
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(4),
            }
            ComposerDynamicContainer::MotionsList
            --
            // Transitions (From -> To -> Clip) card
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(8)),
                row_gap: px(6),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(5)),
            }
            BackgroundColor({colors::TOOLBAR_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                }
                Children [
                    Text("TRANSITIONS (FROM -> TO -> CLIP)")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                    --
                    Node {
                        display: Display::None,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                    }
                    ComposerConditionalSection::VideoTransImportRow
                    Children [
                        @PetalsToolButton {
                            @caption: bsn! { @petals_caption("+ Import Clip") },
                            @variant: PetalsButtonVariant::Normal,
                        }
                        Tooltip("Import a transition video clip into movies/actors/")
                        on(on_import_transition_video_clip_clicked)
                    ]
                ]
                --
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                }
                Children [
                    @{mini_label("From")}
                    --
                    @{compact_input_scene(ComposerInputKind::TransFrom, None)}
                    --
                    @{mini_label("To")}
                    --
                    @{compact_input_scene(ComposerInputKind::TransTo, None)}
                ]
                --
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    column_gap: px(3),
                    row_gap: px(3),
                }
                ComposerDynamicContainer::TransFromQuickList
                --
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    column_gap: px(3),
                    row_gap: px(3),
                }
                ComposerDynamicContainer::TransToQuickList
                --
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                }
                Children [
                    @{mini_label("Clip")}
                    --
                    @{compact_input_scene(ComposerInputKind::TransClip, None)}
                ]
                --
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    column_gap: px(3),
                    row_gap: px(3),
                }
                ComposerDynamicContainer::TransClipQuickList
                --
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                }
                Children [
                    @{mini_label("In")}
                    --
                    @{scalar_slot_scene(ComposerScalarRole::TransEntryFadeMs, Some(72.0))}
                    --
                    @{mini_label("Out")}
                    --
                    @{scalar_slot_scene(ComposerScalarRole::TransExitFadeMs, Some(72.0))}
                    --
                    @PetalsButton {
                        @caption: bsn! { @petals_caption("+ Rule") },
                        @variant: PetalsButtonVariant::Primary,
                    }
                    on(on_add_transition_clicked)
                ]
            ]
            --
            // Declared Transitions List
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(4),
            }
            ComposerDynamicContainer::TransitionsList
        ]
    }
}

fn on_import_video_motion_clip_clicked(
    _: On<Activate>,
    mut composer: ResMut<CharacterComposerState>,
    mut file_dialog: MessageWriter<OpenFileDialogRequest>,
) {
    composer.pending_dialog = Some(ComposerDialogAction::ImportVideoMotionClip);
    file_dialog.write(OpenFileDialogRequest {
        title: "Import Actor Video Clip (.webm / .mp4)".to_string(),
        mode: FileDialogMode::OpenFiles,
        initial_dir: None,
        filters: vec![FileDialogFilter::new(
            "Video Clip (.webm, .mp4)",
            &["webm", "mp4", "m4v", "mov"],
        )],
        purpose: FileDialogPurpose::CharacterPreviewImport,
    });
}

fn on_import_transition_video_clip_clicked(
    _: On<Activate>,
    mut composer: ResMut<CharacterComposerState>,
    mut file_dialog: MessageWriter<OpenFileDialogRequest>,
) {
    composer.pending_dialog = Some(ComposerDialogAction::ImportTransitionVideoClip);
    file_dialog.write(OpenFileDialogRequest {
        title: "Import Transition Video Clip (.webm / .mp4)".to_string(),
        mode: FileDialogMode::OpenFiles,
        initial_dir: None,
        filters: vec![FileDialogFilter::new(
            "Video Clip (.webm, .mp4)",
            &["webm", "mp4", "m4v", "mov"],
        )],
        purpose: FileDialogPurpose::CharacterPreviewImport,
    });
}

fn on_pick_motion_clip_press(
    mut press: On<PointerPress>,
    q: Query<&PickMotionClipAction>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        composer.motion_clip = act.0.clone();
        if composer.motion_id.trim().is_empty() {
            let suggested = std::path::Path::new(&act.0)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(&act.0)
                .to_string();
            composer.motion_id = suggested;
        }
        composer.pending_seed_motion = true;
        composer.ui_dirty = true;
        press.propagate(false);
        redraw.write(RequestRedraw);
    }
}

fn on_toggle_motion_looped_press(
    mut press: On<PointerPress>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    composer.motion_looped = !composer.motion_looped;
    composer.ui_dirty = true;
    press.propagate(false);
    redraw.write(RequestRedraw);
}

fn on_cycle_motion_layout_press(
    mut press: On<PointerPress>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    composer.motion_layout = match composer.motion_layout.as_deref() {
        None => Some("vertical".to_string()),
        Some("vertical") => Some("horizontal".to_string()),
        _ => None,
    };
    composer.ui_dirty = true;
    press.propagate(false);
    redraw.write(RequestRedraw);
}

fn on_save_motion_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    if let Err(err) = composer.commit_upsert_motion_from_form(&mut project, Some(&mut preview)) {
        project.log_warn(err);
    }
}

fn on_select_motion_for_edit_press(
    mut press: On<PointerPress>,
    q: Query<&SelectMotionForEditAction>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target())
        && let Some(motion) = composer
            .doc
            .as_ref()
            .and_then(|d| d.motions.get(&act.0).cloned())
    {
        composer.load_motion_into_form(&act.0, &motion);
        composer.ui_dirty = true;
        composer.controls_dirty = true;
        if preview.selected_motion.as_deref() == Some(act.0.as_str()) && !motion.looped {
            preview.request_replay();
        } else {
            preview.selected_motion = Some(act.0.clone());
            preview.paused = false;
            preview.mark_render_dirty();
        }
        press.propagate(false);
        redraw.write(RequestRedraw);
    }
}

fn on_toggle_default_motion_press(
    mut press: On<PointerPress>,
    q: Query<&ToggleDefaultMotionAction>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        let id = act.0.clone();
        if let Err(err) =
            composer.commit_toggle_default_motion(&mut project, Some(&mut preview), &id)
        {
            project.log_warn(err.to_string());
        }
        press.propagate(false);
    }
}

fn on_delete_motion_press(
    mut press: On<PointerPress>,
    q: Query<&DeleteMotionAction>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        let id = act.0.clone();
        if preview.selected_motion.as_deref() == Some(id.as_str()) {
            preview.selected_motion = None;
        }
        if let Err(err) = composer.commit_delete_motion(&mut project, Some(&mut preview), &id) {
            project.log_warn(err);
        }
        press.propagate(false);
    }
}

fn on_pick_trans_from_press(
    mut press: On<PointerPress>,
    q: Query<&PickTransFromAction>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        composer.trans_from = act.0.clone();
        composer.pending_seed_transition = true;
        composer.ui_dirty = true;
        press.propagate(false);
        redraw.write(RequestRedraw);
    }
}

fn on_pick_trans_to_press(
    mut press: On<PointerPress>,
    q: Query<&PickTransToAction>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        composer.trans_to = act.0.clone();
        composer.pending_seed_transition = true;
        composer.ui_dirty = true;
        press.propagate(false);
        redraw.write(RequestRedraw);
    }
}

fn on_pick_trans_clip_press(
    mut press: On<PointerPress>,
    q: Query<&PickTransClipAction>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        composer.trans_clip = act.0.clone();
        composer.pending_seed_transition = true;
        composer.ui_dirty = true;
        press.propagate(false);
        redraw.write(RequestRedraw);
    }
}

fn on_add_transition_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    if let Err(err) = composer.commit_add_transition_from_form(&mut project, Some(&mut preview)) {
        project.log_warn(err);
    }
}

fn on_delete_transition_press(
    mut press: On<PointerPress>,
    q: Query<&DeleteTransitionAction>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        if let Err(err) =
            composer.commit_delete_transition(&mut project, Some(&mut preview), act.0)
        {
            project.log_warn(err.to_string());
        }
        press.propagate(false);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn rebuild_motions_composer_ui(
    commands: &mut Commands,
    project: &EditorProject,
    composer: &CharacterComposerState,
    doc: &CharacterDocument,
    clip_quick_ent: Option<Entity>,
    motions_list_ent: Option<Entity>,
    trans_from_ent: Option<Entity>,
    trans_to_ent: Option<Entity>,
    trans_clip_ent: Option<Entity>,
    transitions_list_ent: Option<Entity>,
) {
    let clip_suggestions: Vec<String> = match doc.kind {
        ActorKind::Layered2d => vec!["breathe".to_string(), "bob".to_string()],
        ActorKind::Video => list_project_video_clips(&project.root)
            .into_iter()
            .take(12)
            .collect(),
        ActorKind::Gltf => composer
            .gltf_summary
            .as_ref()
            .map(|s| s.animation_clips.iter().take(24).cloned().collect())
            .unwrap_or_default(),
    };

    if let Some(ent) = clip_quick_ent {
        for clip in &clip_suggestions {
            let active = composer.motion_clip == *clip;
            let label = clip.clone();
            let chip = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(5), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    PickMotionClipAction({clip.clone()})
                    BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::PANEL_BG }})
                    BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_pick_motion_clip_press)
                    Children [
                        Text({label})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(9.0),
                        }
                        TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(ent).add_child(chip);
        }
    }

    if let Some(ent) = motions_list_ent {
        let hdr = commands
            .spawn_scene(bsn! {
                Text({format!("MOTIONS ({})", doc.motions.len())})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(10.0),
                }
                TextColor({colors::TEXT_MUTED})
            })
            .id();
        commands.entity(ent).add_child(hdr);

        for (id, motion) in &doc.motions {
            let selected = composer.editing_motion_id.as_deref() == Some(id.as_str());
            let is_default = doc.default_motion.as_deref() == Some(id.as_str());
            let title = if is_default {
                format!("★ {id}")
            } else {
                id.clone()
            };
            let loop_txt = if motion.looped { "loop" } else { "once" };
            let meta = format!("{} · {} · {:.2}x", motion.clip, loop_txt, motion.speed);
            let row = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        padding: UiRect::axes(px(7), px(4)),
                        column_gap: px(4),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    SelectMotionForEditAction({id.clone()})
                    BackgroundColor({if selected { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG.with_alpha(0.45) }})
                    BorderColor::all(if selected { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_select_motion_for_edit_press)
                    Children [
                        Node {
                            flex_grow: 1.0,
                            min_width: px(0),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            row_gap: px(1),
                            overflow: Overflow::clip(),
                        }
                        Pickable::IGNORE
                        Children [
                            Text({title})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::BOLD),
                                font_size: FontSize::Px(10.5),
                            }
                            TextColor({colors::TEXT_PRIMARY})
                            --
                            Text({meta})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(9.5),
                            }
                            TextColor({colors::TEXT_MUTED})
                        ]
                        --
                        Node {
                            padding: UiRect::axes(px(5), px(2)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(3)),
                        }
                        ToggleDefaultMotionAction({id.clone()})
                        BackgroundColor({if is_default { colors::TAB_ACTIVE_BG } else { Color::NONE }})
                        BorderColor::all(if is_default { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        Tooltip("Set or clear as default_motion")
                        on(on_toggle_default_motion_press)
                        Children [
                            Text({if is_default { "★ Def" } else { "Default" }})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::BOLD),
                                font_size: FontSize::Px(9.0),
                            }
                            TextColor({colors::TEXT_PRIMARY})
                            Pickable::IGNORE
                        ]
                        --
                        Node { padding: UiRect::all(px(2)) }
                        DeleteMotionAction({id.clone()})
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_delete_motion_press)
                        Children [
                            @{icons::icon(Icon::Trash2, 11.0, colors::ERROR_RED.with_alpha(0.85))}
                        ]
                    ]
                })
                .id();
            commands.entity(ent).add_child(row);
        }
    }

    let mut state_options = vec!["*".to_string()];
    for m_id in doc.motions.keys() {
        state_options.push(m_id.clone());
    }
    if let Some(ent) = trans_from_ent {
        let lbl = commands.spawn_scene(mini_label("From:")).id();
        commands.entity(ent).add_child(lbl);
        for opt in &state_options {
            let active = composer.trans_from == *opt;
            let chip = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(5), px(1)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    PickTransFromAction({opt.clone()})
                    BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::PANEL_BG }})
                    BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_pick_trans_from_press)
                    Children [
                        Text({opt.clone()})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(9.0),
                        }
                        TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(ent).add_child(chip);
        }
    }
    if let Some(ent) = trans_to_ent {
        let lbl = commands.spawn_scene(mini_label("To:")).id();
        commands.entity(ent).add_child(lbl);
        for opt in &state_options {
            let active = composer.trans_to == *opt;
            let chip = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(5), px(1)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    PickTransToAction({opt.clone()})
                    BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::PANEL_BG }})
                    BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_pick_trans_to_press)
                    Children [
                        Text({opt.clone()})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(9.0),
                        }
                        TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(ent).add_child(chip);
        }
    }
    if let Some(ent) = trans_clip_ent {
        for clip in &clip_suggestions {
            let active = composer.trans_clip == *clip;
            let chip = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(5), px(1)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    PickTransClipAction({clip.clone()})
                    BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::PANEL_BG }})
                    BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_pick_trans_clip_press)
                    Children [
                        Text({clip.clone()})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(9.0),
                        }
                        TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(ent).add_child(chip);
        }
    }

    if let Some(ent) = transitions_list_ent {
        let hdr = commands
            .spawn_scene(bsn! {
                Text({format!("TRANSITION RULES ({})", doc.transitions.len())})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(10.0),
                }
                TextColor({colors::TEXT_MUTED})
            })
            .id();
        commands.entity(ent).add_child(hdr);

        for (idx, rule) in doc.transitions.iter().enumerate() {
            let route = format!("{} -> {}", rule.from, rule.to);
            let mut fade_parts = Vec::new();
            if let Some(ms) = rule.entry_fade_ms {
                fade_parts.push(format!("in:{ms}ms"));
            }
            if let Some(ms) = rule.exit_fade_ms {
                fade_parts.push(format!("out:{ms}ms"));
            }
            let meta = if fade_parts.is_empty() {
                rule.clip.clone()
            } else {
                format!("{} ({})", rule.clip, fade_parts.join(", "))
            };
            let row = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        padding: UiRect::axes(px(7), px(4)),
                        column_gap: px(4),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({colors::GRAPH_PORT_BG.with_alpha(0.45)})
                    BorderColor::all(colors::PANEL_BORDER)
                    Children [
                        Node {
                            flex_grow: 1.0,
                            min_width: px(0),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            row_gap: px(1),
                            overflow: Overflow::clip(),
                        }
                        Children [
                            Text({route})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::BOLD),
                                font_size: FontSize::Px(10.5),
                            }
                            TextColor({colors::TEXT_PRIMARY})
                            --
                            Text({meta})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(9.5),
                            }
                            TextColor({colors::TEXT_MUTED})
                        ]
                        --
                        Node { padding: UiRect::all(px(2)) }
                        DeleteTransitionAction(idx)
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_delete_transition_press)
                        Children [
                            @{icons::icon(Icon::Trash2, 11.0, colors::ERROR_RED.with_alpha(0.85))}
                        ]
                    ]
                })
                .id();
            commands.entity(ent).add_child(row);
        }
    }
}
