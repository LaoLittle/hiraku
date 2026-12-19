//! Visual **Character & Expression Composer** panel embedded inside the **Characters** workspace tab.
//!
//! Lets authors create characters from scratch, manage slots, attach & position layered parts
//! (texture or direct path, slot, X/Y offset, layer z-order, blend mode, RGBA color, atlas rect,
//! and stencil/alpha mask), and compose named expressions / `basis` / `default_expression`
//! purely via GUI with fast single-character `.char.hson` persistence and live standing-art preview.

mod components;
mod expressions;
mod gltf_video;
mod motions;
mod observers;
mod parts;
mod rebuild;
mod scene;
mod state;
#[cfg(test)]
mod tests;

use bevy::prelude::*;

use self::rebuild::{
    handle_composer_scroll, rebuild_character_composer_ui, seed_composer_inputs,
    sync_character_composer_doc,
};
pub use self::scene::{
    char_composer_panel_scene, char_new_bar_scene, char_new_button_scene, char_right_mode_tabs_scene,
};
pub(crate) use self::state::ComposerDialogAction;
pub use self::state::{
    CharComposerTab, CharRightMode, CharacterComposerState, PartMaskEditorMode, PartSourceMode,
};

pub fn register_character_composer(app: &mut App) {
    app.init_resource::<CharacterComposerState>().add_systems(
        Update,
        (
            handle_composer_scroll,
            sync_character_composer_doc,
            seed_composer_inputs,
            rebuild_character_composer_ui,
        )
            .chain(),
    );
}
