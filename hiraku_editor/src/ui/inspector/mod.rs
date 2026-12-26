//! Right column: Declarative Context-Sensitive Inspector built on [`crate::ui::widgets::PropertyForm`]
//! and the Wave 3 zero-callee semantic authoring model.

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
mod universal_bridge;

#[cfg(test)]
mod tests;

pub use conditions::condition_popout_overlay_scene;
pub use panel::inspector_panel_scene;
pub use pickers::inspector_dropdown_overlay_scene;
pub use state::{
    ConditionPopoutModalRoot, InspectorBody, InspectorDropdownRoot, InspectorField,
    InspectorScrollArea, InspectorTab,
};

#[cfg(test)]
use self::apply::{apply_property_edit, on_inspector_property_edited};
#[cfg(test)]
use self::condition_drag::compute_condition_drop_target;
use self::condition_drag::update_condition_drag;
#[cfg(test)]
use self::conditions::on_condition_action_press;
use self::conditions::{rebuild_condition_popout_on_change, sync_condition_popout_dialog_shell};
#[cfg(test)]
use self::fluent::{
    default_fluent_method_args, fluent_param_label, insert_fluent_modifier_smart,
    set_fluent_exclusive_group_modifier, swap_fluent_modifiers, switch_fluent_family_call,
};
#[cfg(test)]
use self::operations::apply_input_patch_field;
use self::panel::rebuild_inspector_on_change;
#[cfg(test)]
use self::pickers::{build_dropdown_options, compute_dropdown_popup_rect, filter_dropdown_indices};
#[cfg(test)]
use self::schema::{
    RGBA_CHANNEL_MASK_G, RGBA_CHANNEL_MASK_RGB, RGBA_CHANNEL_MASK_RGBA, RgbaChannelKind,
    build_command_inspector_schema, classify_rgba_channel_arg, format_rgba_channel,
    parse_rgba_preview, rgba_channel_spec, rgba_writable_channel_mask,
};
use self::state::{ConditionDragState, InspectorState};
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
use crate::ui::multi_window::DialogOpenUpdateSet;
use bevy::prelude::*;

pub struct InspectorPlugin;

impl Plugin for InspectorPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<crate::ui::universal_inspector::UniversalInspectorPlugin>() {
            app.add_plugins(crate::ui::universal_inspector::UniversalInspectorPlugin);
        }
        app.init_resource::<InspectorState>()
            .init_resource::<ConditionDragState>()
            .add_systems(
                Update,
                sync_condition_popout_dialog_shell.before(DialogOpenUpdateSet),
            )
            .add_systems(
                Update,
                (
                    rebuild_inspector_on_change,
                    rebuild_condition_popout_on_change,
                    update_condition_drag,
                )
                    .chain()
                    .after(DialogOpenUpdateSet),
            );
    }
}
