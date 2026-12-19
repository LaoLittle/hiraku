use super::apply::{
    on_add_choice_option_clicked, on_add_else_branch_clicked, on_add_option_dialogue_clicked,
    on_add_option_goto_clicked,
};
use super::conditions::{active_condition_tree, spawn_condition_editor_into};
use super::fluent::{
    fluent_insertion_builder, spawn_add_fluent_property_button, spawn_fluent_call_inspector,
};
use super::operations::{
    spawn_action_call_inspector, spawn_async_block_inspector, spawn_await_task_inspector,
    spawn_scoped_block_inspector,
};
use super::persistence::collect_script_variables;
use super::project::spawn_project_overview;
use super::schema::{
    spawn_audio_looped_chips, spawn_audio_stop_action_chips, spawn_bool_field, spawn_bound_chips,
    spawn_dialogue_mode_chips, spawn_dialogue_speaker_controls, spawn_dropdown_trigger_row,
    spawn_inline_note, spawn_inline_warning, spawn_mode_chips, spawn_multiline_readonly_notice,
    spawn_quick_pick_chips, spawn_text_field,
};
use super::state::{
    DropdownTarget, FieldBinding, InitialFieldValue, InspectorBody, InspectorDropdownListBody,
    InspectorDropdownRoot, InspectorDropdownScrollArea, InspectorDropdownState,
    InspectorScrollArea, InspectorSourcePreview, InspectorState, InspectorTab, JumpToCommandBtn,
    JumpToScriptLineBtn, ToggleSourcePreviewBtn,
};
use crate::icons;
use crate::icons::Icon;
use crate::layout::{Tooltip, WorkbenchWorkspaceTab};
use crate::model::{CommandFields, EditorProject, script_handles_for_type};
use crate::theme::{colors, command_accent};
use crate::ui::toolbar::PreviewLaunchRequest;
use bevy::feathers::constants::{fonts, size};
use bevy::feathers::controls::{ButtonVariant, FeathersButton, FeathersToolButton};
use bevy::feathers::display::caption;
use bevy::input::mouse::{MouseScrollUnit, MouseWheel};
use bevy::picking::cursor::EntityCursor;
use bevy::picking::hover::HoverMap;
use bevy::prelude::*;
use bevy::text::{EditableText, FontSourceTemplate, TextEdit};
use bevy::ui_widgets::Activate;
use bevy::window::{RequestRedraw, SystemCursorIcon};

pub fn inspector_panel_scene() -> impl Scene {
    bsn! {
        Node {
            width: percent(100),
            height: percent(100),
            min_height: px(0),
            display: Display::Flex,
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::Stretch,
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(6)),
        }
        BackgroundColor({colors::PANEL_BG})
        BorderColor::all(colors::PANEL_BORDER)
        Children [
            // Header bar: Inspector title + Command / Project tabs
            Node {
                width: percent(100),
                height: px(32),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                padding: UiRect::horizontal(px(10)),
                column_gap: px(6),
                border: UiRect::bottom(px(1)),
            }
            BackgroundColor({colors::PANEL_HEADER_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(6),
                }
                Children [
                    @{icons::icon(Icon::SlidersHorizontal, 13.5, colors::TEXT_MUTED)}
                    --
                    Text("Inspector")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: size::MEDIUM_FONT,
                    }
                    TextColor({colors::TEXT_PRIMARY})
                ]
                --
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    column_gap: px(4),
                }
                Children [
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::Code, 13.5)} },
                        @variant: ButtonVariant::Normal,
                    }
                    Tooltip("Command Inspector")
                    on(on_select_command_tab)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::FolderTree, 13.5)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Project Overview & Diagnostics")
                    on(on_select_project_tab)
                ]
            ]
            --
            // Scrollable Inspector content
            Node {
                width: percent(100),
                flex_grow: 1.0,
                flex_basis: px(0),
                min_height: px(0),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                overflow: Overflow {
                    x: OverflowAxis::Clip,
                    y: OverflowAxis::Scroll,
                },
                padding: UiRect::all(px(10)),
            }
            InspectorScrollArea
            ScrollPosition::default()
            Pickable::default()
            Children [
                Node {
                    width: percent(100),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(8),
                }
                InspectorBody
            ]
        ]
    }
}

fn on_select_command_tab(_: On<Activate>, mut state: ResMut<InspectorState>) {
    state.tab = InspectorTab::Command;
}

fn on_select_project_tab(_: On<Activate>, mut state: ResMut<InspectorState>) {
    state.tab = InspectorTab::Project;
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(super) fn handle_inspector_scroll(
    hover_map: Res<HoverMap>,
    dropdown: Res<InspectorDropdownState>,
    mut wheel: MessageReader<MouseWheel>,
    parents: Query<&ChildOf>,
    q_dropdown_root: Query<Entity, With<InspectorDropdownRoot>>,
    mut q_dropdown_scroll: Query<
        (&ComputedNode, &mut ScrollPosition),
        (
            With<InspectorDropdownScrollArea>,
            Without<InspectorScrollArea>,
            Without<InspectorDropdownListBody>,
            Without<InspectorBody>,
        ),
    >,
    q_dropdown_body: Query<
        &ComputedNode,
        (
            With<InspectorDropdownListBody>,
            Without<InspectorDropdownScrollArea>,
            Without<InspectorScrollArea>,
            Without<InspectorBody>,
        ),
    >,
    mut scroll_areas: Query<
        (Entity, &ComputedNode, &mut ScrollPosition),
        (
            With<InspectorScrollArea>,
            Without<InspectorDropdownScrollArea>,
            Without<InspectorDropdownListBody>,
            Without<InspectorBody>,
        ),
    >,
    q_body: Query<
        &ComputedNode,
        (
            With<InspectorBody>,
            Without<InspectorScrollArea>,
            Without<InspectorDropdownScrollArea>,
            Without<InspectorDropdownListBody>,
        ),
    >,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let mut delta_y = 0.0f32;
    for ev in wheel.read() {
        delta_y += match ev.unit {
            MouseScrollUnit::Line => ev.y * 28.0,
            MouseScrollUnit::Pixel => ev.y,
        };
    }
    if delta_y.abs() < f32::EPSILON {
        return;
    }

    // Prioritize scrolling the floating Inspector dropdown overlay when open and hovered.
    if dropdown.open
        && let Ok(root_ent) = q_dropdown_root.single()
    {
        let dropdown_hovered = hover_map.values().any(|map| {
            map.keys().any(|&ent| {
                ent == root_ent || parents.iter_ancestors(ent).any(|anc| anc == root_ent)
            })
        });
        if dropdown_hovered {
            if let Ok((dd_computed, mut dd_scroll)) = q_dropdown_scroll.single_mut() {
                let viewport_h =
                    (dd_computed.size().y * dd_computed.inverse_scale_factor()).max(1.0);
                let content_h = q_dropdown_body
                    .single()
                    .ok()
                    .map(|b| b.size().y * b.inverse_scale_factor())
                    .unwrap_or(0.0);
                let max_scroll = (content_h - viewport_h).max(0.0);
                let next_y = (dd_scroll.y - delta_y).clamp(0.0, max_scroll);
                if (next_y - dd_scroll.y).abs() > 0.01 {
                    dd_scroll.y = next_y;
                    redraw.write(RequestRedraw);
                }
            }
            return;
        }
    }

    let Ok((scroll_entity, scroll_computed, mut scroll_pos)) = scroll_areas.single_mut() else {
        return;
    };
    let hovered = hover_map.values().any(|map| {
        map.keys().any(|&ent| {
            ent == scroll_entity
                || parents
                    .iter_ancestors(ent)
                    .any(|anc| anc == scroll_entity)
        })
    });
    if hovered {
        let viewport_h = (scroll_computed.size().y * scroll_computed.inverse_scale_factor() - 20.0)
            .max(1.0);
        let content_h = q_body
            .single()
            .ok()
            .map(|b| b.size().y * b.inverse_scale_factor())
            .unwrap_or(0.0);
        let max_scroll = (content_h - viewport_h).max(0.0);
        let next_y = (scroll_pos.y - delta_y).clamp(0.0, max_scroll);
        if (next_y - scroll_pos.y).abs() > 0.01 {
            scroll_pos.y = next_y;
            redraw.write(RequestRedraw);
        }
    }
}

pub(super) fn seed_initial_text_inputs(
    mut state: ResMut<InspectorState>,
    mut q_inputs: Query<(Entity, &InitialFieldValue, &mut EditableText)>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if !state.pending_text_seed {
        return;
    }
    let mut seeded_any = false;
    for (ent, init, mut editable) in &mut q_inputs {
        editable.queue_edit(TextEdit::SelectAll);
        editable.queue_edit(TextEdit::Insert(init.0.clone().into()));
        editable.queue_edit(TextEdit::LineStart(false));
        commands.entity(ent).remove::<InitialFieldValue>();
        seeded_any = true;
    }
    if seeded_any {
        state.pending_text_seed = false;
        redraw.write(RequestRedraw);
    }
}

pub(super) fn rebuild_inspector_on_change(
    workspace_tab: Option<Res<WorkbenchWorkspaceTab>>,
    project: Res<EditorProject>,
    mut state: ResMut<InspectorState>,
    mut q_scroll: Query<&mut ScrollPosition, With<InspectorScrollArea>>,
    q_body: Query<Entity, With<InspectorBody>>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if workspace_tab
        .as_deref()
        .copied()
        .unwrap_or(WorkbenchWorkspaceTab::Story)
        != WorkbenchWorkspaceTab::Story
    {
        return;
    }
    if state.last_revision == project.revision
        && state.last_tab == state.tab
        && state.last_source_preview_expanded == state.source_preview_expanded
        && state.last_raw_condition_mode == state.raw_condition_mode
        && state.last_condition_popout_open == state.condition_popout_open
        && state.last_condition_draft_revision == state.condition_draft_revision
    {
        return;
    }
    let Ok(body_entity) = q_body.single() else {
        return;
    };
    let should_reset_scroll = state.last_tab != state.tab
        || state.last_active_script != project.active_tab
        || state.last_selected_command != project.selected_command;
    if should_reset_scroll {
        state.raw_condition_mode = false;
        state.condition_popout_open = false;
        state.condition_draft = None;
        if let Ok(mut scroll_pos) = q_scroll.single_mut() {
            scroll_pos.y = 0.0;
        }
    }
    state.last_revision = project.revision;
    state.last_tab = state.tab;
    state.last_active_script = project.active_tab.clone();
    state.last_selected_command = project.selected_command;
    state.last_source_preview_expanded = state.source_preview_expanded;
    state.last_raw_condition_mode = state.raw_condition_mode;
    state.last_condition_popout_open = state.condition_popout_open;
    state.last_condition_draft_revision = state.condition_draft_revision;
    redraw.write(RequestRedraw);

    commands.entity(body_entity).despawn_children();

    match state.tab {
        InspectorTab::Command => {
            let Some(item) = project.selected_command_item() else {
                state.draft = None;
                let msg = commands
                    .spawn_scene(bsn! {
                        Text("Select a command in the left Command List to inspect and edit its parameters.")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: size::COMPACT_FONT,
                        }
                        TextColor({colors::TEXT_MUTED})
                    })
                    .id();
                commands.entity(body_entity).add_child(msg);
                return;
            };

            state.draft = Some(item.fields.clone());
            state.pending_text_seed = true;

            let accent = command_accent(item.kind);
            let cmd_glyph = icons::command_icon(item.kind);
            let title = item.kind.label().to_string();
            let loc = format!("Line {}", item.line);

            // Command type header banner
            let header = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        padding: UiRect::axes(px(8), px(6)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(5)),
                    }
                    BackgroundColor({colors::PANEL_HEADER_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    Children [
                        Node {
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: px(8),
                        }
                        Children [
                            Node {
                                width: px(24),
                                height: px(20),
                                justify_content: JustifyContent::Center,
                                align_items: AlignItems::Center,
                                border_radius: BorderRadius::all(px(4)),
                            }
                            BackgroundColor({accent.with_alpha(0.18)})
                            Children [
                                @{icons::icon(cmd_glyph, 12.5, accent)}
                            ]
                            --
                            Text({title})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::BOLD),
                                font_size: FontSize::Px(13.0),
                            }
                            TextColor({colors::TEXT_PRIMARY})
                        ]
                        --
                        Node {
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: px(6),
                        }
                        Children [
                            Text({loc})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(11.0),
                            }
                            TextColor({colors::TEXT_MUTED})
                            --
                            @FeathersToolButton {
                                @caption: bsn! { @{icons::button_icon_colored(Icon::Play, 12.0, colors::PLAY_GREEN)} },
                                @variant: ButtonVariant::Plain,
                            }
                            Tooltip("Play Preview from This Command (Shift+F5)")
                            on(on_play_from_selected_command)
                        ]
                    ]
                })
                .id();
            commands.entity(body_entity).add_child(header);

            // Structured form rows
            match &item.fields {
                CommandFields::Comment { text } => {
                    spawn_text_field(&mut commands, body_entity, "Comment", FieldBinding::TextA, text);
                }
                CommandFields::Dialogue {
                    mode,
                    speaker,
                    speaker_is_ident,
                    text,
                    reading,
                    language,
                    reading_summary,
                } => {
                    spawn_dialogue_mode_chips(&mut commands, body_entity, *mode);
                    if mode.uses_speaker() {
                        if mode.is_actor_chain() {
                            spawn_text_field(
                                &mut commands,
                                body_entity,
                                "Actor Chain",
                                FieldBinding::TextA,
                                speaker,
                            );
                            if let Some(doc) = project.active_doc() {
                                let actors =
                                    script_handles_for_type(&doc.source, "Actor", Some(item.line));
                                if !actors.is_empty() {
                                    spawn_quick_pick_chips(
                                        &mut commands,
                                        body_entity,
                                        FieldBinding::TextA,
                                        &actors,
                                        speaker.trim(),
                                    );
                                }
                            }
                        } else {
                            spawn_text_field(
                                &mut commands,
                                body_entity,
                                "Speaker",
                                FieldBinding::TextA,
                                speaker,
                            );
                            spawn_dialogue_speaker_controls(
                                &mut commands,
                                body_entity,
                                speaker,
                                *speaker_is_ident,
                                &project,
                            );
                        }
                    }
                    spawn_text_field(&mut commands, body_entity, "Text", FieldBinding::TextB, text);
                    if mode.has_reading() {
                        spawn_text_field(
                            &mut commands,
                            body_entity,
                            "Reading",
                            FieldBinding::TextC,
                            reading,
                        );
                        spawn_text_field(
                            &mut commands,
                            body_entity,
                            "Language",
                            FieldBinding::TextD,
                            language,
                        );
                        spawn_bound_chips(
                            &mut commands,
                            body_entity,
                            "Locale",
                            FieldBinding::TextD,
                            &[("ja", "ja"), ("zh", "zh"), ("en", "en")],
                            language.trim(),
                        );
                        spawn_text_field(
                            &mut commands,
                            body_entity,
                            "Summary",
                            FieldBinding::TextE,
                            reading_summary,
                        );
                    }
                }
                CommandFields::Background {
                    asset,
                    transition,
                    duration,
                    frame,
                    extra_chain,
                    awaited,
                } => {
                    spawn_text_field(&mut commands, body_entity, "Asset ID", FieldBinding::TextA, asset);
                    if !asset.trim().is_empty()
                        && (!project.assets.engine_catalog.textures.is_empty()
                            || project.assets.engine_catalog.warnings.is_empty())
                        && !project.assets.has_texture_id(asset.trim())
                    {
                        spawn_inline_warning(
                            &mut commands,
                            body_entity,
                            &format!("Texture `{}` is not defined in this project.", asset.trim()),
                        );
                    }
                    let tex_query = if project.assets.has_texture_id(asset.trim()) {
                        ""
                    } else {
                        asset.trim()
                    };
                    let tex_ids: Vec<String> = project
                        .assets
                        .matching_texture_ids(tex_query, 6)
                        .into_iter()
                        .map(str::to_string)
                        .collect();
                    spawn_quick_pick_chips(
                        &mut commands,
                        body_entity,
                        FieldBinding::TextA,
                        &tex_ids,
                        asset,
                    );
                    let current_frame_mode = if frame.trim().is_empty() {
                        ""
                    } else if frame.trim() == "50, 50, 1.125, 0, 1" {
                        "50, 50, 1.125, 0, 1"
                    } else {
                        "custom"
                    };
                    spawn_mode_chips(
                        &mut commands,
                        body_entity,
                        "Framing",
                        &[
                            ("", "Fit (Full)"),
                            ("50, 50, 1.125, 0, 1", "Cover (16:9)"),
                        ],
                        current_frame_mode,
                    );
                    spawn_text_field(
                        &mut commands,
                        body_entity,
                        "Frame",
                        FieldBinding::TextD,
                        frame,
                    );
                    spawn_text_field(
                        &mut commands,
                        body_entity,
                        "Transition",
                        FieldBinding::TextB,
                        transition,
                    );
                    spawn_dropdown_trigger_row(
                        &mut commands,
                        body_entity,
                        "Enum",
                        transition,
                        "Pick PictureTransition...",
                        DropdownTarget::BackgroundTransition,
                    );
                    spawn_text_field(
                        &mut commands,
                        body_entity,
                        "Duration",
                        FieldBinding::TextC,
                        duration,
                    );
                    spawn_bool_field(
                        &mut commands,
                        body_entity,
                        "Await (.await())",
                        FieldBinding::BoolFlag,
                        *awaited,
                    );
                    if !extra_chain.trim().is_empty() {
                        spawn_inline_note(
                            &mut commands,
                            body_entity,
                            &format!("Preserved modifiers: {}", extra_chain.trim()),
                        );
                    }
                    if let Some(builder) = fluent_insertion_builder(&item.fields) {
                        spawn_add_fluent_property_button(&mut commands, body_entity, builder);
                    }
                }
                CommandFields::Character {
                    name,
                    pose,
                    slot,
                    visibility,
                    duration,
                    awaited,
                } => {
                    spawn_text_field(&mut commands, body_entity, "Character", FieldBinding::TextA, name);
                    let char_query = if project.assets.has_character_id(name.trim()) {
                        ""
                    } else {
                        name.trim()
                    };
                    let char_ids: Vec<String> = project
                        .assets
                        .matching_character_ids(char_query, 6)
                        .into_iter()
                        .map(str::to_string)
                        .collect();
                    spawn_quick_pick_chips(
                        &mut commands,
                        body_entity,
                        FieldBinding::TextA,
                        &char_ids,
                        name,
                    );
                    spawn_mode_chips(
                        &mut commands,
                        body_entity,
                        "Visibility",
                        &[("", "Keep"), ("show", "Show"), ("hide", "Hide")],
                        visibility,
                    );
                    spawn_text_field(&mut commands, body_entity, "Pose", FieldBinding::TextB, pose);
                    spawn_text_field(&mut commands, body_entity, "Position", FieldBinding::TextC, slot);
                    spawn_text_field(
                        &mut commands,
                        body_entity,
                        "Duration",
                        FieldBinding::TextD,
                        duration,
                    );
                    spawn_bool_field(
                        &mut commands,
                        body_entity,
                        "Await (.await())",
                        FieldBinding::BoolFlag,
                        *awaited,
                    );
                    let char_entry = project
                        .assets
                        .engine_catalog
                        .characters
                        .iter()
                        .find(|c| c.id.eq_ignore_ascii_case(name.trim()));
                    let motion_placeholder = match char_entry {
                        Some(c) if !c.motions.is_empty() => {
                            format!("Pick motion ({})...", c.motions.len())
                        }
                        _ => "Add .motion(...)...".to_string(),
                    };
                    spawn_dropdown_trigger_row(
                        &mut commands,
                        body_entity,
                        "Motion",
                        "",
                        &motion_placeholder,
                        DropdownTarget::CharacterQuickMotion,
                    );
                    spawn_dropdown_trigger_row(
                        &mut commands,
                        body_entity,
                        "Play Clip",
                        "",
                        "Add .play(...) one-shot...",
                        DropdownTarget::CharacterQuickPlay,
                    );
                    if let Some(builder) = fluent_insertion_builder(&item.fields) {
                        spawn_add_fluent_property_button(&mut commands, body_entity, builder);
                    }
                }
                CommandFields::Audio {
                    kind,
                    track,
                    channel,
                    volume,
                    duration,
                    looped,
                    awaited,
                } => {
                    spawn_mode_chips(
                        &mut commands,
                        body_entity,
                        "Kind",
                        &[("bgm", "BGM"), ("sfx", "SFX"), ("voice", "Voice")],
                        kind,
                    );
                    spawn_text_field(&mut commands, body_entity, "Track ID", FieldBinding::TextA, track);
                    if !track.trim().is_empty()
                        && (!project.assets.engine_catalog.music.is_empty()
                            || !project.assets.engine_catalog.sfx.is_empty()
                            || !project.assets.engine_catalog.voices.is_empty()
                            || project.assets.engine_catalog.warnings.is_empty())
                        && !project.assets.has_audio_id(kind.trim(), track.trim())
                    {
                        spawn_inline_warning(
                            &mut commands,
                            body_entity,
                            &format!("{} `{}` is not defined in this project.", kind.trim(), track.trim()),
                        );
                    }
                    let audio_query = if project.assets.has_audio_id(kind.trim(), track.trim()) {
                        ""
                    } else {
                        track.trim()
                    };
                    let audio_ids: Vec<String> = match kind.trim() {
                        "sfx" => project.assets.matching_sfx_ids(audio_query, 6),
                        "voice" => project.assets.matching_voice_ids(audio_query, 6),
                        _ => project.assets.matching_music_ids(audio_query, 6),
                    }
                    .into_iter()
                    .map(str::to_string)
                    .collect();
                    spawn_quick_pick_chips(
                        &mut commands,
                        body_entity,
                        FieldBinding::TextA,
                        &audio_ids,
                        track,
                    );
                    spawn_text_field(
                        &mut commands,
                        body_entity,
                        "Channel",
                        FieldBinding::TextB,
                        channel,
                    );
                    spawn_text_field(
                        &mut commands,
                        body_entity,
                        "Volume",
                        FieldBinding::TextC,
                        volume,
                    );
                    if kind != "voice" {
                        spawn_text_field(
                            &mut commands,
                            body_entity,
                            "Fade Time",
                            FieldBinding::TextD,
                            duration,
                        );
                        spawn_audio_looped_chips(&mut commands, body_entity, *looped);
                    }
                    spawn_bool_field(
                        &mut commands,
                        body_entity,
                        "Await (.await())",
                        FieldBinding::BoolFlag,
                        *awaited,
                    );
                    if let Some(builder) = fluent_insertion_builder(&item.fields) {
                        spawn_add_fluent_property_button(&mut commands, body_entity, builder);
                    }
                }
                CommandFields::AudioStop {
                    action,
                    channel,
                    duration,
                    awaited,
                } => {
                    spawn_audio_stop_action_chips(&mut commands, body_entity, *action);
                    if action.uses_channel() {
                        spawn_text_field(
                            &mut commands,
                            body_entity,
                            "Channel",
                            FieldBinding::TextA,
                            channel,
                        );
                    }
                    if action.supports_fade_and_await() {
                        spawn_text_field(
                            &mut commands,
                            body_entity,
                            "Fade Time",
                            FieldBinding::TextB,
                            duration,
                        );
                        spawn_bool_field(
                            &mut commands,
                            body_entity,
                            "Await (.await())",
                            FieldBinding::BoolFlag,
                            *awaited,
                        );
                    }
                }
                CommandFields::Choice { prompt } => {
                    spawn_text_field(
                        &mut commands,
                        body_entity,
                        "Prompt",
                        FieldBinding::TextA,
                        prompt,
                    );
                    let action_row = commands
                        .spawn_scene(bsn! {
                            Node {
                                width: percent(100),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                column_gap: px(6),
                                padding: UiRect::left(px(100)),
                            }
                            Children [
                                @FeathersToolButton {
                                    @caption: bsn! { @{icons::button_icon(Icon::Plus, 13.5)} },
                                    @variant: ButtonVariant::Primary,
                                }
                                Tooltip("Add Choice Option")
                                on(on_add_choice_option_clicked)
                            ]
                        })
                        .id();
                    commands.entity(body_entity).add_child(action_row);
                }
                CommandFields::ChoiceOption {
                    label,
                    enable,
                    params,
                } => {
                    spawn_text_field(
                        &mut commands,
                        body_entity,
                        "Summary",
                        FieldBinding::TextA,
                        label,
                    );
                    spawn_text_field(
                        &mut commands,
                        body_entity,
                        "Enable When",
                        FieldBinding::TextB,
                        enable,
                    );
                    let param_req = project.detect_choice_param_requirement();
                    let param_label = param_req
                        .as_ref()
                        .map(|r| format!("{} ({})", r.name, r.type_name))
                        .unwrap_or_else(|| "UI Params".to_string());
                    if let Some(req) = &param_req {
                        if params.trim().is_empty() {
                            spawn_inline_warning(
                                &mut commands,
                                body_entity,
                                &format!(
                                    "Missing `.params(...)` — `{}` requires `{}: {}`.",
                                    req.ui_path, req.name, req.type_name
                                ),
                            );
                        } else {
                            spawn_inline_note(
                                &mut commands,
                                body_entity,
                                &format!("Choice UI `{}` expects `{}: {}`.", req.ui_path, req.name, req.type_name),
                            );
                        }
                        if req.type_name == "Bool" {
                            spawn_bound_chips(
                                &mut commands,
                                body_entity,
                                &param_label,
                                FieldBinding::TextC,
                                &[("", "Unset"), ("true", "True"), ("false", "False")],
                                params.trim(),
                            );
                        }
                    }
                    spawn_text_field(
                        &mut commands,
                        body_entity,
                        &param_label,
                        FieldBinding::TextC,
                        params,
                    );
                    let action_row = commands
                        .spawn_scene(bsn! {
                            Node {
                                width: percent(100),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                column_gap: px(6),
                                padding: UiRect::left(px(100)),
                            }
                            Children [
                                @FeathersToolButton {
                                    @caption: bsn! { @{icons::button_icon(Icon::Plus, 13.0)} },
                                    @variant: ButtonVariant::Normal,
                                }
                                Tooltip("Add Sibling Option")
                                on(on_add_choice_option_clicked)
                                --
                                @FeathersToolButton {
                                    @caption: bsn! { @{icons::button_icon(Icon::MessageSquare, 13.0)} },
                                    @variant: ButtonVariant::Normal,
                                }
                                Tooltip("Add Dialogue Inside Option")
                                on(on_add_option_dialogue_clicked)
                                --
                                @FeathersToolButton {
                                    @caption: bsn! { @{icons::button_icon(Icon::ArrowRight, 13.0)} },
                                    @variant: ButtonVariant::Normal,
                                }
                                Tooltip("Add Goto Inside Option")
                                on(on_add_option_goto_clicked)
                            ]
                        })
                        .id();
                    commands.entity(body_entity).add_child(action_row);
                }
                CommandFields::If {
                    condition,
                    has_else,
                    ..
                } => {
                    let cond_tree = active_condition_tree(&state, &project, condition);
                    spawn_condition_editor_into(
                        &mut commands,
                        body_entity,
                        condition,
                        &cond_tree,
                        state.raw_condition_mode,
                        false,
                    );
                    let action_row = commands
                        .spawn_scene(bsn! {
                            Node {
                                width: percent(100),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                column_gap: px(6),
                                padding: UiRect::left(px(100)),
                            }
                            Children [
                                @FeathersToolButton {
                                    @caption: bsn! { @{icons::button_icon(Icon::MessageSquare, 13.0)} },
                                    @variant: ButtonVariant::Normal,
                                }
                                Tooltip("Add Dialogue Inside Branch")
                                on(on_add_option_dialogue_clicked)
                                --
                                @FeathersToolButton {
                                    @caption: bsn! { @{icons::button_icon(Icon::ArrowRight, 13.0)} },
                                    @variant: ButtonVariant::Normal,
                                }
                                Tooltip("Add Goto Inside Branch")
                                on(on_add_option_goto_clicked)
                            ]
                        })
                        .id();
                    if !*has_else {
                        let else_btn = commands
                            .spawn_scene(bsn! {
                                @FeathersButton {
                                    @caption: bsn! { @caption("+ Add Else Branch") },
                                    @variant: ButtonVariant::Primary,
                                }
                                Tooltip("Add Else Branch")
                                on(on_add_else_branch_clicked)
                            })
                            .id();
                        commands.entity(action_row).add_child(else_btn);
                    }
                    commands.entity(body_entity).add_child(action_row);
                }
                CommandFields::Else => {
                    let action_row = commands
                        .spawn_scene(bsn! {
                            Node {
                                width: percent(100),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                column_gap: px(6),
                                padding: UiRect::left(px(100)),
                            }
                            Children [
                                @FeathersToolButton {
                                    @caption: bsn! { @{icons::button_icon(Icon::MessageSquare, 13.0)} },
                                    @variant: ButtonVariant::Normal,
                                }
                                Tooltip("Add Dialogue Inside Else")
                                on(on_add_option_dialogue_clicked)
                                --
                                @FeathersToolButton {
                                    @caption: bsn! { @{icons::button_icon(Icon::ArrowRight, 13.0)} },
                                    @variant: ButtonVariant::Normal,
                                }
                                Tooltip("Add Goto Inside Else")
                                on(on_add_option_goto_clicked)
                            ]
                        })
                        .id();
                    commands.entity(body_entity).add_child(action_row);
                }
                CommandFields::While { condition } => {
                    let cond_tree = active_condition_tree(&state, &project, condition);
                    spawn_condition_editor_into(
                        &mut commands,
                        body_entity,
                        condition,
                        &cond_tree,
                        state.raw_condition_mode,
                        false,
                    );
                    let action_row = commands
                        .spawn_scene(bsn! {
                            Node {
                                width: percent(100),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                column_gap: px(6),
                                padding: UiRect::left(px(100)),
                            }
                            Children [
                                @FeathersToolButton {
                                    @caption: bsn! { @{icons::button_icon(Icon::MessageSquare, 13.0)} },
                                    @variant: ButtonVariant::Normal,
                                }
                                Tooltip("Add Dialogue Inside Loop")
                                on(on_add_option_dialogue_clicked)
                                --
                                @FeathersToolButton {
                                    @caption: bsn! { @{icons::button_icon(Icon::ArrowRight, 13.0)} },
                                    @variant: ButtonVariant::Normal,
                                }
                                Tooltip("Add Goto Inside Loop")
                                on(on_add_option_goto_clicked)
                            ]
                        })
                        .id();
                    commands.entity(body_entity).add_child(action_row);
                }
                CommandFields::Wait {
                    duration,
                    unscaled,
                    interruptible,
                    awaited,
                } => {
                    spawn_text_field(
                        &mut commands,
                        body_entity,
                        "Duration",
                        FieldBinding::TextA,
                        duration,
                    );
                    spawn_bool_field(
                        &mut commands,
                        body_entity,
                        "Unscaled (.unscaled())",
                        FieldBinding::BoolFlag,
                        *unscaled,
                    );
                    spawn_bool_field(
                        &mut commands,
                        body_entity,
                        "Interruptible (.interruptible())",
                        FieldBinding::BoolFlagB,
                        *interruptible,
                    );
                    spawn_bool_field(
                        &mut commands,
                        body_entity,
                        "Await (.await())",
                        FieldBinding::BoolFlagC,
                        *awaited,
                    );
                }
                CommandFields::Navigate {
                    is_call,
                    target,
                    reset,
                } => {
                    spawn_bool_field(
                        &mut commands,
                        body_entity,
                        "Call (Gosub)",
                        FieldBinding::BoolFlag,
                        *is_call,
                    );
                    spawn_text_field(
                        &mut commands,
                        body_entity,
                        "Target Path",
                        FieldBinding::TextA,
                        target,
                    );
                    let active_script = project.active_tab.as_deref().unwrap_or("startup.hks");
                    let story_scripts: Vec<String> = project
                        .documents
                        .keys()
                        .filter(|p| !project.is_ui_script(p))
                        .map(|p| EditorProject::format_relative_script_target(active_script, p))
                        .collect();
                    spawn_quick_pick_chips(
                        &mut commands,
                        body_entity,
                        FieldBinding::TextA,
                        &story_scripts,
                        target,
                    );
                    spawn_text_field(
                        &mut commands,
                        body_entity,
                        "Options",
                        FieldBinding::TextB,
                        reset,
                    );
                    if !*is_call {
                        spawn_bound_chips(
                            &mut commands,
                            body_entity,
                            "Presets",
                            FieldBinding::TextB,
                            &[
                                ("", "Default"),
                                (".{ reset: .session }", "reset: .session"),
                                (".{ reset: .presentation }", "reset: .presentation"),
                                (".{ preload: false }", "preload: false"),
                                (".{ reset: .session, preload: false }", "session + no preload"),
                            ],
                            reset.trim(),
                        );
                    }
                }
                CommandFields::Variable {
                    global,
                    mutable,
                    name,
                    type_annotation,
                    expr,
                } => {
                    if expr.contains('\n') {
                        spawn_multiline_readonly_notice(
                            &mut commands,
                            body_entity,
                            "Multi-line block expression — edit in the Script tab.",
                        );
                    } else {
                        spawn_bool_field(
                            &mut commands,
                            body_entity,
                            "Global (global)",
                            FieldBinding::BoolFlagB,
                            *global,
                        );
                        spawn_bool_field(
                            &mut commands,
                            body_entity,
                            "Mutable (var)",
                            FieldBinding::BoolFlag,
                            *mutable,
                        );
                        spawn_text_field(&mut commands, body_entity, "Identifier", FieldBinding::TextA, name);
                        if !type_annotation.trim().is_empty() {
                            spawn_text_field(
                                &mut commands,
                                body_entity,
                                "Type",
                                FieldBinding::TextC,
                                type_annotation,
                            );
                        }
                        spawn_text_field(
                            &mut commands,
                            body_entity,
                            "Expression",
                            FieldBinding::TextB,
                            expr,
                        );
                        if expr.trim().starts_with('@') {
                            let active_script = project.active_tab.as_deref().unwrap_or("startup.hks");
                            let module_targets: Vec<String> = project
                                .documents
                                .keys()
                                .filter(|p| !project.is_ui_script(p) && p.as_str() != active_script)
                                .map(|p| EditorProject::format_relative_script_target(active_script, p))
                                .collect();
                            spawn_quick_pick_chips(
                                &mut commands,
                                body_entity,
                                FieldBinding::TextB,
                                &module_targets,
                                expr.trim(),
                            );
                        } else {
                            spawn_bound_chips(
                                &mut commands,
                                body_entity,
                                "Value",
                                FieldBinding::TextB,
                                &[
                                    ("false", "false"),
                                    ("true", "true"),
                                    ("0", "0"),
                                    ("\"\"", "\"\""),
                                    (
                                        "profile.read<Bool>(\"cleared\") ?: false",
                                        "Profile Flag",
                                    ),
                                ],
                                expr.trim(),
                            );
                        }
                    }
                }
                CommandFields::Assign { target, expr } => {
                    if expr.contains('\n') {
                        spawn_multiline_readonly_notice(
                            &mut commands,
                            body_entity,
                            "Multi-line assignment — edit in the Script tab.",
                        );
                    } else {
                        spawn_text_field(
                            &mut commands,
                            body_entity,
                            "Target",
                            FieldBinding::TextA,
                            target,
                        );
                        let assignable_vars: Vec<String> = collect_script_variables(&project)
                            .into_iter()
                            .filter(|(_, detail)| {
                                detail.contains("var")
                                    || detail.contains("global")
                                    || detail == "assigned"
                            })
                            .map(|(n, _)| n)
                            .collect();
                        if !assignable_vars.is_empty() {
                            spawn_quick_pick_chips(
                                &mut commands,
                                body_entity,
                                FieldBinding::TextA,
                                &assignable_vars,
                                target.trim(),
                            );
                        }
                        spawn_text_field(
                            &mut commands,
                            body_entity,
                            "Value",
                            FieldBinding::TextB,
                            expr,
                        );
                        spawn_bound_chips(
                            &mut commands,
                            body_entity,
                            "Quick",
                            FieldBinding::TextB,
                            &[("true", "true"), ("false", "false"), ("1", "1"), ("0", "0")],
                            expr.trim(),
                        );
                    }
                }
                CommandFields::AsyncBlock {
                    is_par,
                    exec_mode,
                    handle_name,
                } => {
                    spawn_async_block_inspector(
                        &mut commands,
                        body_entity,
                        &project,
                        item.id,
                        *is_par,
                        *exec_mode,
                        handle_name,
                    );
                }
                CommandFields::ScopedBlock { callee, args } => {
                    spawn_scoped_block_inspector(
                        &mut commands,
                        body_entity,
                        &project,
                        callee,
                        args,
                    );
                }
                CommandFields::AwaitTask { handle, is_cancel } => {
                    spawn_await_task_inspector(
                        &mut commands,
                        body_entity,
                        &project,
                        item.id,
                        handle,
                        *is_cancel,
                    );
                }
                CommandFields::ActionCall {
                    callee,
                    args,
                    awaited,
                    handle_name,
                } => {
                    spawn_action_call_inspector(
                        &mut commands,
                        body_entity,
                        &project,
                        item.id,
                        callee,
                        args,
                        *awaited,
                        handle_name,
                    );
                }
                CommandFields::FluentCall {
                    root_callee,
                    receiver_is_var,
                    builder_type,
                    root_args,
                    modifiers,
                    handle_name,
                } => {
                    spawn_fluent_call_inspector(
                        &mut commands,
                        body_entity,
                        &project,
                        item.id,
                        root_callee,
                        *receiver_is_var,
                        builder_type,
                        root_args,
                        modifiers,
                        handle_name,
                    );
                }
                CommandFields::Raw { code } => {
                    if code.contains('\n') {
                        spawn_multiline_readonly_notice(
                            &mut commands,
                            body_entity,
                            "Multi-line HKS block — edit its nested statements below or open in the Script tab.",
                        );
                    } else {
                        spawn_text_field(
                            &mut commands,
                            body_entity,
                            "HKS Source",
                            FieldBinding::TextA,
                            code,
                        );
                    }
                }
            }

            // Collapsible Raw HKS preview drawer (collapsed by default so normal visual authoring
            // stays clean without raw script clutter, while remaining one click away).
            let raw_preview = truncate_multiline(&item.raw_source, 8, 480);
            let preview_expanded = state.source_preview_expanded;
            let preview_chevron = if preview_expanded {
                Icon::ChevronDown
            } else {
                Icon::ChevronRight
            };
            let preview_box = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        min_width: px(0),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        row_gap: px(4),
                        padding: UiRect::axes(px(8), px(5)),
                        margin: UiRect::top(px(6)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                        overflow: Overflow::clip(),
                    }
                    BackgroundColor({colors::GRAPH_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    Children [
                        Node {
                            width: percent(100),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: px(5),
                        }
                        ToggleSourcePreviewBtn
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_toggle_source_preview)
                        Children [
                            @{icons::icon(preview_chevron, 11.5, colors::TEXT_MUTED)}
                            --
                            Text("Source Preview")
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::REGULAR),
                                font_size: FontSize::Px(11.0),
                            }
                            TextColor({colors::TEXT_MUTED})
                            Pickable::IGNORE
                        ]
                        --
                        Text({raw_preview})
                        Node {
                            display: {if preview_expanded { Display::Flex } else { Display::None }},
                        }
                        InspectorSourcePreview
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(11.0),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        TextLayout { linebreak: LineBreak::AnyCharacter }
                    ]
                })
                .id();
            commands.entity(body_entity).add_child(preview_box);

            // Active script Mutations & Navigation context summary
            spawn_script_context_summary(&mut commands, body_entity, &project);
        }
        InspectorTab::Project => {
            spawn_project_overview(&mut commands, body_entity, &project);
        }
    }
}

fn spawn_script_context_summary(
    commands: &mut Commands,
    parent: Entity,
    project: &EditorProject,
) {
    let Some(active_path) = project.active_tab.as_deref() else {
        return;
    };
    let Some(doc) = project.documents.get(active_path) else {
        return;
    };
    let mutations: Vec<String> = doc
        .commands
        .iter()
        .filter_map(|c| match &c.fields {
            CommandFields::Variable { name, expr, .. } if !name.is_empty() => {
                let short_expr = truncate_single_line(expr, 28);
                Some(format!("{name} = {short_expr}"))
            }
            CommandFields::Assign { target, expr } if !target.is_empty() => {
                let short_expr = truncate_single_line(expr, 28);
                Some(format!("{target} = {short_expr}"))
            }
            _ => None,
        })
        .take(5)
        .collect();
    let incoming: Vec<String> = project
        .graph
        .nodes
        .iter()
        .flat_map(|n| n.outgoing_ports.iter())
        .filter(|p| p.target_script == active_path)
        .map(|p| p.source_script.clone())
        .take(5)
        .collect();
    let outgoing: Vec<String> = project
        .graph
        .nodes
        .iter()
        .flat_map(|n| n.outgoing_ports.iter())
        .filter(|p| p.source_script == active_path)
        .map(|p| {
            if p.is_call {
                format!("call {}", p.target_label)
            } else {
                format!("goto {}", p.target_label)
            }
        })
        .take(5)
        .collect();

    if mutations.is_empty() && incoming.is_empty() && outgoing.is_empty() {
        return;
    }

    let mut lines = Vec::new();
    if !mutations.is_empty() {
        lines.push(format!("Mutations:\n  {}", mutations.join("\n  ")));
    }
    if !incoming.is_empty() {
        lines.push(format!("From: {}", incoming.join(", ")));
    }
    if !outgoing.is_empty() {
        lines.push(format!("To: {}", outgoing.join(", ")));
    }
    let summary_text = lines.join("\n");

    let card = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                min_width: px(0),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(4),
                padding: UiRect::all(px(8)),
                margin: UiRect::top(px(4)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
                overflow: Overflow::clip(),
            }
            BackgroundColor({colors::GRAPH_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Text("Script Navigation & Mutations")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(11.0),
                }
                TextColor({colors::TEXT_MUTED})
                --
                Text({summary_text})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(10.5),
                }
                TextColor({colors::TEXT_PRIMARY})
                TextLayout { linebreak: LineBreak::AnyCharacter }
            ]
        })
        .id();
    commands.entity(parent).add_child(card);
}

fn truncate_single_line(s: &str, max_chars: usize) -> String {
    let first = s.lines().next().unwrap_or("").trim();
    let has_more_lines = s.contains('\n');
    let mut chars = first.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() || has_more_lines {
        format!("{prefix}...")
    } else {
        prefix
    }
}

pub(super) fn truncate_multiline(s: &str, max_lines: usize, max_chars: usize) -> String {
    let mut out = String::new();
    let mut truncated = false;
    for (i, line) in s.lines().enumerate() {
        if i >= max_lines {
            truncated = true;
            break;
        }
        if i > 0 {
            out.push('\n');
        }
        for ch in line.chars() {
            if out.chars().count() >= max_chars {
                truncated = true;
                break;
            }
            out.push(ch);
        }
        if truncated {
            break;
        }
    }
    if truncated {
        out.push_str("\n...");
    }
    out
}

fn on_toggle_source_preview(
    mut press: On<PointerPress>,
    mut state: ResMut<InspectorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    state.source_preview_expanded = !state.source_preview_expanded;
    press.propagate(false);
}

pub(super) fn on_jump_to_command_press(
    mut press: On<PointerPress>,
    q_btns: Query<&JumpToCommandBtn>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(btn) = q_btns.get(press.event_target()) {
        project.select_command(Some(btn.cmd_id));
        project.pending_scroll_to_command = Some(btn.cmd_id);
        press.propagate(false);
    }
}

pub(super) fn on_jump_to_script_line_press(
    mut press: On<PointerPress>,
    q_btns: Query<&JumpToScriptLineBtn>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(btn) = q_btns.get(press.event_target()) {
        project.focus_playing(&btn.path, Some(btn.line));
        press.propagate(false);
    }
}

fn on_play_from_selected_command(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut preview_req: MessageWriter<PreviewLaunchRequest>,
) {
    let Some(path) = project.active_tab.clone() else {
        return;
    };
    if project.is_ui_script(&path)
        || project
            .documents
            .get(&path)
            .is_some_and(|d| crate::model::graph::is_library_module(&d.source))
    {
        project.log_warn("Select a playable story .hks script (not UI or module) to run directly");
        project.bump();
        return;
    }
    let target_line = project.selected_command_item().map(|c| c.line);
    preview_req.write(PreviewLaunchRequest {
        script_path: Some(path),
        target_line,
    });
}
