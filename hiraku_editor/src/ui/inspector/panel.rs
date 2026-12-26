use bevy::feathers::constants::{fonts, size};
use hiraku_petals::{PetalsButton, PetalsButtonVariant, PetalsToolButton, petals_caption};
use bevy::picking::cursor::EntityCursor;
use bevy::prelude::*;
use bevy::text::FontSourceTemplate;
use bevy::ui_widgets::{Activate, ScrollArea};
use bevy::window::{RequestRedraw, SystemCursorIcon};

use crate::icons::{self, Icon};
use crate::layout::{Tooltip, WorkbenchWorkspaceTab};
use crate::model::command_list::semantic::semantic_statement_at;
use crate::model::{AsyncExecMode, CommandFields, CommandItem, EditorProject};
use crate::theme::colors;
use crate::ui::toolbar::PreviewLaunchRequest;
use crate::ui::universal_inspector::UniversalCatalogResolver;
use crate::ui::widgets::{
    PillBadgeSpec, PillTone, SectionToggled, mount_or_reconcile_property_form,
    spawn_collapsible_section, spawn_pill_badge,
};

use super::apply::{
    on_add_choice_option_clicked, on_add_else_branch_clicked, on_add_option_dialogue_clicked,
    on_add_option_goto_clicked, on_add_scene_title_press, on_inspector_property_edited,
    on_remove_scene_title_press,
};
use super::conditions::{active_condition_tree, spawn_condition_editor_into};
use super::fluent::{
    fluent_insertion_builder, spawn_add_fluent_property_button, spawn_fluent_extras,
};
use super::operations::{
    spawn_add_inside_block_buttons, spawn_invocation_extras, spawn_split_deferred_button,
    spawn_task_jump_button,
};
use super::pickers::{on_dropdown_trigger_press, on_inspector_picker_requested};
use super::project::spawn_project_overview;
use super::schema::build_command_inspector_schema;
use super::state::{
    DropdownTarget, DropdownTrigger, InspectorBody, InspectorExtrasRoot, InspectorFooterRoot,
    InspectorFormRoot, InspectorHeaderMeta, InspectorHeaderRoot, InspectorScrollArea,
    InspectorSourcePreview, InspectorState, InspectorTab, InspectorUniversalRoot, JumpToCommandBtn,
    JumpToScriptLineBtn,
};
use super::universal_bridge::{
    mount_live_universal_command_view, on_universal_command_add_modifier,
    on_universal_command_await_toggled, on_universal_command_jump_to_source,
    on_universal_command_overload_selected, on_universal_command_property_edited,
    on_universal_command_statement_action, prepare_live_universal_command_view,
};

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
                    @PetalsToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::Code, 13.5)} },
                        @variant: PetalsButtonVariant::Normal,
                    }
                    Tooltip("Command Inspector")
                    on(on_select_command_tab)
                    --
                    @PetalsToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::FolderTree, 13.5)} },
                        @variant: PetalsButtonVariant::Plain,
                    }
                    Tooltip("Project Overview & Diagnostics")
                    on(on_select_project_tab)
                ]
            ]
            --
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
            ScrollArea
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

fn on_play_from_selected_command(
    _: On<Activate>,
    project: Res<EditorProject>,
    mut preview_req: MessageWriter<PreviewLaunchRequest>,
) {
    let Some(path) = project.active_tab.clone() else {
        return;
    };
    if project.is_ui_script(&path) {
        return;
    }
    let target_line = project.selected_command_item().map(|c| c.line);
    preview_req.write(PreviewLaunchRequest {
        origin_project_root: project.root.clone(),
        origin_project_epoch: project.session_id,
        script_path: Some(path),
        target_line,
        preserve_pause: false,
    });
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

fn on_source_preview_toggled(
    ev: On<SectionToggled>,
    mut state: ResMut<InspectorState>,
) {
    state.source_preview_expanded = ev.expanded;
}

#[allow(clippy::too_many_arguments)]
pub(super) fn rebuild_inspector_on_change(
    workspace_tab: Option<Res<WorkbenchWorkspaceTab>>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<InspectorState>,
    mut universal_catalog: Option<ResMut<UniversalCatalogResolver>>,
    mut q_scroll: Query<&mut ScrollPosition, With<InspectorScrollArea>>,
    q_body: Query<Entity, With<InspectorBody>>,
    q_header: Query<Entity, With<InspectorHeaderRoot>>,
    q_form: Query<Entity, With<InspectorFormRoot>>,
    q_universal: Query<Entity, With<InspectorUniversalRoot>>,
    q_extras: Query<Entity, With<InspectorExtrasRoot>>,
    q_footer: Query<Entity, With<InspectorFooterRoot>>,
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
    let current_doc_gen = project
        .active_tab
        .as_deref()
        .and_then(|p| project.documents.get(p))
        .map(|d| d.source_generation);
    if state.last_revision == project.revision
        && state.last_tab == state.tab
        && state.last_active_script == project.active_tab
        && state.last_selected_command == project.selected_command
        && state.last_doc_source_generation == current_doc_gen
        && state.last_raw_condition_mode == state.raw_condition_mode
        && state.last_condition_draft_revision == state.condition_draft_revision
    {
        return;
    }
    let Ok(body_entity) = q_body.single() else {
        return;
    };

    let selection_changed = state.last_tab != state.tab
        || state.last_active_script != project.active_tab
        || state.last_selected_command != project.selected_command;
    let external_doc_gen_changed = state.last_doc_source_generation != current_doc_gen
        && state.property_session.active_scrub_address().is_none();
    if selection_changed {
        state.reset_command_transient_state();
        state.raw_condition_mode = false;
        state.condition_popout_open = false;
        state.condition_draft = None;
        if let Ok(mut scroll_pos) = q_scroll.single_mut() {
            scroll_pos.y = 0.0;
        }
    } else if external_doc_gen_changed {
        state.property_session.bump_form_generation();
        state.token_anchors.clear();
    }
    state.last_revision = project.revision;
    state.last_tab = state.tab;
    state.last_active_script = project.active_tab.clone();
    state.last_selected_command = project.selected_command;
    state.last_doc_source_generation = current_doc_gen;
    state.last_raw_condition_mode = state.raw_condition_mode;
    state.last_condition_draft_revision = state.condition_draft_revision;
    redraw.write(RequestRedraw);

    match state.tab {
        InspectorTab::Project => {
            commands.entity(body_entity).despawn_children();
            spawn_project_overview(&mut commands, body_entity, &project);
        }
        InspectorTab::Command => {
            project.sync_authoring_index();
            let combined_catalog_rev = project
                .assets_revision
                .wrapping_add(project.authoring_index.index_generation);
            if state.synced_catalog_assets_rev != combined_catalog_rev {
                if let Some(ref mut resolver) = universal_catalog {
                    **resolver = UniversalCatalogResolver::from_editor_project(&project);
                }
                state.synced_catalog_assets_rev = combined_catalog_rev;
            }
            let Some(item) = project.selected_command_item().cloned() else {
                state.draft = None;
                state.semantic_draft = None;
                commands.entity(body_entity).despawn_children();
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

            let semantic_stmt = project.active_tab.clone().and_then(|active| {
                let src = project.documents.get(&active)?.source.clone();
                let ctx = project.semantic_context(&active);
                semantic_statement_at(&ctx, &src, item.span.start)
            });
            state.draft = Some(item.fields.clone());
            state.semantic_draft = semantic_stmt;

            let existing_slots = if !selection_changed {
                if let (Ok(h), Ok(f), Ok(u), Ok(e), Ok(ft)) = (
                    q_header.single(),
                    q_form.single(),
                    q_universal.single(),
                    q_extras.single(),
                    q_footer.single(),
                ) {
                    Some((h, f, u, e, ft))
                } else {
                    None
                }
            } else {
                None
            };

            let (header_root, form_root, universal_root, extras_root, footer_root) =
                match existing_slots {
                    Some((h, f, u, e, ft)) => {
                        commands.entity(h).despawn_children();
                        commands.entity(e).despawn_children();
                        commands.entity(ft).despawn_children();
                        (h, f, u, e, ft)
                    }
                    None => {
                        commands.entity(body_entity).despawn_children();
                        let col = || Node {
                            width: percent(100),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            row_gap: px(6),
                            ..default()
                        };
                        let h = commands.spawn((InspectorHeaderRoot, col())).id();
                        let f = commands
                            .spawn((InspectorFormRoot, col()))
                            .observe(on_inspector_property_edited)
                            .observe(on_inspector_picker_requested)
                            .id();
                        let u = commands
                            .spawn((InspectorUniversalRoot, col()))
                            .observe(on_universal_command_property_edited)
                            .observe(on_universal_command_add_modifier)
                            .observe(on_universal_command_await_toggled)
                            .observe(on_universal_command_overload_selected)
                            .observe(on_universal_command_jump_to_source)
                            .observe(on_universal_command_statement_action)
                            .id();
                        let e = commands.spawn((InspectorExtrasRoot, col())).id();
                        let ft = commands.spawn((InspectorFooterRoot, col())).id();
                        commands
                            .entity(body_entity)
                            .add_children(&[h, f, u, e, ft]);
                        (h, f, u, e, ft)
                    }
                };

            let draft_clone = state.draft.clone().unwrap();
            let sem_clone = state.semantic_draft.clone();
            let (header_meta, mut form) = build_command_inspector_schema(
                &item,
                &draft_clone,
                sem_clone.as_ref(),
                &state,
                &project,
            );
            let universal_view = prepare_live_universal_command_view(
                &item,
                &draft_clone,
                sem_clone.as_ref(),
                &mut form,
                &mut state,
                &project,
            );
            let has_universal_view = universal_view.is_some();

            spawn_inspector_header(&mut commands, header_root, &header_meta, item.line);

            let form_gen = state.form_generation;
            let form_empty = form.sections.is_empty();
            commands.queue(move |world: &mut World| {
                if world.get_entity(form_root).is_ok() {
                    if let Some(mut node) = world.get_mut::<Node>(form_root) {
                        node.display = if form_empty {
                            Display::None
                        } else {
                            Display::Flex
                        };
                    }
                    mount_or_reconcile_property_form(world, form_root, form_gen, form);
                }
            });

            commands.queue(move |world: &mut World| {
                if world.get_entity(universal_root).is_err() {
                    return;
                }
                match universal_view {
                    Some(view) => {
                        if let Some(mut node) = world.get_mut::<Node>(universal_root) {
                            node.display = Display::Flex;
                        }
                        mount_live_universal_command_view(world, universal_root, view);
                    }
                    None => {
                        if let Some(mut node) = world.get_mut::<Node>(universal_root) {
                            node.display = Display::None;
                        }
                        world.entity_mut(universal_root).despawn_children();
                    }
                }
            });

            spawn_command_extras(
                &mut commands,
                extras_root,
                &item,
                &state,
                &project,
                has_universal_view,
            );
            spawn_inspector_footer(
                &mut commands,
                footer_root,
                &item,
                state.source_preview_expanded,
                &project,
            );
        }
    }
}

fn spawn_inspector_header(
    commands: &mut Commands,
    parent: Entity,
    meta: &InspectorHeaderMeta,
    line: usize,
) {
    let accent = meta.accent;
    let glyph = meta.icon;
    let title = meta.title.clone();
    let loc = format!("L{line}");
    let subtitle = meta.subtitle.clone();
    let badge = meta.badge.clone();

    let left_info = commands
        .spawn_scene(bsn! {
            Node {
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(1),
                min_width: px(0),
            }
            Children [
                Text({title})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(13.0),
                }
                TextColor({colors::TEXT_PRIMARY})
            ]
        })
        .id();
    if let Some(sub) = subtitle {
        let sub_ent = commands
            .spawn_scene(bsn! {
                Text({sub})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(10.0),
                }
                TextColor({colors::TEXT_MUTED})
            })
            .id();
        commands.entity(left_info).add_child(sub_ent);
    }

    let left_row = commands
        .spawn_scene(bsn! {
            Node {
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(8),
                min_width: px(0),
            }
            Children [
                Node {
                    width: px(24),
                    height: px(22),
                    flex_shrink: 0.0,
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({accent.with_alpha(0.18)})
                Children [
                    @{icons::icon(glyph, 12.5, accent)}
                ]
            ]
        })
        .id();
    commands.entity(left_row).add_child(left_info);

    let right_row = commands
        .spawn(Node {
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            column_gap: px(6),
            flex_shrink: 0.0,
            ..default()
        })
        .id();
    if let Some(badge_lbl) = badge {
        commands.queue(move |world: &mut World| {
            if world.get_entity(right_row).is_ok() {
                spawn_pill_badge(
                    world,
                    right_row,
                    PillBadgeSpec {
                        label: badge_lbl,
                        tone: PillTone::Neutral,
                        ..default()
                    },
                );
            }
        });
    }
    let play_cluster = commands
        .spawn_scene(bsn! {
            Node {
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(5),
            }
            Children [
                Text({loc})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(11.0),
                }
                TextColor({colors::TEXT_MUTED})
                --
                @PetalsToolButton {
                    @caption: bsn! { @{icons::button_icon_colored(Icon::Play, 12.0, colors::PLAY_GREEN)} },
                    @variant: PetalsButtonVariant::Plain,
                }
                Tooltip("Play Preview from This Command (Shift+F5)")
                on(on_play_from_selected_command)
            ]
        })
        .id();
    commands.entity(right_row).add_child(play_cluster);

    let card = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                column_gap: px(8),
                padding: UiRect::axes(px(8), px(6)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(5)),
            }
            BackgroundColor({colors::PANEL_HEADER_BG})
            BorderColor::all(colors::PANEL_BORDER)
        })
        .id();
    commands.entity(card).add_children(&[left_row, right_row]);
    commands.entity(parent).add_child(card);
}

fn spawn_command_extras(
    commands: &mut Commands,
    parent: Entity,
    item: &CommandItem,
    state: &InspectorState,
    project: &EditorProject,
    has_universal_view: bool,
) {
    match &item.fields {
        CommandFields::Background { .. } | CommandFields::Audio { .. } => {
            if let Some(builder) = fluent_insertion_builder(&item.fields) {
                spawn_add_fluent_property_button(commands, parent, builder);
            }
        }
        CommandFields::Character { name, .. } => {
            let char_entry = project
                .assets
                .engine_catalog
                .characters
                .iter()
                .find(|c| c.id.eq_ignore_ascii_case(name.trim()));
            let motion_lbl = match char_entry {
                Some(c) if !c.motions.is_empty() => format!("Motion ({})...", c.motions.len()),
                _ => "Add .motion(...)...".to_string(),
            };
            let motion_bar = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        column_gap: px(6),
                    }
                    Children [
                        Node {
                            flex_grow: 1.0,
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            justify_content: JustifyContent::SpaceBetween,
                            padding: UiRect::axes(px(8), px(4)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(4)),
                        }
                        BackgroundColor({colors::GRAPH_PORT_BG})
                        BorderColor::all(colors::PANEL_BORDER)
                        DropdownTrigger { target: DropdownTarget::CharacterQuickMotion }
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_dropdown_trigger_press)
                        Children [
                            Text({motion_lbl})
                            TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(10.5) }
                            TextColor({colors::TEXT_PRIMARY})
                            Pickable::IGNORE
                            --
                            @{icons::icon(Icon::ChevronDown, 11.0, colors::TEXT_MUTED)}
                            Pickable::IGNORE
                        ]
                        --
                        Node {
                            flex_grow: 1.0,
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            justify_content: JustifyContent::SpaceBetween,
                            padding: UiRect::axes(px(8), px(4)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(4)),
                        }
                        BackgroundColor({colors::GRAPH_PORT_BG})
                        BorderColor::all(colors::PANEL_BORDER)
                        DropdownTrigger { target: DropdownTarget::CharacterQuickPlay }
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_dropdown_trigger_press)
                        Children [
                            Text("Play Clip...")
                            TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(10.5) }
                            TextColor({colors::TEXT_PRIMARY})
                            Pickable::IGNORE
                            --
                            @{icons::icon(Icon::ChevronDown, 11.0, colors::TEXT_MUTED)}
                            Pickable::IGNORE
                        ]
                    ]
                })
                .id();
            commands.entity(parent).add_child(motion_bar);
            if let Some(builder) = fluent_insertion_builder(&item.fields) {
                spawn_add_fluent_property_button(commands, parent, builder);
            }
        }
        CommandFields::Choice { .. } => {
            let action_row = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(6),
                    }
                    Children [
                        @PetalsButton {
                            @caption: bsn! { @petals_caption("+ Add Choice Option") },
                            @variant: PetalsButtonVariant::Primary,
                        }
                        Tooltip("Add Choice Option")
                        on(on_add_choice_option_clicked)
                    ]
                })
                .id();
            commands.entity(parent).add_child(action_row);
        }
        CommandFields::ChoiceOption { .. } => {
            let action_row = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(6),
                    }
                    Children [
                        @PetalsToolButton {
                            @caption: bsn! { @{icons::button_icon(Icon::Plus, 13.0)} },
                            @variant: PetalsButtonVariant::Normal,
                        }
                        Tooltip("Add Sibling Option")
                        on(on_add_choice_option_clicked)
                        --
                        @PetalsToolButton {
                            @caption: bsn! { @{icons::button_icon(Icon::MessageSquare, 13.0)} },
                            @variant: PetalsButtonVariant::Normal,
                        }
                        Tooltip("Add Dialogue Inside Option")
                        on(on_add_option_dialogue_clicked)
                        --
                        @PetalsToolButton {
                            @caption: bsn! { @{icons::button_icon(Icon::ArrowRight, 13.0)} },
                            @variant: PetalsButtonVariant::Normal,
                        }
                        Tooltip("Add Goto Inside Option")
                        on(on_add_option_goto_clicked)
                    ]
                })
                .id();
            commands.entity(parent).add_child(action_row);
        }
        CommandFields::If {
            condition,
            has_else,
            ..
        } => {
            let cond_tree = active_condition_tree(state, project, condition);
            spawn_condition_editor_into(
                commands,
                parent,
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
                    }
                    Children [
                        @PetalsToolButton {
                            @caption: bsn! { @{icons::button_icon(Icon::MessageSquare, 13.0)} },
                            @variant: PetalsButtonVariant::Normal,
                        }
                        Tooltip("Add Dialogue Inside Branch")
                        on(on_add_option_dialogue_clicked)
                        --
                        @PetalsToolButton {
                            @caption: bsn! { @{icons::button_icon(Icon::ArrowRight, 13.0)} },
                            @variant: PetalsButtonVariant::Normal,
                        }
                        Tooltip("Add Goto Inside Branch")
                        on(on_add_option_goto_clicked)
                    ]
                })
                .id();
            if !*has_else {
                let else_btn = commands
                    .spawn_scene(bsn! {
                        @PetalsButton {
                            @caption: bsn! { @petals_caption("+ Add Else Branch") },
                            @variant: PetalsButtonVariant::Primary,
                        }
                        Tooltip("Add Else Branch")
                        on(on_add_else_branch_clicked)
                    })
                    .id();
                commands.entity(action_row).add_child(else_btn);
            }
            commands.entity(parent).add_child(action_row);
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
                    }
                    Children [
                        @PetalsToolButton {
                            @caption: bsn! { @{icons::button_icon(Icon::MessageSquare, 13.0)} },
                            @variant: PetalsButtonVariant::Normal,
                        }
                        Tooltip("Add Dialogue Inside Else")
                        on(on_add_option_dialogue_clicked)
                        --
                        @PetalsToolButton {
                            @caption: bsn! { @{icons::button_icon(Icon::ArrowRight, 13.0)} },
                            @variant: PetalsButtonVariant::Normal,
                        }
                        Tooltip("Add Goto Inside Else")
                        on(on_add_option_goto_clicked)
                    ]
                })
                .id();
            commands.entity(parent).add_child(action_row);
        }
        CommandFields::While { condition } => {
            let cond_tree = active_condition_tree(state, project, condition);
            spawn_condition_editor_into(
                commands,
                parent,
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
                    }
                    Children [
                        @PetalsToolButton {
                            @caption: bsn! { @{icons::button_icon(Icon::MessageSquare, 13.0)} },
                            @variant: PetalsButtonVariant::Normal,
                        }
                        Tooltip("Add Dialogue Inside Loop")
                        on(on_add_option_dialogue_clicked)
                        --
                        @PetalsToolButton {
                            @caption: bsn! { @{icons::button_icon(Icon::ArrowRight, 13.0)} },
                            @variant: PetalsButtonVariant::Normal,
                        }
                        Tooltip("Add Goto Inside Loop")
                        on(on_add_option_goto_clicked)
                    ]
                })
                .id();
            commands.entity(parent).add_child(action_row);
        }
        CommandFields::AsyncBlock { exec_mode, .. } => {
            if *exec_mode == AsyncExecMode::Handle {
                if let Some(doc) = project.active_doc()
                    && let Some(info) = doc.task_analysis.info_for_cmd(item.id)
                    && let Some(&consumer_cmd) = info.consumer_cmd_indices.first()
                {
                    let line = info.consumer_lines.first().copied().unwrap_or(0);
                    spawn_task_jump_button(
                        commands,
                        parent,
                        consumer_cmd,
                        Icon::CornerDownRight,
                        format!("Jump to Await ({} · L{line})", info.tag),
                    );
                }
            } else {
                spawn_split_deferred_button(commands, parent);
            }
            spawn_add_inside_block_buttons(commands, parent, "Add Inside Group");
        }
        CommandFields::ScopedBlock(_) => {
            spawn_add_inside_block_buttons(commands, parent, "Add Inside Scope");
        }
        CommandFields::AwaitTask { .. } => {
            if let Some(doc) = project.active_doc()
                && !doc.task_analysis.unresolved_awaits.contains(&item.id)
                && let Some(info) = doc.task_analysis.info_for_cmd(item.id)
            {
                spawn_task_jump_button(
                    commands,
                    parent,
                    info.producer_cmd_idx,
                    Icon::ArrowUp,
                    format!("Jump to Task Start ({} · L{})", info.tag, info.producer_line),
                );
            }
        }
        CommandFields::Invoke(inv) => {
            let effective = match &state.semantic_draft {
                Some(crate::model::command_list::semantic::SemanticStatement::Invoke(sem_inv)) => {
                    sem_inv
                }
                _ => inv,
            };
            spawn_invocation_extras(
                commands,
                parent,
                item.id,
                effective,
                project,
                on_add_scene_title_press,
                on_remove_scene_title_press,
            );
        }
        CommandFields::FluentCall {
            builder_type,
            modifiers,
            handle_name,
            ..
        } => {
            spawn_fluent_extras(
                commands,
                parent,
                item,
                builder_type,
                modifiers,
                handle_name,
                project,
                has_universal_view,
            );
        }
        _ => {}
    }
}

fn spawn_inspector_footer(
    commands: &mut Commands,
    parent: Entity,
    item: &CommandItem,
    preview_expanded: bool,
    project: &EditorProject,
) {
    let raw_preview = truncate_multiline(&item.raw_source, 8, 480);
    commands.queue(move |world: &mut World| {
        if world.get_entity(parent).is_err() {
            return;
        }
        let parts = spawn_collapsible_section(
            world,
            parent,
            "inspector_source_preview",
            "Source Preview",
            preview_expanded,
        );
        world
            .entity_mut(parts.root)
            .observe(on_source_preview_toggled);
        let mono_font = world
            .get_resource::<AssetServer>()
            .map(|assets| bevy::text::FontSource::Handle(assets.load(fonts::MONO)))
            .unwrap_or_default();
        world.spawn((
            ChildOf(parts.body),
            InspectorSourcePreview,
            Text::new(raw_preview),
            TextFont {
                font: mono_font,
                font_size: FontSize::Px(11.0),
                ..default()
            },
            TextColor(colors::TEXT_PRIMARY),
            TextLayout {
                linebreak: LineBreak::AnyCharacter,
                ..default()
            },
        ));
    });

    spawn_script_context_summary(commands, parent, project);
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
