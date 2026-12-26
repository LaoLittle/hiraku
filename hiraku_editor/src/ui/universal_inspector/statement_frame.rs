//! Layer 4A `StatementFrame` — thin composable syntax header wrapper for HKS language constructs
//! (`Dialogue`, `Choice`, `Branch`, `Binding`, and `BlockWrapper` / `CallableRole::TrailingBody` /
//! `CallableRole::ContentBuilder`), mounting standard Layer-3 `PropertyRowShell` slots and/or
//! Layer-4B `InvocationInspector` views inside (Astra Architecture Review §2.4, §9.2–9.3).

use bevy::{prelude::*, ui::InteractionDisabled, ui_widgets::Activate};
use hiraku_petals::{
    BorderToken, Icon, PetalsPalette, PillBadgeSpec, PillTone, RADIUS, SMALL_SIZE, SegmentOption,
    SegmentSelected, SurfaceToken, TextToken, WidgetStyle,
    controls::helpers::{
        button, column, glyph, horizontal, label, visible, widget_font,
    },
    paint_widget_styles, set_segment_selection, spawn_pill_badge, spawn_segmented_chips,
};
use hiraku_schema::{CallableRole, InvocationSchema, SignatureKey};

use crate::model::EditorProject;
use crate::model::universal_inspector::{PropertyAddress, PropertySession};

use super::context::{
    SchemaCatalog, UniversalRowSpec, UniversalStatementAction, UniversalStatementActionRequested,
};
use super::invocation::{
    ExecutionContractSpec, InvocationInspectorSpec, build_invocation_inspector_spec,
    mount_or_reconcile_invocation_inspector_with_target,
};
use super::reconcile::{
    UniversalFormSpec, UniversalSectionSpec, mount_or_reconcile_universal_form_with_target,
};

/// Syntax form of an HKS dialogue statement (`actor: "..."` vs `say(...)` / `sayWithReading(...)`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatementDialogueMode {
    ColonSyntax,
    SayCall,
}

/// Control-flow keyword of an HKS branch statement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BranchKeyword {
    If,
    When,
    While,
}

impl BranchKeyword {
    pub const fn label(self) -> &'static str {
        match self {
            Self::If => "if",
            Self::When => "when",
            Self::While => "while",
        }
    }
}

/// Declaration or mutation keyword of an HKS variable binding statement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindingKeyword {
    Let,
    Var,
    Assign,
}

impl BindingKeyword {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Let => "let",
            Self::Var => "var",
            Self::Assign => "=",
        }
    }
}

/// Single value slot inside a `StatementFrame` rendered by Layer-3 `PropertyRowShell`.
#[derive(Clone, Debug)]
pub struct StatementSlotSpec {
    pub row: UniversalRowSpec,
}

impl StatementSlotSpec {
    pub fn new(row: UniversalRowSpec) -> Self {
        Self { row }
    }
}

/// Right-hand side of a `StatementFrameKind::Binding` (`let task = char("akari").show()` vs
/// `let speed = 1.5`).
#[derive(Clone, Debug)]
pub enum StatementRhsSpec {
    ValueSlot(Box<StatementSlotSpec>),
    Invocation(Box<InvocationInspectorSpec>),
}

/// The five HKS language-syntax statement frames (`Astra §2.4, §9.2–9.3`).
#[derive(Clone, Debug)]
pub enum StatementFrameKind {
    Dialogue {
        mode: StatementDialogueMode,
        speaker_slot: Option<StatementSlotSpec>,
        text_slot: StatementSlotSpec,
    },
    Choice {
        prompt_slot: Option<StatementSlotSpec>,
        option_count: usize,
    },
    Branch {
        keyword: BranchKeyword,
        condition_slot: StatementSlotSpec,
        has_else: bool,
    },
    Binding {
        keyword: BindingKeyword,
        binding_name: String,
        rhs: StatementRhsSpec,
    },
    BlockWrapper {
        role: CallableRole,
        body_statement_count: usize,
        invocation: Box<InvocationInspectorSpec>,
    },
}

/// Complete specification for mounting or reconciling a Layer-4A `StatementFrame`.
#[derive(Clone, Debug)]
pub struct StatementFrameSpec {
    pub form_generation: u64,
    pub schemas: SchemaCatalog,
    pub kind: StatementFrameKind,
}

impl StatementFrameSpec {
    /// Returns `true` when `invocation` requires a `BlockWrapper` frame (`CallableRole::TrailingBody`,
    /// `CallableRole::ContentBuilder`, or an overload whose final formal parameter has
    /// `is_trailing_callable == true`, replacing legacy hardcoded `"story.withInput"` string checks!).
    pub fn invocation_is_block_wrapper(
        invocation: &InvocationSchema,
        active_signature: Option<&SignatureKey>,
    ) -> bool {
        if matches!(
            invocation.role,
            CallableRole::TrailingBody | CallableRole::ContentBuilder
        ) {
            return true;
        }
        let overload = active_signature
            .and_then(|sig| invocation.overload(sig))
            .or_else(|| invocation.overloads.first());
        overload.is_some_and(|ov| ov.params.iter().any(|p| p.is_trailing_callable))
    }

    /// Wraps an [`InvocationInspectorSpec`] in a `StatementFrameKind::BlockWrapper`.
    pub fn block_wrapper(
        invocation_spec: InvocationInspectorSpec,
        body_statement_count: usize,
    ) -> Self {
        let role = if matches!(
            invocation_spec.invocation.role,
            CallableRole::TrailingBody | CallableRole::ContentBuilder
        ) {
            invocation_spec.invocation.role
        } else {
            CallableRole::TrailingBody
        };
        Self {
            form_generation: invocation_spec.form.form_generation,
            schemas: invocation_spec.form.schemas.clone(),
            kind: StatementFrameKind::BlockWrapper {
                role,
                body_statement_count,
                invocation: Box::new(invocation_spec),
            },
        }
    }
}

/// Marker component placed on the syntax header bar of a mounted `StatementFrame`.
#[derive(Component, Clone, Debug, PartialEq, Eq)]
pub struct UniversalStatementHeader {
    pub construct_tag: String,
    pub title: String,
}

#[derive(Component, Clone, Debug)]
struct StatementActionButton {
    frame_root: Entity,
    action: UniversalStatementAction,
}

#[derive(Component, Clone, Copy, Debug)]
struct MountedStatementFrame {
    header_bar: Entity,
    badge_entity: Entity,
    title_entity: Entity,
    header_actions_slot: Entity,
    slots_form_root: Entity,
    nested_invocation_root: Entity,
}

/// Convenience helper building and mounting a `BlockWrapper` `StatementFrame` for a trailing-body
/// or content-builder invocation (such as `story.withInput(.{ ... }) { ... }` or
/// `button(idx) { ... }.size(...)`) directly from a [`PropertySession`].
#[allow(clippy::too_many_arguments)]
pub fn mount_or_reconcile_statement_frame_from_session(
    world: &mut World,
    frame_root: Entity,
    project: &EditorProject,
    session: &mut PropertySession,
    base_address: PropertyAddress,
    invocation: &InvocationSchema,
    active_signature: Option<&SignatureKey>,
    execution: ExecutionContractSpec,
    body_statement_count: usize,
) {
    let inv_spec = build_invocation_inspector_spec(
        project,
        session,
        base_address,
        invocation,
        active_signature,
        execution,
    );
    let frame_spec = StatementFrameSpec::block_wrapper(inv_spec, body_statement_count);
    mount_or_reconcile_statement_frame(world, frame_root, frame_spec);
}

/// Incrementally mounts or reconciles `spec` onto `frame_root`, preserving child `PropertyRowShell`
/// slots and nested `InvocationInspector` focus/IME/scrub/popover state.
pub fn mount_or_reconcile_statement_frame(
    world: &mut World,
    frame_root: Entity,
    spec: StatementFrameSpec,
) {
    let palette = world
        .get_resource::<PetalsPalette>()
        .copied()
        .unwrap_or_default();

    let mounted = if let Some(existing) = world
        .get::<MountedStatementFrame>(frame_root)
        .copied()
        && world.get_entity(existing.slots_form_root).is_ok()
        && world.get_entity(existing.nested_invocation_root).is_ok()
    {
        existing
    } else {
        super::row_shell::clear_children(world, frame_root);

        let header_bar = world
            .spawn((
                ChildOf(frame_root),
                Node {
                    width: percent(100.0),
                    padding: UiRect::axes(px(8.0), px(6.0)),
                    border: UiRect::all(px(1.0)),
                    border_radius: BorderRadius::all(px(RADIUS)),
                    justify_content: JustifyContent::SpaceBetween,
                    align_items: AlignItems::Center,
                    ..horizontal()
                },
                WidgetStyle::frame(SurfaceToken::Header, BorderToken::Card),
            ))
            .id();

        let left = world.spawn((ChildOf(header_bar), horizontal())).id();
        let badge_entity = spawn_pill_badge(
            world,
            left,
            PillBadgeSpec {
                label: "stmt".into(),
                icon: None,
                tone: PillTone::Accent,
                mono: true,
            },
        );
        let title_entity = label(world, left, "", TextToken::Primary);
        let header_actions_slot = world.spawn((ChildOf(header_bar), horizontal())).id();

        let slots_form_root = world
            .spawn((
                ChildOf(frame_root),
                Node {
                    width: percent(100.0),
                    ..column()
                },
            ))
            .id();

        let nested_invocation_root = world
            .spawn((
                ChildOf(frame_root),
                Node {
                    width: percent(100.0),
                    ..column()
                },
            ))
            .id();

        let parts = MountedStatementFrame {
            header_bar,
            badge_entity,
            title_entity,
            header_actions_slot,
            slots_form_root,
            nested_invocation_root,
        };
        world.entity_mut(frame_root).insert(parts);
        parts
    };

    super::row_shell::clear_children(world, mounted.header_actions_slot);

    let mut slot_rows: Vec<UniversalRowSpec> = Vec::new();
    let mut nested_invocation: Option<InvocationInspectorSpec> = None;

    let (construct_tag, title_str) = match spec.kind {
        StatementFrameKind::Dialogue {
            mode,
            speaker_slot,
            text_slot,
        } => {
            let selected = match mode {
                StatementDialogueMode::ColonSyntax => "colon",
                StatementDialogueMode::SayCall => "say",
            };
            let seg = spawn_segmented_chips(
                world,
                mounted.header_actions_slot,
                selected,
                &[
                    SegmentOption {
                        id: "colon".into(),
                        label: "actor: \"…\"".into(),
                        icon: None,
                        disabled: false,
                    },
                    SegmentOption {
                        id: "say".into(),
                        label: "say(…)".into(),
                        icon: None,
                        disabled: false,
                    },
                ],
            );
            set_segment_selection(world, seg, selected);
            world.entity_mut(seg).observe(
                move |ev: On<SegmentSelected>, mut commands: Commands| {
                    commands.trigger(UniversalStatementActionRequested {
                        entity: frame_root,
                        action: UniversalStatementAction::SwitchDialogueMode {
                            colon_syntax: ev.selected_id == "colon",
                        },
                    });
                },
            );

            if let Some(speaker) = speaker_slot {
                slot_rows.push(speaker.row);
            }
            slot_rows.push(text_slot.row);
            ("dialogue".to_string(), "Dialogue".to_string())
        }
        StatementFrameKind::Choice {
            prompt_slot,
            option_count,
        } => {
            spawn_pill_badge(
                world,
                mounted.header_actions_slot,
                PillBadgeSpec {
                    label: format!("{option_count} options"),
                    icon: None,
                    tone: PillTone::Neutral,
                    mono: true,
                },
            );
            spawn_statement_action_btn(
                world,
                mounted.header_actions_slot,
                frame_root,
                Icon::Plus,
                "Option",
                UniversalStatementAction::AddChoiceOption,
            );
            if let Some(prompt) = prompt_slot {
                slot_rows.push(prompt.row);
            }
            ("choice".to_string(), "Choice Branch".to_string())
        }
        StatementFrameKind::Branch {
            keyword,
            condition_slot,
            has_else,
        } => {
            spawn_statement_action_btn(
                world,
                mounted.header_actions_slot,
                frame_root,
                Icon::GitBranch,
                if has_else { "Has else" } else { "+ else" },
                UniversalStatementAction::ToggleElseBranch,
            );
            slot_rows.push(condition_slot.row);
            (
                keyword.label().to_string(),
                format!("{} Condition", keyword.label()),
            )
        }
        StatementFrameKind::Binding {
            keyword,
            binding_name,
            rhs,
        } => {
            match rhs {
                StatementRhsSpec::ValueSlot(slot) => slot_rows.push(slot.row),
                StatementRhsSpec::Invocation(inv) => nested_invocation = Some(*inv),
            }
            (
                keyword.label().to_string(),
                format!("{} {binding_name}", keyword.label()),
            )
        }
        StatementFrameKind::BlockWrapper {
            role,
            body_statement_count,
            invocation,
        } => {
            let role_tag = match role {
                CallableRole::ContentBuilder => "content{}",
                _ => "scope{}",
            };
            spawn_pill_badge(
                world,
                mounted.header_actions_slot,
                PillBadgeSpec {
                    label: format!("{body_statement_count} body stmts"),
                    icon: None,
                    tone: PillTone::Muted,
                    mono: true,
                },
            );
            spawn_statement_action_btn(
                world,
                mounted.header_actions_slot,
                frame_root,
                Icon::ArrowDownRight,
                "Body",
                UniversalStatementAction::JumpToBody,
            );
            let display_title = format!("{} {{ … }}", invocation.invocation.display_name);
            nested_invocation = Some(*invocation);
            (role_tag.to_string(), display_title)
        }
    };

    world
        .entity_mut(mounted.header_bar)
        .insert(UniversalStatementHeader {
            construct_tag: construct_tag.clone(),
            title: title_str.clone(),
        });
    if let Some(children) = world.get::<Children>(mounted.badge_entity).map(|c| c.to_vec()) {
        for ch in children {
            if let Some(mut t) = world.get_mut::<Text>(ch) {
                t.0 = construct_tag.clone();
            }
        }
    }
    if let Some(mut t) = world.get_mut::<Text>(mounted.title_entity) {
        t.0 = title_str;
    }

    // Reconcile statement-level slots (`speaker`, `text`, `condition`, etc.).
    let has_slots = !slot_rows.is_empty();
    if let Some(mut n) = world.get_mut::<Node>(mounted.slots_form_root) {
        n.display = visible(has_slots);
    }
    let slots_sections = if has_slots {
        vec![UniversalSectionSpec::flat("statement_slots", slot_rows)]
    } else {
        Vec::new()
    };
    mount_or_reconcile_universal_form_with_target(
        world,
        mounted.slots_form_root,
        frame_root,
        UniversalFormSpec {
            form_generation: spec.form_generation,
            sections: slots_sections,
            schemas: spec.schemas,
        },
    );

    // Reconcile nested `InvocationInspector` (`BlockWrapper` or `let task = char(...).show()`).
    let has_nested = nested_invocation.is_some();
    if let Some(mut n) = world.get_mut::<Node>(mounted.nested_invocation_root) {
        n.display = visible(has_nested);
    }
    if let Some(inv_spec) = nested_invocation {
        mount_or_reconcile_invocation_inspector_with_target(
            world,
            mounted.nested_invocation_root,
            frame_root,
            inv_spec,
        );
    } else {
        super::row_shell::clear_children(world, mounted.nested_invocation_root);
    }

    paint_widget_styles(world, frame_root, &palette);
}

fn spawn_statement_action_btn(
    world: &mut World,
    parent: Entity,
    frame_root: Entity,
    icon: Icon,
    caption: &str,
    action: UniversalStatementAction,
) -> Entity {
    let btn = button(world, parent, false, false);
    glyph(world, btn, icon, TextToken::Accent);
    let lbl = label(world, btn, caption, TextToken::Accent);
    let btn_font = widget_font(world, false, SMALL_SIZE);
    world.entity_mut(lbl).insert(btn_font);
    world
        .entity_mut(btn)
        .insert(StatementActionButton { frame_root, action })
        .observe(
            |ev: On<Activate>,
             q: Query<&StatementActionButton, Without<InteractionDisabled>>,
             mut commands: Commands| {
                if let Ok(sab) = q.get(ev.entity) {
                    commands.trigger(UniversalStatementActionRequested {
                        entity: sab.frame_root,
                        action: sab.action.clone(),
                    });
                }
            },
        );
    btn
}
