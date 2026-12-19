//! Right column: Context-sensitive Inspector built with Bevy 0.20 `bsn!` and `bevy_feathers`.
//!
//! - In Command mode: displays the selected command's
//!   type banner and structured two-column Feathers form fields (`FeathersTextInput`,
//!   `FeathersCheckbox`, `FeathersButton`) with lossless write-back to `.hks`.
//! - In Project mode: displays script browser, asset catalogs, and `hiraku_engine::authoring`
//!   compiler diagnostics.

mod apply;
mod condition_drag;
mod conditions;
mod fluent;
mod operations;
mod panel;
mod persistence;
mod pickers;
mod project;
mod schema;
mod state;

#[cfg(test)]
mod tests;

pub use conditions::condition_popout_overlay_scene;
pub use panel::inspector_panel_scene;
pub use pickers::inspector_dropdown_overlay_scene;
pub use state::{
    ConditionPopoutModalRoot, InspectorBody, InspectorDropdownRoot, InspectorScrollArea,
    InspectorTab,
};

#[cfg(test)]
use self::apply::on_field_text_changed;
#[cfg(test)]
use self::condition_drag::compute_condition_drop_target;
use self::condition_drag::update_condition_drag;
#[cfg(test)]
use self::conditions::on_condition_action_press;
use self::conditions::{handle_condition_popout_scroll, rebuild_condition_popout_on_change};
#[cfg(test)]
use self::fluent::{
    default_fluent_method_args, fluent_param_label, insert_fluent_modifier_smart,
    set_fluent_exclusive_group_modifier, swap_fluent_modifiers, switch_fluent_family_call,
};
#[cfg(test)]
use self::operations::{apply_action_callee_preset, apply_input_patch_field};
use self::panel::{handle_inspector_scroll, rebuild_inspector_on_change, seed_initial_text_inputs};
#[cfg(test)]
use self::pickers::{build_dropdown_options, compute_dropdown_popup_rect, filter_dropdown_indices};
use self::pickers::{dismiss_dropdown_on_context_or_input, rebuild_dropdown_overlay_on_change};
#[cfg(test)]
use self::schema::{format_rgba_channel, parse_rgba_preview, rgba_channel_spec};
use self::state::{ConditionDragState, InspectorDropdownState, InspectorState};
#[cfg(test)]
use self::state::{
    ConditionDropKind, DropdownOption, DropdownTarget, InputPatchField, PRINTER_SPEED_PRESETS,
    UI_ROLE_PRESETS,
};
#[cfg(test)]
use crate::model::{
    CommandFields, EditorProject, FluentModifierCall, InputPatchModel, format_input_patch_expr,
    parse_input_patch_expr, story_fluent_schema,
};
use bevy::prelude::*;

pub struct InspectorPlugin;

impl Plugin for InspectorPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<InspectorState>()
            .init_resource::<InspectorDropdownState>()
            .init_resource::<ConditionDragState>()
            .add_systems(
                Update,
                (
                    (
                        rebuild_inspector_on_change,
                        rebuild_condition_popout_on_change,
                        seed_initial_text_inputs,
                    )
                        .chain(),
                    handle_inspector_scroll,
                    handle_condition_popout_scroll,
                    dismiss_dropdown_on_context_or_input,
                    rebuild_dropdown_overlay_on_change,
                    update_condition_drag,
                ),
            );
    }
}
