//! Full-window **Characters** workspace tab (standing-art立绘 & pose editor) plus compact
//! **Texture Preview Lightbox** invoked from the docked Asset Browser.
//!
//! Built with Bevy 0.20 `bsn!`, `bevy_feathers`, and `ImageNode`.
//! - Uses `hiraku_engine::authoring::AuthoringPreviewCatalog` so pose composition (`basis`,
//!   recursive `expressions`, slot overrides/clears, `offset`, `layer`, `mask`, `blend`, `color`,
//!   and atlas `rect`) matches runtime rendering 1:1.
//! - Left pane: Character roster (`+ Import`) + structured Expression/Pose Editor (category tabs,
//!   ordered multi-pose stacking, remove/reset).
//! - Center pane: Full-height interactive Standing-Art Preview canvas (Fit / Zoom / Click-Drag Pan,
//!   Checker / Dark / Light backdrop, bounded LRU decoded-atlas cache).
//! - Right pane: Resolved Active Layers inspector (`layer`, `slot`, `offset`, `texture_id`, blend/mask
//!   badges) + live HKS Fluent Chain Builder (cross-module actor variable discovery, optional
//!   `.at(...)` / `.scale(...)` / `.show()` toggles, Copy HKS & Insert into Story Script).
//! - Compact Texture Preview Lightbox: pops open when `PreviewRequest::Texture` is emitted from
//!   the docked Asset Browser without forcing a workspace tab switch.

mod canvas;
mod components;
mod composite;
mod lightbox;
mod observers;
mod scene;
mod selectors_layers;
mod snippets;
mod state;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};

use bevy::{
    asset::RenderAssetUsages,
    clipboard::Clipboard,
    ecs::system::SystemParam,
    feathers::{
        constants::{fonts, size},
        font_styles::InheritableFont,
    },
    image::ImageSampler,
    input::mouse::{MouseMotion, MouseScrollUnit, MouseWheel},
    input_focus::InputFocus,
    picking::{cursor::EntityCursor, hover::HoverMap},
    prelude::*,
    render::render_resource::{Extent3d, TextureDimension, TextureFormat},
    text::{EditableText, FontSourceTemplate, TextEditChange},
    ui_widgets::Activate,
    window::{RequestRedraw, SystemCursorIcon},
};
use hiraku_petals::{
    PetalsButton, PetalsButtonVariant, PetalsTextInput, PetalsTextInputContainer, PetalsToolButton,
    petals_caption,
};
use hiraku_engine::{
    BlendSpace,
    authoring::{
        AuthoringPreviewCatalog, CharacterPoseGroup, CharacterPreviewLayer, CharacterPreviewMask,
        CharacterPreviewSpec, PreviewBlendMode, PreviewColorSpace, PreviewMaskCoverage,
        PreviewMaskKind, PreviewTextureType, TexturePreviewSpec,
    },
};

use crate::ui::file_dialog::{
    FileDialogFilter, FileDialogMode, FileDialogPurpose, FileDialogResult, OpenFileDialogRequest,
};
use crate::ui::multi_window::{
    DetachPanelButton, DetachPanelIcon, DetachablePanel, MultiWindowManager, PanelWindowQuery,
    on_toggle_detach_panel_clicked,
};

use crate::icons::{self, Icon};
use crate::layout::{Tooltip, WorkbenchWorkspaceTab};
use crate::model::{
    CommandItem, EditorProject,
    asset_import::{
        import_character_bundle, import_character_video_clip, import_gltf_model,
        refresh_project_after_import,
    },
    character_doc::{ActorKind, CharacterDocument},
};
use crate::theme::colors;
use crate::ui::character_composer::{CharRightMode, CharacterComposerState, ComposerDialogAction};
use crate::ui::character_preview_gltf::GltfCharacterPreviewPlugin;
use crate::ui::character_preview_video::VideoCharacterPreviewPlugin;
use crate::ui::start_screen::AppViewMode;
use crate::ui::widgets::{
    BoundaryPolicy, CollapsibleSection, CollapsibleSectionBody, PillBadgeSpec, PillTone,
    ScrollAxis, ScrollContainer, ScrollExtent, SectionToggled, SegmentOption, SegmentSelected,
    spawn_pill_badge, spawn_segmented_chips,
};

use self::canvas::{
    animate_character_canvas_transform, consume_preview_requests,
    handle_preview_pan_zoom_and_scroll, handle_preview_shortcuts, persist_roster_scroll,
    sync_character_preview_target, sync_characters_workspace_ui,
    sync_live_character_preview_canvas,
};
pub(crate) use self::components::{CharLayersScrollArea, contained_side_scroll};
use self::components::{
    CharAnimControlsRow, CharBackdropLabel, CharCanvasImage, CharCopyBtnLabel, CharEmptyLabel,
    CharLayersBody, CharLayersHeaderLabel, CharLeftBody, CharLeftScrollArea, CharMetaLabel,
    CharOptAtLabel, CharOptScaleLabel, CharOptShowLabel, CharPlayPauseIcon, CharPoseSearchInput,
    CharRosterBody, CharRosterScrollArea, CharRosterSearchInput, CharSnippetChevron,
    CharSnippetCollapsibleBox, CharSnippetDrawer, CharSnippetDrawerToggle, CharSnippetLabel, CharStageViewport,
    CharZoomLabel, LightboxCopyBtnLabel, LightboxEmptyLabel, LightboxImageNode, LightboxMetaLabel,
    LightboxSnippetLabel, LightboxTitleLabel, RemovePoseAtIndex, SelectCharacterChip,
    SelectMotionChip, TogglePoseChip,
};
pub use self::components::{CharactersWorkspaceRoot, TexturePreviewLightbox};
pub use self::composite::{
    CompositeBounds, composite_layers_rgba, composite_layers_rgba_with_blend_space,
    compute_composite_bounds, compute_display_dimensions,
};
use self::composite::{
    render_character_preview_image, render_texture_preview_image,
};
#[cfg(test)]
use self::composite::render_character_preview_image_with_budget;
use self::lightbox::sync_texture_lightbox_ui;
pub use self::lightbox::texture_preview_lightbox_scene;
use self::observers::{
    apply_cursor_anchored_zoom, clamp_preview_pan, handle_character_preview_file_dialog_results,
    on_absorb_press, on_close_lightbox, on_copy_char_snippet, on_copy_lightbox_snippet,
    on_cycle_backdrop, on_cycle_opt_at, on_cycle_opt_scale, on_import_character_clicked,
    on_insert_char_snippet, on_insert_lightbox_snippet, on_lightbox_backdrop_press,
    on_pose_search_changed, on_reload_catalog, on_remove_pose_chip_press, on_replay_preview_motion,
    on_reset_poses, on_roster_search_changed, on_save_stack_as_expr_clicked,
    on_select_category_segment, on_select_character_press, on_select_motion_press,
    on_stage_pan_press, on_toggle_char_snippet_drawer, on_toggle_opt_show, on_toggle_pose_press,
    on_toggle_preview_paused, on_zoom_fit, on_zoom_in, on_zoom_out, step_coupled_preview_zoom,
};
pub use self::scene::characters_workspace_scene;
use self::selectors_layers::{
    rebuild_character_selector_ui, rebuild_gltf_actor_summary_ui, rebuild_resolved_layers_ui,
    rebuild_video_actor_summary_ui, resolve_active_video_clip_for_preview,
};
use self::snippets::{
    copy_snippet_to_clipboard, find_bound_actor_var_in_project, insert_snippet_into_active_script,
    truncate_chars,
};
pub use self::snippets::{
    find_bound_actor_var, find_bound_actor_var_in_sources, format_character_hks_chain,
    format_character_hks_chain_with_motion, format_texture_hks_snippet, insert_raw_snippet_after,
};
use self::state::{
    CHAR_MAX_ZOOM, CHAR_MIN_ZOOM, DecodedImageCache, LIGHTBOX_H, LIGHTBOX_STAGE_H,
    LIGHTBOX_STAGE_W, LIGHTBOX_W, MAX_COMPOSITE_DIM, MAX_ORBIT_PITCH, MAX_TEXTURE_LIGHTBOX_DIM,
    MAX_VISIBLE_POSE_CHIPS, MAX_VISIBLE_ROSTER_CHIPS, ORBIT_SENSITIVITY, TextureCatalogStampMemo,
    collect_texture_preview_dependency_stamps, overlay_fingerprint,
};
pub use self::state::{
    CharacterPreviewSet, CharacterPreviewState, CharacterPreviewTarget, DecodedRgbaImage,
    GltfCharacterPreviewOutput, HksChainOptions, HksPlacementPreset, HksScalePreset,
    PreviewBackdrop, PreviewRequest, VideoCharacterPreviewOutput,
};

pub struct CharacterPreviewPlugin;

impl Plugin for CharacterPreviewPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<PreviewRequest>()
            .init_resource::<CharacterPreviewState>()
            .init_resource::<CharacterPreviewTarget>()
            .init_resource::<VideoCharacterPreviewOutput>()
            .init_resource::<GltfCharacterPreviewOutput>()
            .configure_sets(
                Update,
                (
                    CharacterPreviewSet::SyncTarget,
                    CharacterPreviewSet::BackendRender,
                    CharacterPreviewSet::SyncCanvas,
                )
                    .chain(),
            )
            .add_systems(
                Update,
                (
                    consume_preview_requests,
                    handle_character_preview_file_dialog_results,
                    handle_preview_shortcuts,
                    handle_preview_pan_zoom_and_scroll,
                    persist_roster_scroll,
                    sync_characters_workspace_ui,
                    sync_character_preview_target,
                )
                    .chain()
                    .in_set(CharacterPreviewSet::SyncTarget),
            )
            .add_systems(
                Update,
                (
                    sync_live_character_preview_canvas,
                    animate_character_canvas_transform,
                    sync_texture_lightbox_ui,
                )
                    .chain()
                    .in_set(CharacterPreviewSet::SyncCanvas),
            )
            .add_plugins((VideoCharacterPreviewPlugin, GltfCharacterPreviewPlugin));
        crate::ui::character_composer::register_character_composer(app);
    }
}
