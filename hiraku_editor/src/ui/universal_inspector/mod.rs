//! Layers 3 & 4 of Hiraku's Universal Inspector UI (`PropertyRowShell`, 5-tier
//! `PropertyDrawerRegistry`, semantic/atomic/structural/fallback drawers, focus-safe incremental
//! reconciliation, and Layer-4 `InvocationInspector`, `StructInspector`, and `StatementFrame`).
//!
//! Built directly on `hiraku_schema`, `crate::model::universal_inspector::*`, and `hiraku_petals`
//! pure controls (Astra Architecture Review §6.1, §7.1–7.3, §9.1–9.3).

pub mod context;
pub mod drawers;
pub mod invocation;
pub mod reconcile;
pub mod registry;
pub mod row_shell;
pub mod statement_frame;
pub mod struct_inspector;

#[cfg(test)]
mod tests;

pub use context::{
    CatalogPickerEntry, SchemaCatalog, UniversalAddModifierRequested, UniversalAwaitToggled,
    UniversalCatalogResolver, UniversalControlBinding, UniversalJumpToSourceRequested,
    UniversalOverloadSelected, UniversalPropertyAction, UniversalPropertyEdited, UniversalRowSpec,
    UniversalStatementAction, UniversalStatementActionRequested, UniversalTooltip,
    default_literal_for_schema, format_literal_for_display,
};
pub use drawers::{
    CatalogPickerDropdownTrigger, CatalogPickerTextInput, CatalogPreviewBadge,
    ChannelDriverToggle, Tier5JumpToSourceButton, Tier5SafeFallbackWidget,
    UniversalMapAddButton, UniversalMapKeyInput, UniversalOrderedListItemRow,
    UniversalOrderedListWidget, UniversalStructFieldsContainer, UniversalVariantSelector,
    Vec2AspectLockState, Vec2AspectLockToggle, linear_to_srgb_channel, srgb_to_linear_channel,
};
pub use invocation::{
    ExecutionContractSpec, InvocationInspectorSpec, UniversalAddPropertyButton,
    UniversalAwaitToggle, UniversalInvocationHeader, build_invocation_inspector_spec,
    mount_or_reconcile_invocation_inspector, mount_or_reconcile_invocation_inspector_from_session,
    mount_or_reconcile_invocation_inspector_with_target,
};
pub use reconcile::{
    PendingUniversalReconcile, UniversalFormSpec, UniversalFormState, UniversalSectionSpec,
    is_universal_row_active, mount_or_reconcile_universal_form,
    mount_or_reconcile_universal_form_with_target, retry_pending_universal_forms,
};
pub use registry::{
    AtomicDrawerKind, CustomPropertyDrawer, DrawerMountContext, DrawerTier, FallbackReason,
    PropertyDrawerRegistry, SemanticDrawerKind, StructuralDrawerKind, VecSemanticKind,
};
pub use row_shell::{
    PropertyRowShell, RowConditionState, RowUnknownConditionBadge, UniversalDrivenInput,
    UniversalDrivenModeChip, UniversalMixedBadge, UniversalRowChromeState,
    evaluate_row_conditions, evaluate_row_conditions_with_parent,
};
pub use statement_frame::{
    BindingKeyword, BranchKeyword, StatementDialogueMode, StatementFrameKind, StatementFrameSpec,
    StatementRhsSpec, StatementSlotSpec, UniversalStatementHeader,
    mount_or_reconcile_statement_frame, mount_or_reconcile_statement_frame_from_session,
};
pub use struct_inspector::{
    StructInspectorSpec, build_struct_inspector_spec, mount_or_reconcile_struct_inspector,
    mount_or_reconcile_struct_inspector_from_session,
};

use bevy::prelude::*;
use hiraku_petals::{PetalsControlsPlugin, PetalsThemePlugin};

/// Registers the 5-tier [`PropertyDrawerRegistry`], [`UniversalCatalogResolver`], and deferred
/// focus/IME/scrub/popover-safe reconciliation retry system for Universal Inspector surfaces.
pub struct UniversalInspectorPlugin;

impl Plugin for UniversalInspectorPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<PetalsThemePlugin>() {
            app.add_plugins(PetalsThemePlugin);
        }
        if !app.is_plugin_added::<PetalsControlsPlugin>() {
            app.add_plugins(PetalsControlsPlugin);
        }
        app.init_resource::<PropertyDrawerRegistry>()
            .init_resource::<UniversalCatalogResolver>()
            .add_systems(Update, reconcile::retry_pending_universal_forms);
    }
}
