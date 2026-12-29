//! Focus-, IME-, Drag-Scrub-, and Popover-safe UI Editor Right Inspector.
//!
//! Replaces full-pane `commands.entity(insp_ent).despawn_children()` tear-downs with persistent
//! slot containers (`MountedUiInspectorSlots`) reconciled incrementally via `PropertySession`,
//! `HksSourceBackend`, `StatementFrame`, and `InvocationInspector`.

use std::hash::{BuildHasher, Hash, Hasher};

use bevy::feathers::constants::fonts;
use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy::text::{EditableText, FontSourceTemplate};
use bevy::ui::InteractionDisabled;
use hiraku_petals::{PetalsTextInput, PetalsTextInputContainer};

use super::actions::{on_ui_field_changed, spawn_button_action_section};
use super::canvas_gestures::on_ui_draft_input_changed;
use super::components::{
    UiDraftField, UiDraftInput, UiFieldInput, UiFieldKind, UiInspectorBody,
};
pub(super) use super::modifiers::on_quick_texture_activated;
use super::modifiers::{
    clear_entity_children, inspect_ui_quick_texture_target, mint_ui_quick_texture_binding,
    mount_or_reconcile_ui_widget_universal_inspector, spawn_trailing_block_modifiers_section,
};
use super::rebuild::widget_icon_and_color;
use super::screen_drawer::spawn_screen_outline_drawer;
use super::state::UiEditorState;
use crate::icons;
use crate::model::EditorProject;
use crate::model::ui_document::{UiWidgetKind, UiWidgetNode};
use crate::theme::colors;
use crate::ui::autocomplete::AutocompleteContext;
use crate::ui::universal_inspector::is_universal_row_active;
use crate::ui::widgets::{
    FieldSync, FormRowLayout, InlineNoticeSpec, NoticeSeverity, QuickPickItem, ValidationState,
    seed_text_field, spawn_form_row, spawn_inline_notice, spawn_quick_pick_chips,
};

#[derive(Clone, Debug, PartialEq, Eq)]
struct ButtonActionFingerprint {
    doc_path: String,
    widget_id: usize,
    on_click_raw: Option<String>,
    code_mode: bool,
    index_gen: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct BlockModifiersFingerprint {
    doc_path: String,
    widget_id: usize,
    callee_name: String,
    modal_param: Option<String>,
    close_return_type: Option<String>,
    entries: Vec<(usize, String, String, Option<String>)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TextureChipsFingerprint {
    doc_path: String,
    widget_id: usize,
    doc_generation: u64,
    form_generation: u64,
    filter: String,
    current_tex: Option<String>,
    is_driven: bool,
    driven_expression: Option<String>,
    tex_count: usize,
}

#[derive(Clone)]
struct WidgetHeaderParts {
    icon_slot: Entity,
    title_text: Entity,
    size_text: Entity,
    last_icon: Option<(char, Color)>,
}

#[derive(Clone)]
struct ControlFlowParts {
    label_entity: Option<Entity>,
    input_entity: Option<Entity>,
}

#[derive(Clone)]
struct TexturePickerParts {
    chips_host: Entity,
    last_fp: Option<TextureChipsFingerprint>,
}

#[derive(Component, Clone)]
pub(super) struct MountedUiInspectorSlots {
    screen_drawer_slot: Entity,
    screen_drawer_fp: Option<u64>,
    empty_hint_slot: Entity,
    widget_header_slot: Entity,
    widget_header_parts: Option<WidgetHeaderParts>,
    control_flow_slot: Entity,
    control_flow_parts: Option<ControlFlowParts>,
    pub(super) universal_inspector_slot: Entity,
    button_action_slot: Entity,
    button_action_fp: Option<ButtonActionFingerprint>,
    block_modifiers_slot: Entity,
    block_modifiers_fp: Option<BlockModifiersFingerprint>,
    texture_picker_slot: Entity,
    texture_picker_parts: Option<TexturePickerParts>,
    diagnostics_slot: Entity,
    diagnostics_fp: Option<Vec<String>>,
    pub(super) pending_slot_retry: bool,
}

pub(super) fn rebuild_right_inspector(
    commands: &mut Commands,
    _project: &EditorProject,
    _state: &UiEditorState,
    q_insp_body: &Query<Entity, With<UiInspectorBody>>,
) {
    let Ok(insp_ent) = q_insp_body.single() else {
        return;
    };
    commands.queue(move |world: &mut World| {
        reconcile_right_inspector_in_world(world, insp_ent);
    });
}

/// Replays deferred secondary inspector slot updates as soon as blocking text focus, IME
/// composition, scalar scrubbing, or open popovers finish.
pub(super) fn retry_deferred_ui_inspector_slots(
    q_slots: Query<(Entity, &MountedUiInspectorSlots), With<UiInspectorBody>>,
    mut commands: Commands,
) {
    for (insp_ent, slots) in &q_slots {
        if !slots.pending_slot_retry {
            continue;
        }
        let s1 = slots.screen_drawer_slot;
        let s2 = slots.button_action_slot;
        let s3 = slots.block_modifiers_slot;
        commands.queue(move |world: &mut World| {
            if world.get_entity(insp_ent).is_err() {
                return;
            }
            if is_universal_row_active(world, s1)
                || is_universal_row_active(world, s2)
                || is_universal_row_active(world, s3)
            {
                return;
            }
            reconcile_right_inspector_in_world(world, insp_ent);
        });
    }
}

pub(super) fn reconcile_right_inspector_in_world(world: &mut World, insp_ent: Entity) {
    if world.get_entity(insp_ent).is_err() {
        return;
    }

    let mut slots = if let Some(existing) = world.get::<MountedUiInspectorSlots>(insp_ent).cloned()
        && world.get_entity(existing.universal_inspector_slot).is_ok()
    {
        existing
    } else {
        clear_entity_children(world, insp_ent);
        let mk_slot = |w: &mut World, gap: f32| {
            w.spawn((
                ChildOf(insp_ent),
                Node {
                    width: percent(100.0),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(gap),
                    ..default()
                },
            ))
            .id()
        };
        let screen_drawer_slot = mk_slot(world, 6.0);
        let empty_hint_slot = mk_slot(world, 4.0);
        let empty_txt = spawn_empty_inspector_hint(world);
        world.entity_mut(empty_hint_slot).add_child(empty_txt);

        let widget_header_slot = mk_slot(world, 4.0);
        let control_flow_slot = mk_slot(world, 4.0);
        let universal_inspector_slot = mk_slot(world, 6.0);
        let button_action_slot = mk_slot(world, 6.0);
        let block_modifiers_slot = mk_slot(world, 6.0);
        let texture_picker_slot = mk_slot(world, 5.0);
        let diagnostics_slot = mk_slot(world, 4.0);

        let created = MountedUiInspectorSlots {
            screen_drawer_slot,
            screen_drawer_fp: None,
            empty_hint_slot,
            widget_header_slot,
            widget_header_parts: None,
            control_flow_slot,
            control_flow_parts: None,
            universal_inspector_slot,
            button_action_slot,
            button_action_fp: None,
            block_modifiers_slot,
            block_modifiers_fp: None,
            texture_picker_slot,
            texture_picker_parts: None,
            diagnostics_slot,
            diagnostics_fp: None,
            pending_slot_retry: false,
        };
        world.entity_mut(insp_ent).insert(created.clone());
        created
    };

    slots.pending_slot_retry = false;

    let (active_doc, active_entry, selected_node, screen_drawer_open, outline_fp, diagnostics) = {
        let Some(state) = world.get_resource::<UiEditorState>() else {
            return;
        };
        let sel_node = state
            .selected_widget
            .and_then(|id| state.model.node(id).cloned());
        (
            state.active_doc.clone(),
            state.active_entry.clone(),
            sel_node,
            state.screen_drawer_open,
            hash_screen_drawer_state(state),
            state.diagnostics.clone(),
        )
    };

    // 1. Screen Header, State & Helpers Drawer (reconciled ONLY when outline/drawer state changes
    //    and no draft input inside it is focused).
    set_slot_visible(world, slots.screen_drawer_slot, active_doc.is_some());
    if active_doc.is_some() {
        let want_fp = Some(outline_fp ^ u64::from(screen_drawer_open));
        if slots.screen_drawer_fp != want_fp {
            if is_universal_row_active(world, slots.screen_drawer_slot) {
                slots.pending_slot_retry = true;
            } else {
                clear_entity_children(world, slots.screen_drawer_slot);
                if let Some(state_snapshot) = world.get_resource::<UiEditorState>() {
                    let st_clone = clone_state_for_screen_drawer(state_snapshot);
                    let drawer_slot = slots.screen_drawer_slot;
                    let mut cmd_queue = bevy::ecs::world::CommandQueue::default();
                    {
                        let mut commands = Commands::new(&mut cmd_queue, world);
                        spawn_screen_outline_drawer(&mut commands, drawer_slot, &st_clone);
                    }
                    cmd_queue.apply(world);
                }
                slots.screen_drawer_fp = want_fp;
            }
        }
    } else {
        slots.screen_drawer_fp = None;
    }

    let Some(node) = selected_node else {
        set_slot_visible(world, slots.empty_hint_slot, true);
        set_slot_visible(world, slots.widget_header_slot, false);
        set_slot_visible(world, slots.control_flow_slot, false);
        set_slot_visible(world, slots.universal_inspector_slot, false);
        set_slot_visible(world, slots.button_action_slot, false);
        set_slot_visible(world, slots.block_modifiers_slot, false);
        set_slot_visible(world, slots.texture_picker_slot, false);
        set_slot_visible(world, slots.diagnostics_slot, false);
        world.entity_mut(insp_ent).insert(slots);
        return;
    };

    set_slot_visible(world, slots.empty_hint_slot, false);

    // 2. Widget Header Card (updated 100% in-place!).
    set_slot_visible(world, slots.widget_header_slot, true);
    reconcile_widget_header_in_place(world, slots.widget_header_slot, &node, &mut slots.widget_header_parts);

    let doc_path = active_doc.clone().unwrap_or_else(|| "ui/screen.hks".into());

    if node.kind.is_control_flow() {
        // 3a. Control-flow (`IfBranch` / `LoopBlock` / `ElseBranch`) condition field (focus-safe!).
        set_slot_visible(world, slots.universal_inspector_slot, false);
        set_slot_visible(world, slots.button_action_slot, false);
        set_slot_visible(world, slots.block_modifiers_slot, false);
        set_slot_visible(world, slots.texture_picker_slot, false);

        let has_cond = node.content_raw.is_some();
        set_slot_visible(world, slots.control_flow_slot, has_cond);
        if let Some(cond_raw) = &node.content_raw {
            let lbl = match node.kind {
                UiWidgetKind::IfBranch => "If Condition",
                UiWidgetKind::LoopBlock => "While Condition",
                _ => "Condition",
            };
            reconcile_control_flow_condition_in_place(
                world,
                slots.control_flow_slot,
                lbl,
                cond_raw,
                &mut slots.control_flow_parts,
            );
        }
    } else {
        // 3b. `PropertySession` + `HksSourceBackend` + `StatementFrame` / `InvocationInspector`!
        set_slot_visible(world, slots.control_flow_slot, false);
        set_slot_visible(world, slots.universal_inspector_slot, true);
        mount_or_reconcile_ui_widget_universal_inspector(
            world,
            slots.universal_inspector_slot,
            &doc_path,
            active_entry.as_deref(),
            &node,
        );

        // 4. Semantic `.onClick` Button Action Editor (focus-safe!).
        let show_btn_action = node.kind == UiWidgetKind::Button || node.on_click_raw.is_some();
        set_slot_visible(world, slots.button_action_slot, show_btn_action);
        if show_btn_action {
            let (code_mode, idx_gen) = {
                let st = world.resource::<UiEditorState>();
                let pr = world.resource::<EditorProject>();
                (st.on_click_code_mode, st.effective_index(pr).index_generation)
            };
            let want_btn_fp = Some(ButtonActionFingerprint {
                doc_path: doc_path.clone(),
                widget_id: node.id,
                on_click_raw: node.on_click_raw.clone(),
                code_mode,
                index_gen: idx_gen,
            });
            if slots.button_action_fp != want_btn_fp {
                if is_universal_row_active(world, slots.button_action_slot) {
                    slots.pending_slot_retry = true;
                } else {
                    clear_entity_children(world, slots.button_action_slot);
                    let action_slot = slots.button_action_slot;
                    let node_clone = node.clone();
                    world.resource_scope(|world, project: Mut<EditorProject>| {
                        world.resource_scope(|world, state: Mut<UiEditorState>| {
                            let mut cmd_queue = bevy::ecs::world::CommandQueue::default();
                            {
                                let mut commands = Commands::new(&mut cmd_queue, world);
                                spawn_button_action_section(
                                    &mut commands,
                                    action_slot,
                                    &project,
                                    &state,
                                    &node_clone,
                                );
                            }
                            cmd_queue.apply(world);
                        });
                    });
                    slots.button_action_fp = want_btn_fp;
                }
            }
        } else {
            slots.button_action_fp = None;
        }

        // 5. Trailing-Block Callback & State Content Modifiers (focus-safe!).
        set_slot_visible(world, slots.block_modifiers_slot, true);
        let skip_onclick = show_btn_action;
        let block_entries: Vec<(usize, String, String, Option<String>)> = node
            .modifiers
            .iter()
            .enumerate()
            .filter(|(_, m)| {
                (m.block_raw.is_some()
                    || crate::model::ui_document::ui_modifier_requires_trailing_block(&m.method))
                    && !(skip_onclick && m.method == "onClick")
            })
            .map(|(i, m)| (i, m.method.clone(), m.args_raw.clone(), m.block_raw.clone()))
            .collect();
        let (modal_param, close_return_type) = {
            let ui_state = world.resource::<UiEditorState>();
            let active_entry = ui_state.model.outline.active_entry();
            (
                active_entry.and_then(|e| e.modal_context_param_name().map(str::to_string)),
                active_entry.and_then(|e| e.close_return_type.clone()),
            )
        };
        let want_block_fp = Some(BlockModifiersFingerprint {
            doc_path: doc_path.clone(),
            widget_id: node.id,
            callee_name: node.callee_name.clone(),
            modal_param: modal_param.clone(),
            close_return_type: close_return_type.clone(),
            entries: block_entries,
        });
        if slots.block_modifiers_fp != want_block_fp {
            if is_universal_row_active(world, slots.block_modifiers_slot) {
                slots.pending_slot_retry = true;
            } else {
                clear_entity_children(world, slots.block_modifiers_slot);
                let block_slot = slots.block_modifiers_slot;
                let node_clone = node.clone();
                let mut cmd_queue = bevy::ecs::world::CommandQueue::default();
                {
                    let mut commands = Commands::new(&mut cmd_queue, world);
                    spawn_trailing_block_modifiers_section(
                        &mut commands,
                        block_slot,
                        &node_clone,
                        modal_param.as_deref(),
                        close_return_type.as_deref(),
                    );
                }
                cmd_queue.apply(world);
                slots.block_modifiers_fp = want_btn_or_block_fp(want_block_fp);
            }
        }

        // 6. Quick Texture Picker (`TextureFilter` input stays mounted persistently without
        //    ever losing focus as the user types filter characters!).
        let show_tex_picker = matches!(node.kind, UiWidgetKind::Image | UiWidgetKind::Button);
        set_slot_visible(world, slots.texture_picker_slot, show_tex_picker);
        if show_tex_picker {
            reconcile_quick_texture_picker_in_place(
                world,
                slots.texture_picker_slot,
                &doc_path,
                &node,
                &mut slots.texture_picker_parts,
            );
        }
    }

    // 7. Diagnostics slot (updates ONLY when `diagnostics` changes!).
    let has_diags = !diagnostics.is_empty();
    set_slot_visible(world, slots.diagnostics_slot, has_diags);
    let want_diag_fp = Some(diagnostics.clone());
    if slots.diagnostics_fp != want_diag_fp {
        clear_entity_children(world, slots.diagnostics_slot);
        if has_diags {
            let d_hdr = spawn_section_title_in_world(world, "UI DIAGNOSTICS");
            world.entity_mut(slots.diagnostics_slot).add_child(d_hdr);
            let diag_host = world
                .spawn((
                    ChildOf(slots.diagnostics_slot),
                    Node {
                        width: percent(100.0),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        row_gap: px(4.0),
                        ..default()
                    },
                ))
                .id();
            for message in diagnostics.into_iter().take(6) {
                spawn_inline_notice(
                    world,
                    diag_host,
                    InlineNoticeSpec {
                        severity: NoticeSeverity::Error,
                        title: None,
                        message,
                    },
                );
            }
        }
        slots.diagnostics_fp = want_diag_fp;
    }

    world.entity_mut(insp_ent).insert(slots);
}

#[inline]
fn want_btn_or_block_fp<T>(v: Option<T>) -> Option<T> {
    v
}

fn set_slot_visible(world: &mut World, entity: Entity, is_visible: bool) {
    if let Some(mut node) = world.get_mut::<Node>(entity) {
        node.display = if is_visible {
            Display::Flex
        } else {
            Display::None
        };
    }
}

fn hash_screen_drawer_state(state: &UiEditorState) -> u64 {
    let mut hasher = foldhash::fast::FixedState::with_seed(0).build_hasher();
    state.active_doc.hash(&mut hasher);
    state.active_entry.hash(&mut hasher);
    for e in &state.model.outline.entries {
        e.name.hash(&mut hasher);
        e.modal_param_name.hash(&mut hasher);
        e.modal_props_type.hash(&mut hasher);
        e.close_return_type.hash(&mut hasher);
        for p in &e.params {
            p.name.hash(&mut hasher);
            p.ty_raw.hash(&mut hasher);
        }
        for cp in &e.context_params {
            cp.name.hash(&mut hasher);
            cp.ty_raw.hash(&mut hasher);
        }
    }
    for imp in &state.model.outline.imports {
        imp.names.hash(&mut hasher);
        imp.module_raw.hash(&mut hasher);
        imp.span.hash(&mut hasher);
    }
    for sv in &state.model.outline.state_vars {
        sv.is_global.hash(&mut hasher);
        sv.mutable.hash(&mut hasher);
        sv.name.hash(&mut hasher);
        sv.ty_raw.hash(&mut hasher);
        sv.value_raw.hash(&mut hasher);
        sv.span.hash(&mut hasher);
    }
    for hf in &state.model.outline.helpers {
        hf.exported.hash(&mut hasher);
        hf.name.hash(&mut hasher);
        hf.return_type_raw.hash(&mut hasher);
        hf.span.hash(&mut hasher);
        for p in &hf.params {
            p.name.hash(&mut hasher);
            p.ty_raw.hash(&mut hasher);
        }
    }
    hasher.finish()
}

fn clone_state_for_screen_drawer(src: &UiEditorState) -> UiEditorState {
    UiEditorState {
        active_doc: src.active_doc.clone(),
        active_entry: src.active_entry.clone(),
        screen_drawer_open: src.screen_drawer_open,
        model: src.model.clone(),
        draft_param_name: src.draft_param_name.clone(),
        draft_param_type: src.draft_param_type.clone(),
        draft_import_names: src.draft_import_names.clone(),
        draft_import_module: src.draft_import_module.clone(),
        draft_var_name: src.draft_var_name.clone(),
        draft_var_type: src.draft_var_type.clone(),
        draft_var_init: src.draft_var_init.clone(),
        draft_helper_name: src.draft_helper_name.clone(),
        draft_helper_params: src.draft_helper_params.clone(),
        draft_helper_ret: src.draft_helper_ret.clone(),
        draft_helper_body: src.draft_helper_body.clone(),
        ..UiEditorState::default()
    }
}

fn spawn_empty_inspector_hint(world: &mut World) -> Entity {
    if world.contains_resource::<AssetServer>()
        && world.contains_resource::<Assets<bevy::scene::ScenePatch>>()
    {
        world
            .spawn_scene(bsn! {
                Text("Select a UI screen or widget to inspect and edit its layout.")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(11.5),
                }
                TextColor({colors::TEXT_MUTED})
            })
            .expect("spawn empty inspector hint")
            .id()
    } else {
        world
            .spawn((
                Text::new("Select a UI screen or widget to inspect and edit its layout."),
                TextColor(colors::TEXT_MUTED),
            ))
            .id()
    }
}

fn reconcile_widget_header_in_place(
    world: &mut World,
    slot: Entity,
    node: &UiWidgetNode,
    parts_slot: &mut Option<WidgetHeaderParts>,
) {
    let (glyph, accent) = widget_icon_and_color(node.kind);
    let title_str = node.kind.display_name().to_string();
    let size_str = format!(
        "{}×{}",
        node.resolved_rect[2].round() as i32,
        node.resolved_rect[3].round() as i32
    );

    let can_bsn = world.contains_resource::<AssetServer>()
        && world.contains_resource::<Assets<bevy::scene::ScenePatch>>();

    let parts = if let Some(existing) = parts_slot.as_mut()
        && world.get_entity(existing.title_text).is_ok()
        && world.get_entity(existing.size_text).is_ok()
    {
        existing
    } else {
        clear_entity_children(world, slot);
        let card = world
            .spawn((
                ChildOf(slot),
                Node {
                    width: percent(100.0),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    padding: UiRect::axes(px(8.0), px(6.0)),
                    border: UiRect::all(px(1.0)),
                    border_radius: BorderRadius::all(px(5.0)),
                    ..default()
                },
                BackgroundColor(colors::PANEL_HEADER_BG),
                BorderColor::all(colors::PANEL_BORDER),
            ))
            .id();
        let left = world
            .spawn((
                ChildOf(card),
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(6.0),
                    ..default()
                },
            ))
            .id();
        let icon_slot = world.spawn((ChildOf(left), Node::default())).id();
        let title_text = if can_bsn {
            let e = world
                .spawn_scene(bsn! {
                    Text({title_str.clone()})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(12.0),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                })
                .expect("spawn widget header title")
                .id();
            world.entity_mut(e).insert(ChildOf(left));
            e
        } else {
            world
                .spawn((
                    ChildOf(left),
                    Text::new(title_str.clone()),
                    TextColor(colors::TEXT_PRIMARY),
                ))
                .id()
        };
        let size_text = if can_bsn {
            let e = world
                .spawn_scene(bsn! {
                    Text({size_str.clone()})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({colors::TEXT_MUTED})
                })
                .expect("spawn widget header size")
                .id();
            world.entity_mut(e).insert(ChildOf(card));
            e
        } else {
            world
                .spawn((
                    ChildOf(card),
                    Text::new(size_str.clone()),
                    TextColor(colors::TEXT_MUTED),
                ))
                .id()
        };
        *parts_slot = Some(WidgetHeaderParts {
            icon_slot,
            title_text,
            size_text,
            last_icon: None,
        });
        parts_slot.as_mut().unwrap()
    };

    if parts.last_icon != Some((glyph.unicode(), accent)) {
        clear_entity_children(world, parts.icon_slot);
        if can_bsn {
            let ic = world
                .spawn_scene(bsn! { @{icons::icon(glyph, 13.0, accent)} })
                .expect("spawn widget header icon")
                .id();
            world.entity_mut(ic).insert(ChildOf(parts.icon_slot));
        }
        parts.last_icon = Some((glyph.unicode(), accent));
    }
    if let Some(mut t) = world.get_mut::<Text>(parts.title_text)
        && t.0 != title_str
    {
        t.0 = title_str;
    }
    if let Some(mut s) = world.get_mut::<Text>(parts.size_text)
        && s.0 != size_str
    {
        s.0 = size_str;
    }
}

fn reconcile_control_flow_condition_in_place(
    world: &mut World,
    slot: Entity,
    label_str: &str,
    seed: &str,
    parts_slot: &mut Option<ControlFlowParts>,
) {
    let valid = parts_slot.as_ref().is_some_and(|p| {
        p.input_entity.is_some_and(|e| world.get_entity(e).is_ok())
    });
    if !valid {
        clear_entity_children(world, slot);
        let row = spawn_form_row(
            world,
            slot,
            label_str,
            FormRowLayout::Vertical,
            None,
            false,
            &ValidationState::Valid,
        );
        let can_bsn = world.contains_resource::<AssetServer>()
            && world.contains_resource::<Assets<bevy::scene::ScenePatch>>();
        let mut inner_input = None;
        if can_bsn {
            let box_ent = world
                .spawn_scene(bsn! {
                    @PetalsTextInputContainer
                    Node {
                        width: percent(100),
                        height: px(25),
                        align_items: AlignItems::Center,
                    }
                    Children [
                        @PetalsTextInput
                        UiFieldInput({UiFieldKind::Content})
                        on(on_ui_field_changed)
                    ]
                })
                .expect("spawn control flow condition input")
                .id();
            world.entity_mut(box_ent).insert(ChildOf(row.control));
            if let Some(children) = world.get::<Children>(box_ent).map(|c| c.to_vec()) {
                for ch in children {
                    if let Some(mut editable) = world.get_mut::<EditableText>(ch) {
                        editable.pending_edits.clear();
                        editable.pending_paste = None;
                        editable.editor_mut().set_text(seed);
                        world.entity_mut(ch).insert((
                            FieldSync {
                                last_committed: seed.to_owned(),
                                pending_seed: None,
                            },
                            AutocompleteContext::HksCode,
                        ));
                        inner_input = Some(ch);
                    }
                }
            }
        } else {
            let inp = crate::ui::widgets::spawn_text_field(world, row.control, seed, "", true);
            world
                .entity_mut(inp)
                .insert(UiFieldInput(UiFieldKind::Content))
                .observe(on_ui_field_changed);
            inner_input = Some(inp);
        }
        *parts_slot = Some(ControlFlowParts {
            label_entity: Some(row.label),
            input_entity: inner_input,
        });
        return;
    }

    let parts = parts_slot.as_ref().unwrap();
    if let Some(lbl_ent) = parts.label_entity
        && let Some(mut t) = world.get_mut::<Text>(lbl_ent)
        && t.0 != label_str
    {
        t.0 = label_str.to_owned();
    }
    if let Some(inp) = parts.input_entity {
        let focused = world
            .get_resource::<InputFocus>()
            .and_then(InputFocus::get)
            == Some(inp);
        if !focused
            && let Ok((mut editable, mut sync)) = world
                .entity_mut(inp)
                .get_components_mut::<(&mut EditableText, &mut FieldSync)>()
        {
            seed_text_field(&mut editable, &mut sync, seed.to_owned());
        }
    }
}

fn reconcile_quick_texture_picker_in_place(
    world: &mut World,
    slot: Entity,
    doc_path: &str,
    node: &UiWidgetNode,
    parts_slot: &mut Option<TexturePickerParts>,
) {
    let (filter_text, tex_candidates, tex_total) = {
        let state = world.resource::<UiEditorState>();
        let project = world.resource::<EditorProject>();
        let filter = state.texture_filter.clone();
        let candidates: Vec<String> = project
            .assets
            .matching_texture_ids(filter.trim(), 16)
            .into_iter()
            .map(str::to_owned)
            .collect();
        (
            filter,
            candidates,
            project.assets.engine_catalog.textures.len(),
        )
    };

    let Some(target_info) = inspect_ui_quick_texture_target(world, doc_path, node) else {
        return;
    };
    let current_tex = target_info.current_literal.clone();

    let valid = parts_slot
        .as_ref()
        .is_some_and(|p| world.get_entity(p.chips_host).is_ok());

    if !valid {
        clear_entity_children(world, slot);
        let t_hdr = spawn_section_title_in_world(world, "QUICK TEXTURE PICKER");
        world.entity_mut(slot).add_child(t_hdr);

        if world.contains_resource::<AssetServer>()
            && world.contains_resource::<Assets<bevy::scene::ScenePatch>>()
        {
            let filter_box = world
                .spawn_scene(bsn! {
                    @PetalsTextInputContainer
                    Node {
                        width: percent(100),
                        height: px(22),
                        align_items: AlignItems::Center,
                    }
                    Children [
                        @PetalsTextInput
                        UiDraftInput(UiDraftField::TextureFilter)
                        on(on_ui_draft_input_changed)
                    ]
                })
                .expect("spawn texture filter input")
                .id();
            world.entity_mut(filter_box).insert(ChildOf(slot));
            if let Some(children) = world.get::<Children>(filter_box).map(|c| c.to_vec()) {
                for ch in children {
                    if let Some(mut editable) = world.get_mut::<EditableText>(ch) {
                        editable.pending_edits.clear();
                        editable.pending_paste = None;
                        editable.editor_mut().set_text(&filter_text);
                        world.entity_mut(ch).insert(FieldSync {
                            last_committed: filter_text.clone(),
                            pending_seed: None,
                        });
                    }
                }
            }
        } else {
            let inp = crate::ui::widgets::spawn_text_field(
                world,
                slot,
                &filter_text,
                "Filter textures…",
                false,
            );
            world
                .entity_mut(inp)
                .insert(UiDraftInput(UiDraftField::TextureFilter))
                .observe(on_ui_draft_input_changed);
        }

        let chips_host = world
            .spawn((
                ChildOf(slot),
                Node {
                    width: percent(100.0),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(4.0),
                    ..default()
                },
            ))
            .id();
        *parts_slot = Some(TexturePickerParts {
            chips_host,
            last_fp: None,
        });
    }

    let parts = parts_slot.as_mut().unwrap();
    let want_fp = TextureChipsFingerprint {
        doc_path: doc_path.to_owned(),
        widget_id: node.id,
        doc_generation: target_info.doc_generation,
        form_generation: target_info.form_generation,
        filter: filter_text,
        current_tex: current_tex.clone(),
        is_driven: target_info.is_driven,
        driven_expression: target_info.driven_expression.clone(),
        tex_count: tex_total,
    };

    if parts.last_fp.as_ref() != Some(&want_fp) {
        clear_entity_children(world, parts.chips_host);
        if target_info.is_driven {
            let expr = target_info
                .driven_expression
                .as_deref()
                .unwrap_or("expression");
            spawn_inline_notice(
                world,
                parts.chips_host,
                InlineNoticeSpec {
                    severity: NoticeSeverity::Info,
                    title: None,
                    message: format!(
                        "Driven by `{expr}` — clear fx driver above before picking a literal texture."
                    ),
                },
            );
        }
        if !tex_candidates.is_empty() {
            let items: Vec<QuickPickItem> = tex_candidates
                .into_iter()
                .map(|tid| QuickPickItem {
                    badge: (current_tex.as_deref() == Some(tid.as_str()))
                        .then(|| "active".into()),
                    label: tid.clone(),
                    value: tid,
                })
                .collect();
            let binding = mint_ui_quick_texture_binding(world, &target_info);
            let group = spawn_quick_pick_chips(world, parts.chips_host, &items);
            world
                .entity_mut(group)
                .insert(binding)
                .observe(on_quick_texture_activated);
            if target_info.is_driven {
                world.entity_mut(group).insert(InteractionDisabled);
                if let Some(children) = world.get::<Children>(group).map(|c| c.to_vec()) {
                    for ch in children {
                        world.entity_mut(ch).insert(InteractionDisabled);
                    }
                }
            }
        }
        parts.last_fp = Some(want_fp);
    }
}

fn spawn_section_title_in_world(world: &mut World, title: &str) -> Entity {
    let text = title.to_string();
    if world.contains_resource::<AssetServer>()
        && world.contains_resource::<Assets<bevy::scene::ScenePatch>>()
    {
        world
            .spawn_scene(bsn! {
                Text({text})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(9.5),
                }
                TextColor({colors::TEXT_MUTED})
            })
            .expect("spawn section title")
            .id()
    } else {
        world
            .spawn((Text::new(text), TextColor(colors::TEXT_MUTED)))
            .id()
    }
}

pub(super) fn spawn_section_title(commands: &mut Commands, title: &str) -> Entity {
    let text = title.to_string();
    commands
        .spawn_scene(bsn! {
            Text({text})
            TextFont {
                font: FontSourceTemplate::Handle(fonts::BOLD),
                font_size: FontSize::Px(9.5),
            }
            TextColor({colors::TEXT_MUTED})
        })
        .id()
}

fn autocomplete_for_ui_field(kind: UiFieldKind) -> Option<AutocompleteContext> {
    match kind {
        UiFieldKind::OnClickSfxTrack | UiFieldKind::OnClickBgmTrack => {
            Some(AutocompleteContext::Audio)
        }
        UiFieldKind::Content
        | UiFieldKind::OnClick
        | UiFieldKind::OnClickProfileVal
        | UiFieldKind::OnClickOpenProps
        | UiFieldKind::OnClickCloseVal
        | UiFieldKind::OnClickStateVal => Some(AutocompleteContext::HksCode),
        _ => None,
    }
}

/// Synchronously initializes the `EditableText` buffer and attaches `FieldSync` on a newly
/// spawned `@PetalsTextInputContainer`'s inner input child, avoiding next-frame `SelectAll+Insert`
/// flashes and zeroing out spurious seed/caret `TextEditChange` notifications.
pub(super) fn init_seeded_input(commands: &mut Commands, container: Entity, seed: String) {
    commands.queue(move |world: &mut World| {
        let Some(children) = world.get::<Children>(container).map(|c| c.to_vec()) else {
            return;
        };
        for child in children {
            if let Some(mut editable) = world.get_mut::<EditableText>(child) {
                editable.pending_edits.clear();
                editable.pending_paste = None;
                editable.editor_mut().set_text(&seed);
                world.entity_mut(child).insert(FieldSync {
                    last_committed: seed.clone(),
                    pending_seed: None,
                });
            }
        }
    });
}

pub(super) fn spawn_single_field_row(
    commands: &mut Commands,
    label: &str,
    kind: UiFieldKind,
    seed: String,
) -> Entity {
    spawn_validated_field_row(commands, label, kind, seed, ValidationState::Valid)
}

pub(super) fn spawn_validated_field_row(
    commands: &mut Commands,
    label: &str,
    kind: UiFieldKind,
    seed: String,
    validation: ValidationState,
) -> Entity {
    let lbl = label.to_string();
    let host = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Column,
            ..default()
        })
        .id();
    let input_container = commands
        .spawn_scene(bsn! {
            @PetalsTextInputContainer
            Node {
                width: percent(100),
                height: px(25),
                align_items: AlignItems::Center,
            }
            Children [
                @PetalsTextInput
                UiFieldInput({kind})
                on(on_ui_field_changed)
            ]
        })
        .id();
    init_seeded_input(commands, input_container, seed);
    let auto_ctx = autocomplete_for_ui_field(kind);
    commands.queue(move |world: &mut World| {
        if world.get_entity(host).is_ok() && world.get_entity(input_container).is_ok() {
            if let Some(ctx) = auto_ctx
                && let Some(children) = world.get::<Children>(input_container).map(|c| c.to_vec())
            {
                for child in children {
                    if world.get::<UiFieldInput>(child).is_some() {
                        world.entity_mut(child).insert(ctx);
                    }
                }
            }
            let row = spawn_form_row(
                world,
                host,
                &lbl,
                FormRowLayout::Vertical,
                None,
                false,
                &validation,
            );
            world.entity_mut(row.control).add_child(input_container);
        }
    });
    host
}
