//! Layer 3 `PropertyRowShell` — universal row chrome built on `hiraku_petals::FormRowConfig`
//! (Astra Architecture Review §6.1, §7.2, §9.1).
//!
//! Handles Kleene 3-valued (`K3`) sibling conditions (`visible_when`, `enabled_when`,
//! `active_when`), 2px Unity-style Override bar + bold label + descriptive `Revert` (`↺`) button,
//! purple Blender-style `fx` Driver toggle pill (`ExpressionMode`), whole-property `Driven`
//! expression overlay, `Mixed` (`—`) multi-select indicator, `quick_picks` chips, and
//! `ValidationState` badges.

use bevy::{
    input_focus::InputFocus,
    prelude::*,
    text::{EditableText, TextReadWriteMode},
    ui::InteractionDisabled,
    ui_widgets::Activate,
};
use hiraku_petals::{
    BODY_SIZE, BorderToken, FieldSync, FormRow, FormRowConfig, FormRowLayout, Icon, PillBadgeSpec,
    PillTone, QuickPickActivated, QuickPickItem, SurfaceToken, TextField, TextFieldCommitted,
    TextToken, ValidationState, WidgetStyle, controls::helpers::{
        button, glyph, horizontal, label, set_disabled, visible, widget_font,
    }, paint_widget_styles, PetalsPalette, seed_text_field, set_driver_toggle_active,
    set_inactive_dimmed, set_override_indicator, spawn_driver_toggle_pill,
    spawn_form_row_with_config, spawn_pill_badge, spawn_quick_pick_chips, spawn_revert_button,
    spawn_text_field, update_validation,
};
use hiraku_schema::{
    ConditionExpr, ExpressionMode, LayoutHint, PropertyLiteral, TruthValue, UiMeta,
};

use crate::model::project::DiagnosticSeverity;
use crate::model::universal_inspector::{
    LeafWrite, OverrideState, PropertySnapshot, ReadValue,
};

use super::context::{
    SchemaCatalog, UniversalControlBinding, UniversalRowSpec, UniversalTooltip,
    default_literal_for_schema, format_literal_for_display,
};
use super::registry::{DrawerMountContext, DrawerTier, PropertyDrawerRegistry};

/// Evaluated Kleene 3-valued (`K3`) row condition outcomes for `visible_when`, `enabled_when`,
/// and `active_when` (Astra §9.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowConditionState {
    pub visible: TruthValue,
    pub enabled: TruthValue,
    pub active: TruthValue,
}

impl Default for RowConditionState {
    fn default() -> Self {
        Self {
            visible: TruthValue::True,
            enabled: TruthValue::True,
            active: TruthValue::True,
        }
    }
}

impl RowConditionState {
    /// Returns `true` unless `visible` evaluated definitively to [`TruthValue::False`].
    ///
    /// Crucial Astra §9.1 contract: [`TruthValue::Unknown`] (e.g. `.time(dynamicDuration)`) MUST
    /// keep the dependent row visible so authored properties are never hidden!
    pub const fn is_row_visible(&self) -> bool {
        self.visible.is_visible_by_default()
    }

    /// Returns `true` unless `enabled` evaluated definitively to [`TruthValue::False`].
    pub const fn are_controls_enabled(&self) -> bool {
        !matches!(self.enabled, TruthValue::False)
    }

    /// Returns `true` when `active` evaluated definitively to [`TruthValue::False`], signaling
    /// `FormRow` to dim chrome opacity to `0.55` while keeping child controls interactive for
    /// pre-configuration.
    pub const fn is_inactive_dimmed(&self) -> bool {
        matches!(self.active, TruthValue::False)
    }

    /// Returns `true` if any of `visible`, `enabled`, or `active` depends on an unresolved
    /// runtime expression (`TruthValue::Unknown`).
    pub const fn has_unknown_runtime_dependency(&self) -> bool {
        matches!(self.visible, TruthValue::Unknown)
            || matches!(self.enabled, TruthValue::Unknown)
            || matches!(self.active, TruthValue::Unknown)
    }
}

/// Evaluates `visible_when`, `enabled_when`, and `active_when` on [`UiMeta`] using Kleene `K3`.
pub fn evaluate_row_conditions<F>(meta: &UiMeta, eval: &F) -> RowConditionState
where
    F: Fn(&ConditionExpr) -> TruthValue,
{
    RowConditionState {
        visible: meta
            .visible_when
            .as_ref()
            .map(eval)
            .unwrap_or(TruthValue::True),
        enabled: meta
            .enabled_when
            .as_ref()
            .map(eval)
            .unwrap_or(TruthValue::True),
        active: meta
            .active_when
            .as_ref()
            .map(eval)
            .unwrap_or(TruthValue::True),
    }
}

/// Combines parent/modifier-level conditions with property-level [`UiMeta`] conditions via Kleene `AND`.
pub fn evaluate_row_conditions_with_parent(
    parent: RowConditionState,
    child: RowConditionState,
) -> RowConditionState {
    RowConditionState {
        visible: parent.visible.and(child.visible),
        enabled: parent.enabled.and(child.enabled),
        active: parent.active.and(child.active),
    }
}

/// Marker placed on the subtle info indicator shown when a row condition evaluates to
/// [`TruthValue::Unknown`] due to a runtime expression on a sibling property.
#[derive(Component, Clone, Debug, PartialEq, Eq)]
pub struct RowUnknownConditionBadge {
    pub explanation: String,
}

/// Marker placed on the whole-property purple `Driven` HKS expression text input.
#[derive(Component, Clone, Debug, PartialEq, Eq)]
pub struct UniversalDrivenInput {
    pub mode: ExpressionMode,
}

/// Marker placed on the clickable `ExpressionMode` badge inside a whole-property `Driven` overlay.
#[derive(Component, Clone, Debug, PartialEq, Eq)]
pub struct UniversalDrivenModeChip {
    pub current_mode: ExpressionMode,
    pub available_modes: Vec<ExpressionMode>,
    pub expr_source: String,
}

/// Marker placed on the multi-selection `Mixed` (`—`) badge inside `PropertyRowShell`.
#[derive(Component, Default, Clone, Copy, Debug)]
pub struct UniversalMixedBadge;

/// Runtime chrome snapshot stored on a mounted `PropertyRowShell` root entity (`FormRow.root`).
#[derive(Component, Clone, Debug)]
pub struct UniversalRowChromeState {
    pub conditions: RowConditionState,
    pub is_visible: bool,
    pub controls_enabled: bool,
    pub inactive_dimmed: bool,
    pub override_indicator: bool,
    pub is_whole_driven: bool,
    pub active_tier: Option<DrawerTier>,
    pub unknown_badge: Option<Entity>,
    pub revert_button: Option<Entity>,
    pub driver_toggle: Option<Entity>,
    pub driven_container: Option<Entity>,
    pub driven_mode_chip: Option<Entity>,
    pub driven_input: Option<Entity>,
    pub mixed_badge: Option<Entity>,
    pub value_slot: Entity,
    pub quick_picks_entity: Option<Entity>,
    pub quick_picks_cache: Vec<QuickPickItem>,
}

#[derive(Component, Clone, Debug)]
struct RevertButtonBinding {
    binding: UniversalControlBinding,
}

#[derive(Component, Clone, Debug)]
struct WholeDriverToggleAction {
    binding: UniversalControlBinding,
    currently_driven: bool,
    seed_expr: String,
    default_mode: ExpressionMode,
    restore_literal: PropertyLiteral,
}

#[derive(Component, Clone, Debug)]
struct QuickPickMap {
    binding: UniversalControlBinding,
    literals: Vec<(String, PropertyLiteral)>,
}

/// Stateless builder/reconciler for Universal Inspector property rows.
pub struct PropertyRowShell;

impl PropertyRowShell {
    /// Spawns or reconciles a single `PropertyRowShell` under `parent`, returning the `FormRow`
    /// handles (whose `.root` entity carries [`FormRow`], [`UniversalRowChromeState`], and
    /// [`UniversalTooltip`]).
    #[allow(clippy::too_many_arguments)]
    pub fn mount_or_reconcile(
        world: &mut World,
        parent: Entity,
        form_root: Entity,
        existing_row: Option<Entity>,
        spec: &UniversalRowSpec,
        registry: &PropertyDrawerRegistry,
        schemas: &SchemaCatalog,
        catalog: &super::context::UniversalCatalogResolver,
        preserve_active_value_controls: bool,
    ) -> FormRow {
        let is_visible = spec.conditions.is_row_visible();
        let inactive_dimmed = spec.conditions.is_inactive_dimmed();
        let is_overridden = spec.snapshot.is_overridden();
        let validation = compute_row_validation(&spec.snapshot);
        let layout = match spec.schema.meta.layout {
            LayoutHint::FullWidthNoLabel => FormRowLayout::Vertical,
            LayoutHint::StandardRow | LayoutHint::Inline => FormRowLayout::Horizontal,
        };
        let title = if spec.schema.meta.layout == LayoutHint::FullWidthNoLabel {
            String::new()
        } else if spec.schema.meta.label.trim().is_empty() {
            spec.schema.id.clone()
        } else {
            spec.schema.meta.label.clone()
        };

        let row = if let Some(row_ent) = existing_row
            && let Some(existing) = world.get::<FormRow>(row_ent).copied()
        {
            if let Some(mut lbl) = world.get_mut::<Text>(existing.label)
                && lbl.0 != title
            {
                lbl.0 = title.clone();
            }
            if let Some(mut lbl_node) = world.get_mut::<Node>(existing.label) {
                lbl_node.display =
                    visible(spec.schema.meta.layout != LayoutHint::FullWidthNoLabel);
            }
            set_override_indicator(world, existing.root, is_overridden);
            set_inactive_dimmed(world, existing.root, inactive_dimmed);
            update_validation(world, existing, &validation);
            existing
        } else {
            let created = spawn_form_row_with_config(
                world,
                parent,
                FormRowConfig::new(title)
                    .with_layout(layout)
                    .with_trailing(true)
                    .with_validation(validation)
                    .with_override_indicator(is_overridden)
                    .with_inactive_dimmed(inactive_dimmed),
            );
            if spec.schema.meta.layout == LayoutHint::FullWidthNoLabel
                && let Some(mut lbl_node) = world.get_mut::<Node>(created.label)
            {
                lbl_node.display = Display::None;
            }
            created
        };

        // Apply Kleene `visible_when` visibility on the row root (`False` hides; `Unknown` stays visible!).
        if let Some(mut root_node) = world.get_mut::<Node>(row.root) {
            root_node.display = visible(is_visible);
        }

        // Compose row label tooltip (doc/meta tooltip + runtime Unknown info + inactive pre-config hint).
        let row_tooltip = build_row_tooltip(&spec.schema.meta, &spec.conditions, &spec.snapshot);
        world
            .entity_mut(row.root)
            .insert(UniversalTooltip(row_tooltip.clone()));
        world
            .entity_mut(row.label)
            .insert(UniversalTooltip(row_tooltip));

        let binding = UniversalControlBinding {
            form_root,
            address: spec.address.clone(),
            schema: spec.schema.clone(),
            anchor: spec.snapshot.anchor.clone(),
            token: spec.token,
        };

        let resolved_tier = registry.resolve(&spec.schema, &spec.snapshot, schemas);
        let is_tier5_fallback = matches!(resolved_tier, DrawerTier::Tier5SafeFallback { .. });

        let controls_enabled = !is_tier5_fallback
            && spec.conditions.are_controls_enabled()
            && spec.snapshot.capabilities.can_write;

        // Never preserve an active editable control when transitioning into Tier-5 safe read-only
        // fallback or when row controls become disabled — tear down any focused control immediately
        // so stale writable controls cannot survive reconciliation (Astra P1-C / §13 #20)!
        let preserve_active_value_controls =
            preserve_active_value_controls && !is_tier5_fallback && controls_enabled;
        if !preserve_active_value_controls
            && let Some(focused) = world.get_resource::<InputFocus>().and_then(InputFocus::get)
            && is_entity_within_row(world, focused, row.root)
            && let Some(mut focus) = world.get_resource_mut::<InputFocus>()
        {
            focus.clear();
        }

        let mut chrome = world
            .entity_mut(row.root)
            .take::<UniversalRowChromeState>()
            .unwrap_or_else(|| {
                let value_slot = world
                    .spawn((
                        ChildOf(row.control),
                        Node {
                            flex_grow: 1.0,
                            min_width: px(0.0),
                            flex_wrap: FlexWrap::Wrap,
                            ..horizontal()
                        },
                    ))
                    .id();
                UniversalRowChromeState {
                    conditions: spec.conditions,
                    is_visible,
                    controls_enabled,
                    inactive_dimmed,
                    override_indicator: is_overridden,
                    is_whole_driven: false,
                    active_tier: None,
                    unknown_badge: None,
                    revert_button: None,
                    driver_toggle: None,
                    driven_container: None,
                    driven_mode_chip: None,
                    driven_input: None,
                    mixed_badge: None,
                    value_slot,
                    quick_picks_entity: None,
                    quick_picks_cache: Vec::new(),
                }
            });

        chrome.conditions = spec.conditions;
        chrome.is_visible = is_visible;
        chrome.controls_enabled = controls_enabled;
        chrome.inactive_dimmed = inactive_dimmed;
        chrome.override_indicator = is_overridden;

        // Trailing chrome: Unknown runtime-condition badge, Revert (`↺`), and `fx` Driver toggle pill.
        // When `is_tier5_fallback` is active (e.g. unregistered custom plugin drawer), suppress ALL
        // mutation controls (`↺` Revert and `fx` Driver) across the entire row (Astra P1-03 / §13 #20)!
        if let Some(trailing) = row.trailing {
            reconcile_unknown_badge(world, trailing, &spec.conditions, &mut chrome);
            if is_tier5_fallback {
                if let Some(existing) = chrome.revert_button.take()
                    && world.get_entity(existing).is_ok()
                {
                    world.despawn(existing);
                }
                if let Some(existing) = chrome.driver_toggle.take()
                    && world.get_entity(existing).is_ok()
                {
                    world.despawn(existing);
                }
            } else {
                reconcile_revert_button(world, trailing, &spec.snapshot, &binding, &mut chrome);
                reconcile_driver_toggle(
                    world,
                    trailing,
                    spec,
                    schemas,
                    &binding,
                    controls_enabled,
                    &mut chrome,
                );
            }
        }

        // Multi-select `Mixed` (`—`) indicator badge when top-level value is `ReadValue::Mixed`.
        let show_mixed = matches!(spec.snapshot.value, ReadValue::Mixed);
        match (show_mixed, chrome.mixed_badge) {
            (true, None) => {
                let badge = spawn_pill_badge(
                    world,
                    row.control,
                    PillBadgeSpec {
                        label: "—".into(),
                        icon: None,
                        tone: PillTone::Muted,
                        mono: true,
                    },
                );
                world
                    .entity_mut(badge)
                    .insert((UniversalMixedBadge, UniversalTooltip("Multiple values".into())));
                chrome.mixed_badge = Some(badge);
            }
            (false, Some(badge)) => {
                if world.get_entity(badge).is_ok() {
                    world.despawn(badge);
                }
                chrome.mixed_badge = None;
            }
            _ => {}
        }

        // Value slot vs Whole-property `Driven` overlay.
        // Tier-5 safe fallback ALWAYS mounts the read-only fallback widget + Jump to Source (never an editable Driven input).
        let is_whole_driven =
            !is_tier5_fallback && matches!(spec.snapshot.value, ReadValue::Driven { .. });
        let defer_representation_switch = preserve_active_value_controls
            && existing_row.is_some()
            && chrome.is_whole_driven != is_whole_driven;

        if defer_representation_switch {
            // P2-9: External `[fx]` <-> literal switch while the user is actively editing a
            // writable row defers teardown/hiding until commit or cancellation (replayed via
            // `PendingUniversalReconcile`), preserving focus and uncommitted text.
            if chrome.is_whole_driven {
                if let Some(driven_ent) = chrome.driven_container {
                    refresh_bindings_in_subtree(world, driven_ent, &binding);
                }
            } else {
                refresh_bindings_in_subtree(world, chrome.value_slot, &binding);
            }
        } else if is_whole_driven {
            if !preserve_active_value_controls {
                clear_children(world, chrome.value_slot);
                chrome.active_tier = None;
            }
            if let Some(mut slot_node) = world.get_mut::<Node>(chrome.value_slot) {
                slot_node.display = Display::None;
            }
            reconcile_whole_driven_overlay(
                world,
                row.control,
                spec,
                &binding,
                controls_enabled,
                &mut chrome,
            );
            chrome.is_whole_driven = true;
        } else {
            if let Some(driven_ent) = chrome.driven_container.take() {
                if world.get_entity(driven_ent).is_ok() {
                    world.despawn(driven_ent);
                }
                chrome.driven_mode_chip = None;
                chrome.driven_input = None;
            }
            if let Some(mut slot_node) = world.get_mut::<Node>(chrome.value_slot) {
                slot_node.display = Display::Flex;
            }
            chrome.is_whole_driven = false;

            let next_tier = resolved_tier;
            if !preserve_active_value_controls {
                if chrome.active_tier.as_ref() != Some(&next_tier) {
                    clear_children(world, chrome.value_slot);
                }
                let mut ctx = DrawerMountContext {
                    form_root,
                    controls_enabled,
                    schemas,
                    catalog,
                    registry,
                };
                registry.mount_or_reconcile_value_slot(
                    world,
                    chrome.value_slot,
                    &next_tier,
                    spec,
                    &binding,
                    &mut ctx,
                );
                chrome.active_tier = Some(next_tier);
            } else {
                refresh_bindings_in_subtree(world, chrome.value_slot, &binding);
            }
        }

        // Ensure deterministic child order inside `row.control`: `[mixed_badge?, driven_container?, value_slot]`.
        let mut control_children = Vec::with_capacity(3);
        if let Some(mb) = chrome.mixed_badge {
            control_children.push(mb);
        }
        if let Some(dc) = chrome.driven_container {
            control_children.push(dc);
        }
        control_children.push(chrome.value_slot);
        if world
            .get::<Children>(row.control)
            .is_none_or(|cur| cur.as_ref() != control_children.as_slice())
        {
            world
                .entity_mut(row.control)
                .replace_children(&control_children);
        }

        // Quick-pick chips strip below the main row when `schema.meta.quick_picks` is non-empty
        // (strictly suppressed on Tier-5 safe fallback rows so unregistered plugin drawers cannot mutate source!).
        if is_tier5_fallback {
            if let Some(old) = chrome.quick_picks_entity.take()
                && world.get_entity(old).is_ok()
            {
                world.despawn(old);
            }
            chrome.quick_picks_cache.clear();
        } else {
            reconcile_quick_picks(
                world,
                row.root,
                spec,
                &binding,
                controls_enabled && !chrome.is_whole_driven,
                &mut chrome,
            );
        }

        world.entity_mut(row.root).insert((chrome, binding));
        row
    }
}

fn compute_row_validation(snapshot: &PropertySnapshot) -> ValidationState {
    if let ReadValue::Invalid { message, .. } = &snapshot.value {
        return ValidationState::Error(message.clone());
    }
    if let ReadValue::Driven {
        inferred_type_ok: false,
        ..
    } = &snapshot.value
    {
        return ValidationState::Warning(
            "Driver expression type could not be verified statically".into(),
        );
    }
    let mut first_warning: Option<String> = None;
    for diag in &snapshot.diagnostics {
        match diag.severity {
            DiagnosticSeverity::Error => return ValidationState::Error(diag.message.clone()),
            DiagnosticSeverity::Warning if first_warning.is_none() => {
                first_warning = Some(diag.message.clone());
            }
            _ => {}
        }
    }
    if let Some(warn) = first_warning {
        ValidationState::Warning(warn)
    } else {
        ValidationState::Valid
    }
}

fn build_row_tooltip(
    meta: &UiMeta,
    conditions: &RowConditionState,
    snapshot: &PropertySnapshot,
) -> String {
    let mut lines = Vec::new();
    if let Some(tip) = &meta.tooltip
        && !tip.trim().is_empty()
    {
        lines.push(tip.trim().to_owned());
    }
    if matches!(conditions.visible, TruthValue::Unknown) {
        lines.push(
            "Visibility condition depends on a runtime expression; shown so authored values stay editable."
                .into(),
        );
    }
    if matches!(conditions.active, TruthValue::Unknown) {
        lines.push("Active state depends on a runtime expression.".into());
    } else if conditions.is_inactive_dimmed() {
        lines.push(
            "Currently inactive in this context — still editable for pre-configuration.".into(),
        );
    }
    if matches!(conditions.enabled, TruthValue::Unknown) {
        lines.push("Enabled condition depends on a runtime expression.".into());
    } else if !conditions.are_controls_enabled() {
        lines.push("Disabled by sibling condition.".into());
    }
    if let Some(reason) = &snapshot.capabilities.read_only_reason
        && !reason.trim().is_empty()
    {
        lines.push(format!("Read-only: {}", reason.trim()));
    }
    lines.join("\n")
}

fn reconcile_unknown_badge(
    world: &mut World,
    trailing: Entity,
    conditions: &RowConditionState,
    chrome: &mut UniversalRowChromeState,
) {
    if conditions.has_unknown_runtime_dependency() {
        let explanation =
            "Condition depends on a runtime expression; row remains visible and editable."
                .to_string();
        if let Some(existing) = chrome.unknown_badge {
            world.entity_mut(existing).insert((
                RowUnknownConditionBadge {
                    explanation: explanation.clone(),
                },
                UniversalTooltip(explanation),
            ));
        } else {
            let wrap = world
                .spawn((
                    ChildOf(trailing),
                    Node {
                        width: px(18.0),
                        height: px(20.0),
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::Center,
                        ..default()
                    },
                    RowUnknownConditionBadge {
                        explanation: explanation.clone(),
                    },
                    UniversalTooltip(explanation),
                ))
                .id();
            glyph(world, wrap, Icon::Info, TextToken::Accent);
            let palette = world
                .get_resource::<PetalsPalette>()
                .copied()
                .unwrap_or_default();
            paint_widget_styles(world, wrap, &palette);
            chrome.unknown_badge = Some(wrap);
        }
    } else if let Some(existing) = chrome.unknown_badge.take() {
        if world.get_entity(existing).is_ok() {
            world.despawn(existing);
        }
    }
}

fn describe_revert_tooltip(override_state: &OverrideState) -> Option<String> {
    match override_state {
        OverrideState::ExplicitOverride { revert } => {
            Some(format!("Revert: {}", revert.description()))
        }
        OverrideState::RequiredValue {
            reset_default: Some(_),
        } => Some("Revert: Reset to default value".into()),
        OverrideState::Mixed {
            can_revert_any: true,
        } => Some("Revert: Restore overridden selection items to default".into()),
        _ => None,
    }
}

fn reconcile_revert_button(
    world: &mut World,
    trailing: Entity,
    snapshot: &PropertySnapshot,
    binding: &UniversalControlBinding,
    chrome: &mut UniversalRowChromeState,
) {
    let tooltip = describe_revert_tooltip(&snapshot.override_state);
    let should_show = snapshot.capabilities.can_revert || tooltip.is_some();
    if should_show {
        let disabled = !snapshot.capabilities.can_revert && !snapshot.capabilities.can_write;
        let tip_text = tooltip.unwrap_or_else(|| "Revert to default".into());
        let btn = if let Some(existing) = chrome.revert_button
            && world.get_entity(existing).is_ok()
        {
            set_disabled(world, existing, disabled);
            existing
        } else {
            let b = spawn_revert_button(world, trailing, disabled);
            world.entity_mut(b).observe(
                |ev: On<Activate>,
                 q: Query<&RevertButtonBinding, Without<InteractionDisabled>>,
                 mut commands: Commands| {
                    if let Ok(rb) = q.get(ev.entity) {
                        rb.binding.emit_revert(&mut commands, ev.entity);
                    }
                },
            );
            chrome.revert_button = Some(b);
            b
        };
        world.entity_mut(btn).insert((
            RevertButtonBinding {
                binding: binding.clone(),
            },
            UniversalTooltip(tip_text),
        ));
    } else if let Some(existing) = chrome.revert_button.take() {
        if world.get_entity(existing).is_ok() {
            world.despawn(existing);
        }
    }
}

pub(crate) fn resolved_expression_modes(
    schema_meta: &UiMeta,
    snapshot: &PropertySnapshot,
) -> Vec<ExpressionMode> {
    if !snapshot.capabilities.expression_modes.is_empty() {
        snapshot.capabilities.expression_modes.clone()
    } else if !schema_meta.expression_modes.is_empty() {
        schema_meta.expression_modes.clone()
    } else {
        vec![ExpressionMode::Immediate]
    }
}

pub(crate) fn expression_mode_badge_label(mode: ExpressionMode) -> &'static str {
    match mode {
        ExpressionMode::Immediate => "fx",
        ExpressionMode::ReactiveGetter => "fx {}",
        ExpressionMode::ReactiveBinding => "fx ⇄",
    }
}

pub(crate) fn expression_mode_description(mode: ExpressionMode) -> &'static str {
    match mode {
        ExpressionMode::Immediate => "Immediate expression (evaluated at call execution)",
        ExpressionMode::ReactiveGetter => "Reactive getter closure `{ expr }`",
        ExpressionMode::ReactiveBinding => "Reactive state binding (`HksBindable`)",
    }
}

fn reconcile_driver_toggle(
    world: &mut World,
    trailing: Entity,
    spec: &UniversalRowSpec,
    schemas: &SchemaCatalog,
    binding: &UniversalControlBinding,
    controls_enabled: bool,
    chrome: &mut UniversalRowChromeState,
) {
    let is_whole_driven = matches!(spec.snapshot.value, ReadValue::Driven { .. });
    let allow_driver =
        (spec.schema.meta.allow_driver && spec.snapshot.capabilities.allow_driver) || is_whole_driven;

    if !allow_driver {
        if let Some(existing) = chrome.driver_toggle.take()
            && world.get_entity(existing).is_ok()
        {
            world.despawn(existing);
        }
        return;
    }

    let modes = resolved_expression_modes(&spec.schema.meta, &spec.snapshot);
    let active_mode = match &spec.snapshot.value {
        ReadValue::Driven { mode, .. } => *mode,
        _ => modes.first().copied().unwrap_or(ExpressionMode::Immediate),
    };
    let seed_expr = match &spec.snapshot.value {
        ReadValue::Driven { expr_source, .. } => expr_source.clone(),
        ReadValue::Literal {
            value,
            raw_spelling,
        } => raw_spelling
            .clone()
            .unwrap_or_else(|| format_literal_for_display(value, active_mode)),
        _ => {
            let fallback = spec
                .cached_pre_driver
                .clone()
                .unwrap_or_else(|| default_literal_for_schema(&spec.schema, schemas));
            format_literal_for_display(&fallback, active_mode)
        }
    };
    let restore_literal = spec
        .cached_pre_driver
        .clone()
        .or_else(|| spec.snapshot.value.effective_literal().cloned())
        .unwrap_or_else(|| default_literal_for_schema(&spec.schema, schemas));

    let disabled = !controls_enabled;
    let tip = if is_whole_driven {
        format!(
            "Disable fx Driver (restore literal) — current mode: {}",
            expression_mode_description(active_mode)
        )
    } else {
        format!(
            "Bind HKS fx Driver — {}",
            expression_mode_description(active_mode)
        )
    };

    let pill = if let Some(existing) = chrome.driver_toggle
        && world.get_entity(existing).is_ok()
    {
        set_driver_toggle_active(world, existing, is_whole_driven);
        set_disabled(world, existing, disabled);
        existing
    } else {
        let p = spawn_driver_toggle_pill(world, trailing, is_whole_driven, disabled);
        world.entity_mut(p).observe(
            |ev: On<Activate>,
             q: Query<&WholeDriverToggleAction, Without<InteractionDisabled>>,
             mut commands: Commands| {
                let Ok(act) = q.get(ev.entity) else {
                    return;
                };
                let write = if act.currently_driven {
                    LeafWrite::ClearDriver {
                        channel: None,
                        restore_literal: act.restore_literal.clone(),
                    }
                } else {
                    LeafWrite::SetDriverExpr {
                        channel: None,
                        expr_source: act.seed_expr.clone(),
                        mode: act.default_mode,
                    }
                };
                act.binding.emit_write(&mut commands, ev.entity, write, true);
            },
        );
        chrome.driver_toggle = Some(p);
        p
    };

    world.entity_mut(pill).insert((
        WholeDriverToggleAction {
            binding: binding.clone(),
            currently_driven: is_whole_driven,
            seed_expr,
            default_mode: active_mode,
            restore_literal,
        },
        UniversalTooltip(tip),
    ));
}

fn reconcile_whole_driven_overlay(
    world: &mut World,
    control_parent: Entity,
    spec: &UniversalRowSpec,
    binding: &UniversalControlBinding,
    controls_enabled: bool,
    chrome: &mut UniversalRowChromeState,
) {
    let ReadValue::Driven {
        expr_source, mode, ..
    } = &spec.snapshot.value
    else {
        return;
    };
    let available_modes = resolved_expression_modes(&spec.schema.meta, &spec.snapshot);
    let palette = world
        .get_resource::<PetalsPalette>()
        .copied()
        .unwrap_or_default();

    let (container, mode_chip, input) = if let (Some(c), Some(mc), Some(inp)) = (
        chrome.driven_container,
        chrome.driven_mode_chip,
        chrome.driven_input,
    ) && world.get_entity(c).is_ok()
        && world.get_entity(inp).is_ok()
    {
        (c, mc, inp)
    } else {
        let c = world
            .spawn((
                ChildOf(control_parent),
                Node {
                    flex_grow: 1.0,
                    min_width: px(64.0),
                    padding: UiRect::axes(px(4.0), px(2.0)),
                    border: UiRect::all(px(1.0)),
                    border_radius: BorderRadius::all(px(5.0)),
                    align_items: AlignItems::Center,
                    column_gap: px(4.0),
                    ..default()
                },
                WidgetStyle::frame(SurfaceToken::Driver, BorderToken::Driver),
            ))
            .id();

        let mc = button(world, c, true, !controls_enabled || available_modes.len() <= 1);
        world.entity_mut(mc).insert((
            Node {
                min_height: px(20.0),
                padding: UiRect::axes(px(6.0), px(1.0)),
                border: UiRect::all(px(1.0)),
                border_radius: BorderRadius::all(px(10.0)),
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                flex_shrink: 0.0,
                ..default()
            },
            WidgetStyle::frame(SurfaceToken::Driver, BorderToken::Driver),
        ));
        let lbl = label(
            world,
            mc,
            expression_mode_badge_label(*mode),
            TextToken::Driver,
        );
        let chip_font = widget_font(world, true, 11.0);
        world.entity_mut(lbl).insert(chip_font);
        world.entity_mut(mc).observe(
            |ev: On<Activate>,
             q: Query<(&UniversalControlBinding, &UniversalDrivenModeChip), Without<InteractionDisabled>>,
             mut commands: Commands| {
                let Ok((b, chip)) = q.get(ev.entity) else {
                    return;
                };
                if chip.available_modes.len() <= 1 {
                    return;
                }
                let cur_idx = chip
                    .available_modes
                    .iter()
                    .position(|m| *m == chip.current_mode)
                    .unwrap_or(0);
                let next_mode = chip.available_modes[(cur_idx + 1) % chip.available_modes.len()];
                b.emit_write(
                    &mut commands,
                    ev.entity,
                    LeafWrite::SetDriverExpr {
                        channel: None,
                        expr_source: chip.expr_source.clone(),
                        mode: next_mode,
                    },
                    true,
                );
            },
        );

        let inp = spawn_text_field(world, c, expr_source, "HKS expression…", true);
        world.entity_mut(inp).observe(
            |ev: On<TextFieldCommitted>,
             q: Query<(&UniversalControlBinding, &UniversalDrivenInput), Without<InteractionDisabled>>,
             mut commands: Commands| {
                if let Ok((b, drv)) = q.get(ev.entity) {
                    b.emit_write(
                        &mut commands,
                        ev.entity,
                        LeafWrite::SetDriverExpr {
                            channel: None,
                            expr_source: ev.value.clone(),
                            mode: drv.mode,
                        },
                        true,
                    );
                }
            },
        );

        paint_widget_styles(world, c, &palette);
        chrome.driven_container = Some(c);
        chrome.driven_mode_chip = Some(mc);
        chrome.driven_input = Some(inp);
        (c, mc, inp)
    };

    // Update mode chip caption, tooltip, and binding.
    if let Some(children) = world.get::<Children>(mode_chip).map(|c| c.to_vec())
        && let Some(&lbl_ent) = children.first()
        && let Some(mut t) = world.get_mut::<Text>(lbl_ent)
    {
        t.0 = expression_mode_badge_label(*mode).into();
    }
    set_disabled(
        world,
        mode_chip,
        !controls_enabled || available_modes.len() <= 1,
    );
    world.entity_mut(mode_chip).insert((
        binding.clone(),
        UniversalDrivenModeChip {
            current_mode: *mode,
            available_modes,
            expr_source: expr_source.clone(),
        },
        UniversalTooltip(expression_mode_description(*mode).into()),
    ));

    // Focus-safe seed on the expression `EditableText`.
    let focused = world
        .get_resource::<InputFocus>()
        .and_then(InputFocus::get)
        == Some(input);
    if !focused {
        let mut ent = world.entity_mut(input);
        if let Ok((mut editable, mut sync)) =
            ent.get_components_mut::<(&mut EditableText, &mut FieldSync)>()
        {
            seed_text_field(&mut editable, &mut sync, expr_source.clone());
        }
        if let Some(tf) = world.get::<TextField>(input).copied()
            && let Some(mut ph_node) = world.get_mut::<Node>(tf.placeholder)
        {
            ph_node.display = visible(expr_source.is_empty());
        }
    }
    let rw_mode = if controls_enabled {
        TextReadWriteMode::Editable
    } else {
        TextReadWriteMode::ReadOnly
    };
    let input_font = widget_font(world, true, BODY_SIZE);
    world.entity_mut(input).insert((
        binding.clone(),
        UniversalDrivenInput { mode: *mode },
        rw_mode,
        input_font,
        WidgetStyle {
            text: Some(TextToken::Driver),
            surface: Some(SurfaceToken::Field),
            border: Some(BorderToken::Driver),
        },
    ));
    set_disabled(world, input, !controls_enabled);
    paint_widget_styles(world, container, &palette);
}

fn reconcile_quick_picks(
    world: &mut World,
    row_root: Entity,
    spec: &UniversalRowSpec,
    binding: &UniversalControlBinding,
    enabled: bool,
    chrome: &mut UniversalRowChromeState,
) {
    let items: Vec<QuickPickItem> = spec
        .schema
        .meta
        .quick_picks
        .iter()
        .enumerate()
        .map(|(idx, qp)| QuickPickItem {
            value: idx.to_string(),
            label: qp.label.clone(),
            badge: qp.badge.clone(),
        })
        .collect();

    if chrome.quick_picks_entity.is_some() && chrome.quick_picks_cache != items {
        if let Some(old) = chrome.quick_picks_entity.take()
            && world.get_entity(old).is_ok()
        {
            world.despawn(old);
        }
    }

    if !items.is_empty() {
        let group = *chrome.quick_picks_entity.get_or_insert_with(|| {
            let g = spawn_quick_pick_chips(world, row_root, &items);
            world.entity_mut(g).observe(
                |ev: On<QuickPickActivated>,
                 q: Query<&QuickPickMap>,
                 mut commands: Commands| {
                    if let Ok(map) = q.get(ev.entity)
                        && let Some((_, lit)) = map.literals.iter().find(|(k, _)| *k == ev.value)
                    {
                        map.binding.emit_write(
                            &mut commands,
                            ev.entity,
                            LeafWrite::SetLiteral(lit.clone()),
                            true,
                        );
                    }
                },
            );
            g
        });
        let literals = spec
            .schema
            .meta
            .quick_picks
            .iter()
            .enumerate()
            .map(|(idx, qp)| (idx.to_string(), qp.value.clone()))
            .collect();
        world.entity_mut(group).insert(QuickPickMap {
            binding: binding.clone(),
            literals,
        });
        if let Some(children) = world.get::<Children>(group).map(|c| c.to_vec()) {
            for chip in children {
                set_disabled(world, chip, !enabled);
            }
        }
    }
    chrome.quick_picks_cache = items;
}

pub(crate) fn clear_children(world: &mut World, parent: Entity) {
    dismiss_overlays_anchored_within(world, parent);
    let children = world
        .get::<Children>(parent)
        .map(|c| c.to_vec())
        .unwrap_or_default();
    for child in children {
        if world.get_entity(child).is_ok() {
            world.despawn(child);
        }
    }
}

pub(crate) fn dismiss_overlays_anchored_within(world: &mut World, subtree_root: Entity) {
    if world.get_entity(subtree_root).is_err() {
        return;
    }
    let mut subtree = std::collections::HashSet::new();
    let mut stack = vec![subtree_root];
    while let Some(cur) = stack.pop() {
        if subtree.insert(cur)
            && let Some(children) = world.get::<Children>(cur)
        {
            stack.extend(children.iter());
        }
    }
    if subtree.is_empty() {
        return;
    }

    let mut to_dismiss: Vec<Entity> = Vec::new();
    if let Some(ov_stack) = world.get_resource::<hiraku_petals::OverlayStack>() {
        for entry in &ov_stack.entries {
            if let Some(ov) = world.get::<hiraku_petals::Overlay>(entry.entity)
                && subtree.contains(&ov.anchor)
            {
                to_dismiss.push(entry.entity);
            }
        }
    }
    for (ov_ent, pop) in world
        .query::<(Entity, &hiraku_petals::ColorPanelPopover)>()
        .iter(world)
    {
        if subtree.contains(&pop.overlay.anchor) && !to_dismiss.contains(&ov_ent) {
            to_dismiss.push(ov_ent);
        }
    }
    for ov_ent in to_dismiss {
        if world.get_entity(ov_ent).is_ok() {
            hiraku_petals::dismiss_overlay(
                world,
                ov_ent,
                hiraku_petals::OverlayDismissReason::Programmatic,
            );
        }
    }
}

fn is_entity_within_row(world: &World, mut entity: Entity, ancestor: Entity) -> bool {
    loop {
        if entity == ancestor {
            return true;
        }
        let Some(parent) = world.get::<ChildOf>(entity).map(ChildOf::parent) else {
            return false;
        };
        entity = parent;
    }
}

pub(crate) fn refresh_bindings_in_subtree(
    world: &mut World,
    root: Entity,
    latest: &UniversalControlBinding,
) {
    let mut stack = vec![root];
    while let Some(ent) = stack.pop() {
        if let Some(children) = world.get::<Children>(ent) {
            stack.extend(children.iter());
        }
        if let Some(mut b) = world.get_mut::<UniversalControlBinding>(ent)
            && b.address == latest.address
        {
            b.token = latest.token;
            b.anchor.clone_from(&latest.anchor);
            b.form_root = latest.form_root;
        }
    }
}
