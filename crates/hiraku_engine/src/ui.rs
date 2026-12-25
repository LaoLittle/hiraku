use std::collections::{BTreeMap, HashMap};

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use crate::script::navigation::NavigationRequest;
use crate::state::StoredValue;
pub(crate) use crate::script::capabilities::ui_roles::UiTarget;

hiraku_script::hks_define! {
/// A half-open hover rectangle in node-local logical pixels.
#[hks(effect = pure)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum UiHoverRect { Rect(f64, f64, f64, f64) }
impl UiHoverRect {
    fn rect(x: f64, y: f64, width: f64, height: f64) -> UiHoverRect {
        Self::Rect(x, y, width, height)
    }
}
}

hiraku_script::hks_define! {
/// A sampled UI rectangle in logical canvas pixels, with straight alpha.
#[hks(effect = pure)]
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum UiKeyframe {
    Rect(f64, f64, f64, f64, f64, f64),
    Quad(f64, f64, f64, f64, f64, f64, f64, f64),
    QuadStepAlpha(f64, f64, f64, f64, f64, f64, f64, f64),
}
impl UiKeyframe {
    fn rect(timestamp: hiraku_script::ScriptDuration, x: f64, y: f64, width: f64, height: f64, alpha: f64) -> UiKeyframe {
        Self::Rect(timestamp.as_seconds(), x, y, width, height, alpha)
    }
    /// Origin and two full edge vectors after orthographic projection.
    fn quad(timestamp: hiraku_script::ScriptDuration, x: f64, y: f64, ux: f64, uy: f64, vx: f64, vy: f64, alpha: f64) -> UiKeyframe {
        Self::Quad(timestamp.as_seconds(), x, y, ux, uy, vx, vy, alpha)
    }
    /// Interpolate geometry, but hold alpha until the next key's timestamp.
    #[allow(non_snake_case)]
    fn quadStepAlpha(timestamp: hiraku_script::ScriptDuration, x: f64, y: f64, ux: f64, uy: f64, vx: f64, vy: f64, alpha: f64) -> UiKeyframe {
        Self::QuadStepAlpha(timestamp.as_seconds(), x, y, ux, uy, vx, vy, alpha)
    }
}
}

hiraku_script::hks_define! {
#[hks(effect = pure)]
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum UiShaderKeyframe { At(f64, f64, f64, f64, f64) }
impl UiShaderKeyframe {
    fn at(timestamp: hiraku_script::ScriptDuration, x: f64, y: f64, z: f64, w: f64) -> UiShaderKeyframe { Self::At(timestamp.as_seconds(),x,y,z,w) }
}
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) enum UiShaderBlend {
    #[default]
    Alpha,
    Multiply,
    Additive,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) enum UiShaderAlphaBlend {
    #[default]
    Inherit,
    Over,
    Replace,
    Preserve,
    Additive,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct UiShaderSpec {
    #[serde(default)]
    pub(crate) blend: UiShaderBlend,
    #[serde(default)]
    pub(crate) alpha_blend: UiShaderAlphaBlend,
    pub(crate) path: String,
    pub(crate) textures: Vec<String>,
    pub(crate) keys: Vec<UiShaderKeyframe>,
    #[serde(default)]
    pub(crate) custom_uniform: Option<Vec<u8>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct UiTrackReference {
    pub(crate) path: String,
    pub(crate) name: String,
}

/// A typed side effect dispatched after a UI button accepts a click.
///
/// These are data, rather than Rust callbacks or string action routes, so a
/// declarative screen remains serializable and the ECS owns the actual work.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum UiEffect {
    PlaySfxChannel {
        name: String,
        volume: f32,
        channel: String,
        looped: bool,
    },
    StopSfx {
        channel: String,
    },
    PlayVoice { name: String, volume: f32 },
    PlayGuide { name: String },
    StopVoice,
    VoicePaused(bool),
    PlayBgm { name: String, volume: f32 },
    StopBgm,
    PlaySfx {
        name: String,
        #[serde(default = "default_ui_effect_volume")]
        volume: f32,
    },
    OpenUi {
        target: UiTarget,
        origin: Option<String>,
        arguments: Vec<crate::script::ui::UiPayload>,
    },
    CloseUi {
        value: crate::script::ui::UiPayload,
    },
    /// Complete the nearest story-owned UI request, closing its nested modals.
    CompleteUi {
        value: crate::script::ui::UiPayload,
    },
    Save {
        slot: String,
    },
    SaveTitled { slot: String, title: String },
    SetSlotComment { slot: String, comment: String },
    DeleteSave {
        slot: String,
    },
    TransferSave {
        operation: crate::storage::SlotTransfer,
        source: String,
        destination: String,
    },
    Load {
        slot: String,
    },
    HistoryRollback {
        id: u64,
    },
    PreviousCheckpoint(crate::state::SeekKind),
    RollbackScene { id: usize },
    NextCheckpoint(crate::state::SeekKind),
    NextDialogue,
    HideInterface,
    SuppressShortcut { name: String, duration: hiraku_script::ScriptDuration },
    Exit,
    SetVolume {
        channel: String,
        value: f32,
    },
    SetPreference(crate::storage::PreferenceChange),
    SetAutoDialogue(bool),
    SetFastForward(bool),
    Navigate(NavigationRequest),
}

fn default_ui_effect_volume() -> f32 {
    1.0
}

/// Runtime metadata for an ordinary HKS expression captured by a declarative
/// UI property. It is skipped by serialization; UI authors never manipulate
/// this type or a signal handle directly.
pub(crate) use hiraku_ui::PropertyComputation;

/// Recreated when a screen is mounted; pending click execution is not saved.
#[derive(Clone, Debug)]
pub(crate) struct UiCallback {
    pub(crate) modifiers: crate::input::shortcut::Modifiers,
    pub(crate) dispatch_time: hiraku_script::ScriptDuration,
    pub(crate) owned_globals: std::collections::BTreeSet<String>,
    pub(crate) initialized_modules: std::collections::BTreeSet<String>,
    pub(crate) program: hiraku_script::LinkedProgram,
    pub(crate) callable: std::sync::Arc<hiraku_script::Value>,
    pub(crate) globals: std::sync::Arc<BTreeMap<String, hiraku_script::Value>>,
    pub(crate) required_globals: std::sync::Arc<std::collections::BTreeSet<String>>,
    pub(crate) origin: Option<String>,
    pub(crate) role_codec: Option<crate::script::capabilities::ui_roles::UiRoleCodec>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct UiPhaseAnimation {
    pub(crate) phases: Vec<crate::script::animation::AnimationPhase>,
    pub(crate) spec: crate::script::animation::AnimationSpec,
    /// Continuous rotation treats the last rotation as the equivalent of the
    /// first plus one turn, avoiding a backwards interpolation at the seam.
    #[serde(default)]
    pub(crate) continuous_rotation: bool,
}

/// A rendered declarative HKS UI root produced by `screen { ... }` or
/// `canvas { ... }`. Whether the root is modal is decided by its mount API:
/// `ui.open` blocks for a result, while `ui.mount` remains non-modal.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ScreenSpec {
    #[serde(default)]
    pub(crate) layout: ScreenLayout,
    #[serde(default)]
    pub(crate) overlay_order: Option<i32>,
    /// An authored single row: left/right in document order, without wrapping.
    #[serde(default)]
    pub(crate) horizontal_focus: bool,
    #[serde(default)]
    pub(crate) confirm_on_faces: bool,
    /// Mount-owned frame callback, receiving an exact Duration from the UI clock.
    #[serde(skip)]
    pub(crate) on_update: Option<UiCallback>,
    #[serde(skip)]
    pub(crate) on_advance: Option<UiCallback>,
    #[serde(skip)]
    pub(crate) shortcuts: Option<crate::input::shortcut::Bindings>,
    #[serde(skip)]
    pub(crate) on_back: Option<UiCallback>,
    /// True when `.dismissible()` is declared on the screen (allows Back to close `R?` with `null`).
    #[serde(default)]
    pub(crate) dismissible: bool,
    #[serde(skip)]
    pub(crate) on_two_finger_tap: Option<UiCallback>,
    #[serde(skip)]
    pub(crate) on_three_finger_press: Option<UiCallback>,
    #[serde(skip)]
    pub(crate) on_swipe: Option<Box<[Option<UiCallback>; 4]>>,
    /// Mounted overlays explicitly allowed above this modal screen.
    #[serde(default)]
    pub(crate) allowed_overlays: Vec<String>,
    #[serde(default)]
    pub(crate) fade_duration: std::time::Duration,
    #[serde(default)]
    pub(crate) content_fade_duration: std::time::Duration,
    #[serde(default)]
    pub(crate) pauses_scene: bool,
    #[serde(default)]
    pub(crate) timers_paused: bool,
    /// One-shot callbacks owned by this mount; not persisted executions.
    #[serde(skip)]
    pub(crate) timers: Vec<(hiraku_script::ScriptDuration, UiCallback)>,
    /// Ephemeral compiled renderer; scene saves rebuild UI from its source.
    #[serde(skip)]
    pub(crate) composition: Option<std::sync::Arc<crate::script::ui::UiComposition>>,
    /// Optional title rendered by the default panel mode.
    pub(crate) title: Option<String>,
    /// When `true`, wraps children in the default centered panel.
    ///
    /// Set this to `false` for Ren'Py-style full-screen layouts where each child
    /// controls its own position with `left`, `right`, `top`, or `bottom`.
    #[serde(default = "default_screen_panel")]
    pub(crate) panel: bool,
    /// Width of the default panel, in logical pixels.
    #[serde(default)]
    pub(crate) width: Option<f32>,
    /// Full-screen catalog texture drawn behind all screen children.
    #[serde(default)]
    pub(crate) background_texture: Option<ScreenTexture>,
    /// Horizontal alignment for the default panel: `0.0` left, `0.5` center, `1.0` right.
    #[serde(default)]
    pub(crate) xalign: f32,
    /// Vertical alignment for the default panel: `0.0` top, `0.5` center, `1.0` bottom.
    #[serde(default)]
    pub(crate) yalign: f32,
    /// Padding applied to the default panel, in logical pixels.
    #[serde(default)]
    pub(crate) padding: f32,
    /// Gap between children in the default panel, in logical pixels.
    #[serde(default)]
    pub(crate) gap: f32,
    /// Full-screen overlay color in `[r, g, b, a]` form.
    #[serde(default)]
    pub(crate) overlay: Option<[f32; 4]>,
    /// Default panel background color in `[r, g, b, a]` form.
    #[serde(default)]
    pub(crate) background: Option<[f32; 4]>,
    /// Default panel border color in `[r, g, b, a]` form.
    #[serde(default)]
    pub(crate) border: Option<[f32; 4]>,
    /// Child nodes rendered inside the screen root or default panel.
    #[serde(default)]
    pub(crate) children: Vec<ScreenNode>,
}

pub(crate) const DEFAULT_DIALOGUE_OVERLAY_ORDER: i32 = 0;
pub(crate) const DEFAULT_MOUNTED_OVERLAY_ORDER: i32 = 10;

impl ScreenSpec {
    /// Resolves the effective overlay z-offset relative to `SCREEN_ACTIVE_Z`.
    ///
    /// When a script does not explicitly call `.overlayOrder(...)`, the dialogue printer
    /// (`__role.dialogue`) sits at the base HUD layer (`0`) while mounted overlays such as
    /// touch quickmenus sit above it (`10`), independent of entity spawn order.
    pub(crate) fn effective_overlay_order(&self, is_printer: bool) -> i32 {
        self.overlay_order.unwrap_or(if is_printer {
            DEFAULT_DIALOGUE_OVERLAY_ORDER
        } else {
            DEFAULT_MOUNTED_OVERLAY_ORDER
        })
    }
}

/// A single displayable in an HKS screen tree.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) enum ScreenNode {
    /// Static UI text.
    Text(TextNode),
    /// A clickable text button that returns `value` from `screen(...)`.
    Button(ButtonNode),
    /// A UI image resolved from the texture catalog.
    Image(ScreenImageNode),
    /// A clickable texture with optional hover artwork.
    ImageButton(ScreenImageButtonNode),
    /// A non-interactive horizontal progress bar.
    Bar(BarNode),
    /// A horizontal flex container.
    Row(ContainerNode),
    /// A vertical flex container.
    Column(ContainerNode),
    /// A clipped vertical viewport whose children can be scrolled.
    Scrollable(ScrollableNode),
    /// A locally stateful two-visual toggle.
    Toggle(ToggleNode),
    /// A model-owned input; user edits are proposals delivered to onChange.
    Input(InputNode),
    /// Empty fixed-size space.
    Spacer(SpacerNode),
}

/// Opaque execution-site identity, used only within one mounted document.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum UiNodeOrigin {
    Closure(u32, u32),
    Function(u32, u32),
}

impl UiNodeOrigin {
    pub(crate) fn of(value: &hiraku_script::Value) -> Option<Self> {
        match value {
            hiraku_script::Value::Closure { module: Some(module), region, .. } =>
                Some(Self::Closure(*module, *region)),
            hiraku_script::Value::Function { module: Some(module), symbol } =>
                Some(Self::Function(*module, symbol.0)),
            _ => None,
        }
    }
}

#[derive(Component, Clone, Debug)]
pub(crate) struct HoverHandler {
    pub(crate) site: UiNodeOrigin,
    pub(crate) occurrence: usize,
    pub(crate) mask: Option<std::sync::Arc<[Rect]>>,
    pub(crate) enabled: bool,
    pub(crate) reactive_enabled: Option<Box<PropertyComputation>>,
    pub(crate) callback: UiCallback,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ScrollableNode {
    #[serde(skip)]
    pub(crate) origin: Option<UiNodeOrigin>,
    pub(crate) children: Vec<ScreenNode>,
    pub(crate) speed: f32,
    #[serde(default)]
    pub(crate) default_scroll_anchor: ScrollAnchor,
    #[serde(default)]
    pub(crate) layout: ScreenLayout,
}

hiraku_script::hks_define! {
#[hks(effect = pure)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) enum ScrollAnchor {
    #[default]
    Top,
    Center,
    Bottom,
}
impl ScrollAnchor {
    #[getter]
    fn top() -> ScrollAnchor { Self::Top }
    #[getter]
    fn center() -> ScrollAnchor { Self::Center }
    #[getter]
    fn bottom() -> ScrollAnchor { Self::Bottom }
}
}

impl ScrollAnchor {
    pub(crate) fn fraction(self) -> f32 {
        match self {
            Self::Top => 0.0,
            Self::Center => 0.5,
            Self::Bottom => 1.0,
        }
    }
}

#[derive(Component)]
pub(crate) struct InitialScrollAnchor(pub(crate) ScrollAnchor);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ToggleNode {
    #[serde(default = "default_button_enabled")]
    pub(crate) enabled: bool,
    #[serde(skip)]
    pub(crate) reactive_enabled: Option<PropertyComputation>,
    pub(crate) unchecked: ScreenImageNode,
    pub(crate) checked: ScreenImageNode,
    #[serde(skip)]
    pub(crate) visual_hover: [Option<Box<HoverHandler>>; 2],
    pub(crate) value: bool,
    #[serde(skip)]
    pub(crate) reactive_value: Option<PropertyComputation>,
    #[serde(skip)]
    pub(crate) on_change: Option<UiCallback>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) enum InputKind {
    Checkbox,
    Slider {
        min: f64,
        max: f64,
        #[serde(default)]
        vertical: bool,
    },
    TextInput { placeholder: String },
}

/// Track and fill can be supplied by separate artwork; the thumb is required.
pub(crate) type SliderSkin<T> = (Option<T>, Option<T>, T);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct InputNode {
    #[serde(default)]
    pub(crate) slider_skin: Option<SliderSkin<ScreenTexture>>,
    pub(crate) kind: InputKind,
    pub(crate) value: StoredValue,
    pub(crate) enabled: bool,
    #[serde(skip)]
    pub(crate) reactive_enabled: Option<PropertyComputation>,
    pub(crate) layout: ScreenLayout,
    pub(crate) text_size: Option<f32>,
    pub(crate) text_color: Option<[f32; 4]>,
    pub(crate) background: Option<[f32; 4]>,
    #[serde(skip)]
    pub(crate) reactive_value: Option<PropertyComputation>,
    #[serde(skip)]
    pub(crate) on_change: Option<UiCallback>,
    #[serde(skip)]
    pub(crate) on_commit: Option<UiCallback>,
}

/// Shared layout options supported by most screen nodes.
///
/// Pixel fields and percent fields intentionally coexist. If both are set, the
/// percent value wins. Position fields switch the node to absolute positioning.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct ScreenLayout {
    #[serde(default)]
    pub(crate) text_underline: Option<TextUnderline>,
    /// Absolute text line height in logical pixels; otherwise use font-relative leading.
    #[serde(default)]
    pub(crate) line_height: Option<f32>,
    #[serde(skip)]
    pub(crate) reactive_size: Option<Box<PropertyComputation>>,
    #[serde(skip)]
    pub(crate) reactive_position: Option<Box<PropertyComputation>>,
    #[serde(skip)]
    pub(crate) size_width_override: bool,
    /// Button press state, independent of accepted clicks (release inside).
    #[serde(skip)]
    pub(crate) on_pressed_change: Option<Box<UiCallback>>,
    #[serde(skip)]
    pub(crate) on_hover_change: Option<Box<HoverHandler>>,
    #[serde(default)]
    pub(crate) hover_brightness: Option<f32>,
    #[serde(default)]
    pub(crate) keyframes: Vec<UiKeyframe>,
    #[serde(default)]
    pub(crate) repeat_keyframes: bool,
    #[serde(default)]
    pub(crate) track: Option<UiTrackReference>,
    #[serde(default)]
    pub(crate) shader: Option<UiShaderSpec>,
    /// Intrinsic content measurement instead of container defaults such as 100% width.
    #[serde(default)]
    pub(crate) fit_content: bool,
    #[serde(default)]
    pub(crate) rotation: f32,
    #[serde(default)]
    pub(crate) font_family: Option<String>,
    #[serde(default)]
    pub(crate) text_reveal: Option<u32>,
    #[serde(skip)]
    pub(crate) reactive_text_reveal: Option<PropertyComputation>,
    /// Opt into Unity-style RectTransform image stretching instead of contain.
    #[serde(default)]
    pub(crate) image_stretch: bool,
    /// Multiplicative sRGBA tint; alpha preserves the image's own transparency.
    #[serde(default)]
    pub(crate) image_tint: Option<[f32; 4]>,
    /// None preserves the standard text shadow; false is useful on paper UI.
    #[serde(default)]
    pub(crate) text_shadow: Option<bool>,
    /// Keep text on one line and shrink its font to the available width.
    #[serde(default)]
    pub(crate) text_fit: bool,
    /// Clip descendants to this node's bounds without creating a scroll area.
    #[serde(default)]
    pub(crate) clip: bool,
    #[serde(default)]
    pub(crate) flip_x: bool,
    #[serde(default)]
    pub(crate) hover_offset: Option<[f32; 2]>,
    #[serde(default)]
    pub(crate) hover_active: bool,
    #[serde(skip)]
    pub(crate) reactive_hover_active: Option<PropertyComputation>,
    /// Static visibility used before or instead of a live visibility binding.
    #[serde(default)]
    pub(crate) hidden: bool,
    /// Multiplicative subtree opacity in `0.0..=1.0`, inherited by descendants.
    #[serde(default)]
    pub(crate) opacity: Option<f32>,
    #[serde(skip)]
    pub(crate) reactive_opacity: Option<PropertyComputation>,
    /// Optional live Bool signal controlling whether this node participates in rendering/layout.
    #[serde(default)]
    pub(crate) visible_binding: Option<String>,
    #[serde(skip)]
    pub(crate) reactive_visibility: Option<PropertyComputation>,
    /// Optional engine-owned entrance/timeline animation specification.
    #[serde(default)]
    pub(crate) animation: Option<crate::script::animation::AnimationSpec>,
    #[serde(default)]
    pub(crate) phase_animation: Option<UiPhaseAnimation>,
    /// Fixed width in logical pixels.
    #[serde(default)]
    pub(crate) width: Option<f32>,
    /// Fixed height in logical pixels.
    #[serde(default)]
    pub(crate) height: Option<f32>,
    /// Width as a percent of the UI viewport (not the parent node).
    #[serde(default)]
    pub(crate) width_percent: Option<f32>,
    /// Height as a percent of the UI viewport (not the parent node).
    #[serde(default)]
    pub(crate) height_percent: Option<f32>,
    /// Minimum width in logical pixels.
    #[serde(default)]
    pub(crate) min_width: Option<f32>,
    /// Absolute left inset in logical pixels.
    #[serde(default)]
    pub(crate) left: Option<f32>,
    /// Absolute left inset measured in percent of the UI viewport width.
    #[serde(default)]
    pub(crate) left_percent: Option<f32>,
    /// Absolute right inset in logical pixels.
    #[serde(default)]
    pub(crate) right: Option<f32>,
    /// Absolute right inset measured in percent of the UI viewport width.
    #[serde(default)]
    pub(crate) right_percent: Option<f32>,
    /// Absolute top inset in logical pixels.
    #[serde(default)]
    pub(crate) top: Option<f32>,
    /// Absolute top inset measured in percent of the UI viewport height.
    #[serde(default)]
    pub(crate) top_percent: Option<f32>,
    /// Absolute bottom inset in logical pixels.
    #[serde(default)]
    pub(crate) bottom: Option<f32>,
    /// Absolute bottom inset measured in percent of the UI viewport height.
    #[serde(default)]
    pub(crate) bottom_percent: Option<f32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct TextUnderline {
    pub(crate) texture: ScreenTexture,
    pub(crate) height: f32,
    pub(crate) offset: f32,
}

/// Static text in an HKS screen.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct TextNode {
    /// Text content.
    pub(crate) text: String,
    /// Optional normalized live template. Static story values are captured
    /// during component evaluation; unresolved fields are read from UiModels.
    #[serde(default)]
    pub(crate) binding: Option<String>,
    #[serde(skip)]
    pub(crate) reactive_text: Option<PropertyComputation>,
    /// Font size in logical pixels.
    #[serde(default = "default_text_size")]
    pub(crate) size: f32,
    /// Text color in `[r, g, b, a]` form.
    #[serde(default)]
    pub(crate) color: Option<[f32; 4]>,
    /// Text alignment: `0.0` left, `0.5` center, `1.0` right.
    #[serde(default)]
    pub(crate) align: Option<f32>,
    /// Size and absolute positioning.
    #[serde(default)]
    pub(crate) layout: ScreenLayout,
}

impl StoredValue {
    pub(crate) fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            _ => None,
        }
    }

    pub(crate) fn as_number(&self) -> Option<f64> {
        match self {
            Self::Int(value) => Some(*value as f64),
            Self::Float(value) => Some(*value),
            _ => None,
        }
    }

    pub(crate) fn display(&self) -> String {
        match self {
            Self::Bool(value) => value.to_string(),
            Self::Int(value) => value.to_string(),
            Self::UInt(value) => value.to_string(),
            Self::Float(value) => value.to_string(),
            Self::Duration(value) => value.to_string(),
            Self::String(value) => value.clone(),
            Self::Array(_) | Self::Map(_) => "<object>".to_string(),
        }
    }
}

/// Engine- and game-provided typed model roots consumed by live HKS UI bindings.
///
/// HKS selectors traverse each root in the VM. The engine therefore never
/// flattens a selector such as `dialogue.text` into an opaque string key.
#[derive(Resource, Default)]
pub struct UiModels {
    roots: BTreeMap<String, StoredValue>,
    revision: u64,
    pub service_revisions: BTreeMap<&'static str, u64>,
    query_revisions: [u64; 2],
    pub countdowns: BTreeMap<String, std::time::Duration>,
    /// Native service inputs, kept outside script-visible model roots.
    pub preferences: crate::storage::UserSettings,
    pub(crate) current_music: String,
    pub(crate) fixed_pitch_families: crate::fonts::FamilyCatalog,
    pub(crate) font_collection: crate::fonts::FontCollection,
    pub(crate) localization: crate::localization::Localization,
    pub(crate) voice_characters: std::sync::Arc<BTreeMap<String, String>>,
}

impl UiModels {
    pub(crate) fn set_voice_characters(&mut self, characters: std::sync::Arc<BTreeMap<String, String>>) {
        self.voice_characters = characters;
    }
    pub(crate) fn set_current_music(&mut self, scene: &crate::state::SceneSnapshot) {
        let name = scene.bgm.as_ref().and_then(|track| std::path::Path::new(&track.path).file_stem())
            .and_then(|stem| stem.to_str()).unwrap_or("");
        if self.current_music != name {
            name.clone_into(&mut self.current_music);
            self.invalidate_service("music");
        }
    }
    pub fn set_query_revisions(&mut self, revisions: [u64; 2]) {
        if self.query_revisions != revisions {
            self.query_revisions = revisions;
            self.revision = self.revision.checked_add(1).expect("UI model revision exhausted");
        }
    }

    pub fn property_service_revision(&self, service: &str) -> u64 {
        let ready = match service {
            "profile" => self.query_revisions[0],
            "storage" => self.query_revisions[1],
            _ => 0,
        };
        self.service_revisions.get(service).copied().unwrap_or_default()
            .checked_add(ready).expect("UI property service revision exhausted")
    }

    pub fn set_preferences(&mut self, preferences: &crate::storage::UserSettings) {
        if self.preferences != *preferences {
            self.preferences.clone_from(preferences);
            self.invalidate_service("preferences");
        }
    }

    pub fn set_countdowns(&mut self, countdowns: BTreeMap<String, std::time::Duration>) {
        if self.countdowns != countdowns {
            self.countdowns = countdowns;
            self.invalidate_service("clock");
        }
    }
    /// Every translated UI text depends on the active language.
    pub(crate) fn set_localization(&mut self, localization: crate::localization::Localization) {
        self.localization = localization;
        self.invalidate_service("localization");
    }

    pub fn invalidate_service(&mut self, name: &'static str) {
        let revision = self.service_revisions.entry(name).or_default();
        *revision = revision
            .checked_add(1)
            .expect("UI service revision must not be exhausted");
        self.revision = self
            .revision
            .checked_add(1)
            .expect("UI model revision must not be exhausted");
    }

    pub fn set(&mut self, name: impl Into<String>, value: StoredValue) {
        let name = name.into();
        if self.roots.get(&name) == Some(&value) {
            return;
        }
        self.roots.insert(name, value);
        self.revision = self
            .revision
            .checked_add(1)
            .expect("UI model revision must not be exhausted");
    }

    pub fn remove(&mut self, name: &str) {
        if self.roots.remove(name).is_some() {
            self.revision = self
                .revision
                .checked_add(1)
                .expect("UI model revision must not be exhausted");
        }
    }

    pub fn get(&self, path: &str) -> Option<&StoredValue> {
        model_value(&self.roots, path)
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn roots(&self) -> impl Iterator<Item = (&str, &StoredValue)> {
        self.roots
            .iter()
            .map(|(name, value)| (name.as_str(), value))
    }
}

/// A declared model root may be a canonical module-qualified global name.
/// Prefer the longest declared root, then traverse its record fields.
pub(crate) fn model_value<'a>(
    roots: &'a BTreeMap<String, StoredValue>,
    path: &str,
) -> Option<&'a StoredValue> {
    let mut root = path;
    loop {
        if let Some(mut value) = roots.get(root) {
            if root.len() < path.len() {
                for field in path[root.len() + 1..].split('.') {
                    let StoredValue::Map(fields) = value else { return None };
                    value = fields.get(field)?;
                }
            }
            return Some(value);
        }
        root = root.rsplit_once('.')?.0;
    }
}

/// Runtime binding attached only to text entities which read live models.
#[derive(Component)]
pub(crate) struct UiTextBinding {
    pub(crate) template: String,
    pub(crate) rendered_revision: u64,
}

#[derive(Component)]
pub(crate) struct UiVisibilityBinding {
    pub(crate) signal: String,
    pub(crate) rendered_revision: u64,
}

#[derive(Component)]
pub(crate) struct UiEnabledBinding {
    pub(crate) signal: String,
    pub(crate) rendered_revision: u64,
}

#[derive(Component)]
pub(crate) struct UiProgressBinding {
    pub(crate) signal: String,
    pub(crate) min: f32,
    pub(crate) max: f32,
    pub(crate) rendered_revision: u64,
}

#[derive(Component)]
pub(crate) struct UiReactiveTextBinding {
    pub(crate) expression: PropertyComputation,
    pub(crate) rendered_revision: u64,
}

#[derive(Component)]
pub(crate) struct UiReactiveVisibilityBinding {
    pub(crate) expression: PropertyComputation,
    pub(crate) rendered_revision: u64,
}

#[derive(Component)]
pub(crate) struct UiReactiveOpacityBinding {
    pub(crate) expression: PropertyComputation,
    pub(crate) rendered_revision: u64,
}

#[derive(Component)]
pub(crate) struct UiReactiveEnabledBinding {
    pub(crate) expression: PropertyComputation,
    pub(crate) rendered_revision: u64,
}

#[derive(Component)]
pub(crate) struct UiReactiveProgressBinding {
    pub(crate) expression: PropertyComputation,
    pub(crate) min: f32,
    pub(crate) max: f32,
    pub(crate) rendered_revision: u64,
}

#[derive(Component)]
pub(crate) struct UiAnimationPlayer {
    pub(crate) spec: crate::script::animation::AnimationSpec,
    pub(crate) elapsed: f32,
    pub(crate) phases: Option<Vec<crate::script::animation::AnimationPhase>>,
    pub(crate) continuous_rotation: bool,
}

/// A clickable text button in an HKS screen.
///
/// The button is intentionally text-first because that is the common Ren'Py
/// `textbutton` case. Image-backed buttons can be added later without changing
/// the existing ergonomic map shape.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ButtonNode {
    #[serde(default)]
    pub(crate) hovered_when_disabled: bool,
    /// Declarative visual content, positioned inside the button's hit bounds.
    #[serde(default)]
    pub(crate) children: Vec<ScreenNode>,
    #[serde(default)]
    pub(crate) hovered_content: Option<Box<ScreenNode>>,
    #[serde(default)]
    pub(crate) pressed_content: Option<Box<ScreenNode>>,
    /// Label shown inside the button.
    pub(crate) text: String,
    /// Value returned from `screen(...)` when the button is pressed.
    ///
    /// Modal buttons normally use `value`. Non-modal overlays often use
    /// `action` instead.
    #[serde(default)]
    pub(crate) value: Option<StoredValue>,
    /// Script callback invoked only after a click is accepted.
    #[serde(skip)]
    pub(crate) on_click: Option<UiCallback>,
    /// Whether the button can be pressed.
    ///
    /// Disabled buttons remain visible and use insensitive colors, matching
    /// Ren'Py's `insensitive` state.
    #[serde(default = "default_button_enabled")]
    pub(crate) enabled: bool,
    #[serde(default)]
    pub(crate) enabled_binding: Option<String>,
    #[serde(skip)]
    pub(crate) reactive_enabled: Option<PropertyComputation>,
    /// Label font size in logical pixels.
    #[serde(default = "default_button_size")]
    pub(crate) size: f32,
    /// Idle label color.
    #[serde(default)]
    pub(crate) color: Option<[f32; 4]>,
    /// Hover label color.
    #[serde(default)]
    pub(crate) hovered_color: Option<[f32; 4]>,
    /// Pressed label color.
    #[serde(default)]
    pub(crate) pressed_color: Option<[f32; 4]>,
    /// Disabled label color.
    #[serde(default)]
    pub(crate) insensitive_color: Option<[f32; 4]>,
    /// Idle background color.
    #[serde(default)]
    pub(crate) background: Option<[f32; 4]>,
    /// Border color.
    #[serde(default)]
    pub(crate) border: Option<[f32; 4]>,
    /// Hover background color.
    #[serde(default)]
    pub(crate) hovered_background: Option<[f32; 4]>,
    /// Pressed background color.
    #[serde(default)]
    pub(crate) pressed_background: Option<[f32; 4]>,
    #[serde(default)]
    pub(crate) background_texture: Option<ScreenTexture>,
    #[serde(default)]
    pub(crate) hovered_background_texture: Option<ScreenTexture>,
    /// Scale applied while hovering. Defaults to `1.0`.
    #[serde(default = "default_interaction_scale")]
    pub(crate) hover_scale: f32,
    /// Scale applied while pressed. Defaults to `1.0`.
    #[serde(default = "default_interaction_scale")]
    pub(crate) press_scale: f32,
    /// Label alignment inside the button: `0.0` left, `0.5` center, `1.0` right.
    #[serde(default)]
    pub(crate) align: Option<f32>,
    /// Horizontal padding in logical pixels.
    #[serde(default)]
    pub(crate) padding_x: Option<f32>,
    /// Vertical padding in logical pixels.
    #[serde(default)]
    pub(crate) padding_y: Option<f32>,
    /// Border width in logical pixels.
    #[serde(default)]
    pub(crate) border_width: Option<f32>,
    /// Corner radius in logical pixels.
    #[serde(default)]
    pub(crate) radius: Option<f32>,
    /// Size and absolute positioning.
    #[serde(default)]
    pub(crate) layout: ScreenLayout,
}

/// An image displayable in an HKS screen.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ScreenImageNode {
    pub(crate) texture: ScreenTexture,
    /// Local artwork while the primary texture is loading; neither gates the screen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) placeholder: Option<ScreenTexture>,
    /// Size and absolute positioning.
    #[serde(default)]
    pub(crate) layout: ScreenLayout,
}

/// A texture path and optional source rectangle resolved during script evaluation.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ScreenTexture {
    pub(crate) path: String,
    /// Source rectangle `[left, top, width, height]` in texture pixels.
    #[serde(default)]
    pub(crate) rect: Option<[f32; 4]>,
}

/// A catalog-backed image button with optional hover artwork.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ScreenImageButtonNode {
    pub(crate) texture: ScreenTexture,
    /// Normal, hovered and pressed images may resolve independently.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) placeholders: Option<Box<[Option<ScreenTexture>; 3]>>,
    #[serde(default)]
    pub(crate) pressed_texture: Option<ScreenTexture>,
    #[serde(default)]
    pub(crate) pressed_layout: Option<ScreenLayout>,
    #[serde(default)]
    pub(crate) hovered_texture: Option<ScreenTexture>,
    /// Size and absolute positioning while the pointer hovers the button.
    #[serde(default)]
    pub(crate) hovered_layout: Option<ScreenLayout>,
    /// Scale applied while hovering. Defaults to `1.0`.
    #[serde(default = "default_interaction_scale")]
    pub(crate) hover_scale: f32,
    /// Scale applied while pressed. Defaults to `1.0`.
    #[serde(default = "default_interaction_scale")]
    pub(crate) press_scale: f32,
    /// Value returned from `screen(...)` when the button is released.
    #[serde(default)]
    pub(crate) value: Option<StoredValue>,
    /// Script callback invoked only after a click is accepted.
    #[serde(skip)]
    pub(crate) on_click: Option<UiCallback>,
    /// Whether the button can be pressed.
    #[serde(default = "default_button_enabled")]
    pub(crate) enabled: bool,
    #[serde(default)]
    pub(crate) enabled_binding: Option<String>,
    #[serde(skip)]
    pub(crate) reactive_enabled: Option<PropertyComputation>,
    /// Whether a disabled button still displays its hover artwork.
    #[serde(default)]
    pub(crate) hovered_when_disabled: bool,
    /// Size and absolute positioning.
    #[serde(default)]
    pub(crate) layout: ScreenLayout,
}

/// A non-interactive horizontal progress bar.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct BarNode {
    /// Current value.
    pub(crate) value: f32,
    #[serde(default)]
    pub(crate) binding: Option<String>,
    #[serde(skip)]
    pub(crate) reactive_value: Option<PropertyComputation>,
    /// Minimum value.
    #[serde(default)]
    pub(crate) min: f32,
    /// Maximum value.
    #[serde(default = "default_bar_max")]
    pub(crate) max: f32,
    /// Bar width in logical pixels.
    #[serde(default = "default_bar_width")]
    pub(crate) width: f32,
    /// Bar height in logical pixels.
    #[serde(default = "default_bar_height")]
    pub(crate) height: f32,
    /// Track background color.
    #[serde(default)]
    pub(crate) background: Option<[f32; 4]>,
    /// Filled portion color.
    #[serde(default)]
    pub(crate) fill: Option<[f32; 4]>,
    /// Border color.
    #[serde(default)]
    pub(crate) border: Option<[f32; 4]>,
    #[serde(default)]
    pub(crate) layout: ScreenLayout,
}

/// A flex container used by `vbox`, `hbox`, and `frame` HKS nodes.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ContainerNode {
    /// Gap between children in logical pixels.
    #[serde(default)]
    pub(crate) gap: f32,
    /// Uniform padding in logical pixels.
    #[serde(default)]
    pub(crate) padding: f32,
    /// Container background color.
    #[serde(default)]
    pub(crate) background: Option<[f32; 4]>,
    /// Container border color.
    #[serde(default)]
    pub(crate) border: Option<[f32; 4]>,
    /// Main-axis distribution: `start`, `center`, `end`, `between`, `around`, or `evenly`.
    #[serde(default)]
    pub(crate) justify: Option<String>,
    /// Cross-axis alignment: `start`, `center`, `end`, or `stretch`.
    #[serde(default)]
    pub(crate) align_items: Option<String>,
    /// Size and absolute positioning.
    #[serde(default)]
    pub(crate) layout: ScreenLayout,
    /// Child nodes.
    #[serde(default)]
    pub(crate) children: Vec<ScreenNode>,
}

/// Fixed empty space inside a container.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct SpacerNode {
    /// Width in logical pixels.
    #[serde(default)]
    pub(crate) width: f32,
    /// Height in logical pixels.
    #[serde(default)]
    pub(crate) height: f32,
    #[serde(default)]
    pub(crate) layout: ScreenLayout,
}

/// Runtime state for modal declarative HKS screens.
///
/// The renderer keeps old and pending roots alive during transitions so a screen
/// replacement never exposes an empty frame while images are loading.
#[derive(Resource, Default)]
pub(crate) struct ScreenUiState {
    /// Player's temporary view of the stage, independent of authored printer visibility.
    pub(crate) interface_hidden: bool,
    /// Transient input embargoes survive a modal close, never a saved game.
    pub(crate) shortcut_blocks: Vec<(crate::input::shortcut::Chord, std::time::Duration)>,
    /// Overlay roots admitted by the active screen; nested modals revoke access.
    pub(crate) allowed_overlay_roots: Vec<Entity>,
    pub(crate) allowed_overlay_owner: Option<Entity>,
    pub(crate) closing_root: Option<Entity>,
    /// Suspended modal screens, retaining their UI state and story continuation.
    pub(crate) stack: Vec<(Entity, Option<crate::script::story::ScriptRequestId>)>,
    /// Currently interactive screen root.
    pub(crate) active_root: Option<Entity>,
    /// Closed story modal kept alive across same-frame / async replacement preparation.
    pub(crate) handoff_root: Option<Entity>,
    /// Newly spawned root waiting for image readiness and warm-up frames.
    pub(crate) pending_root: Option<PendingScreenRoot>,
    /// Old roots kept under the active screen for flicker-free replacement.
    pub(crate) stale_roots: Vec<StaleScreenRoot>,
    /// Stable request currently blocked in `ui.open(...)`.
    pub(crate) waiting: Option<crate::script::story::ScriptRequestId>,
}

/// Instance-owned non-modal overlays and the separate dialogue role.
#[derive(Resource, Default)]
pub(crate) struct OverlayUiState {
    /// Opaque session-stable instance keys, or the engine-owned dialogue role.
    pub(crate) roots: HashMap<String, Entity>,
    /// Teardown keeps its exact root addressable until every removal waiter finishes.
    pub(crate) retiring: HashMap<String, Entity>,
}

impl ScreenUiState {
    pub(crate) fn has_modal(&self) -> bool {
        self.active_root.is_some() || self.pending_root.is_some() || self.handoff_root.is_some()
    }

    pub(crate) fn is_transitioning(&self) -> bool {
        self.pending_root.is_some() || self.handoff_root.is_some()
    }

    pub(crate) fn contains_mount(&self, root: Entity, overlays: &OverlayUiState) -> bool {
        self.active_root == Some(root)
            || self.stack.iter().any(|(entity, _)| *entity == root)
            || overlays.roots.values().any(|entity| *entity == root)
    }

    /// Only the top modal receives input; overlays are interactive without a modal.
    pub(crate) fn accepts_input(&self, root: Entity, overlays: &OverlayUiState) -> bool {
        !self.interface_hidden && self.closing_root.is_none()
            && !self.is_transitioning()
            && self.active_root.map_or_else(
                || self.stack.is_empty() && overlays.roots.values().any(|entity| *entity == root),
                |active| {
                    active == root
                        || (self.allowed_overlay_owner == Some(active)
                            && self.allowed_overlay_roots.contains(&root))
                },
            )
    }
}

/// A screen root that has been spawned but is not interactive yet.
pub(crate) struct PendingScreenRoot {
    /// Pending UI root entity.
    pub(crate) entity: Entity,
    /// Previous root kept visible until this pending root is ready.
    pub(crate) previous: Option<Entity>,
    /// Images that must be loaded before this screen becomes active.
    pub(crate) wait_images: Vec<Handle<Image>>,
    /// Extra update frames after image readiness, allowing layout and texture preparation to settle.
    pub(crate) ready_frames_remaining: u8,
    /// Stable request completed by a button intent.
    pub(crate) done: Option<crate::script::story::ScriptRequestId>,
}

/// An old screen root kept briefly under a replacement screen.
#[derive(Clone, Debug)]
pub(crate) struct StaleScreenRoot {
    /// Root entity to despawn after it is safe.
    pub(crate) entity: Entity,
    /// Minimum frames to keep the old root alive.
    pub(crate) frames_remaining: u8,
    /// Optional images to wait on before despawning.
    pub(crate) wait_images: Vec<Handle<Image>>,
}

/// Marker component for a screen root.
#[derive(Component)]
pub(crate) struct ScreenUiRoot;

/// Marker component for entities that belong to a declarative HKS screen.
#[derive(Component)]
pub(crate) struct ScreenUiNode;

/// Runtime interaction state for a screen button.
#[derive(Component, Clone)]
pub(crate) struct ScreenUiButton {
    pub(crate) hovered_when_disabled: bool,
    /// Root this button belongs to; stale/pending roots are ignored.
    pub(crate) root: Entity,
    /// Intent value returned to the story runtime when the button is pressed.
    pub(crate) value: Option<StoredValue>,
    /// Whether press interactions should produce a value.
    pub(crate) enabled: bool,
    /// Text child whose color changes with interaction state.
    pub(crate) text_entity: Entity,
    /// Idle background color.
    pub(crate) normal_background: Color,
    /// Hover background color.
    pub(crate) hovered_background: Color,
    /// Pressed background color.
    pub(crate) pressed_background: Color,
    /// Disabled background color.
    pub(crate) insensitive_background: Color,
    /// Idle label color.
    pub(crate) normal_text_color: Color,
    /// Hover label color.
    pub(crate) hovered_text_color: Color,
    /// Pressed label color.
    pub(crate) pressed_text_color: Color,
    /// Disabled label color.
    pub(crate) insensitive_text_color: Color,
    pub(crate) hover_scale: f32,
    pub(crate) press_scale: f32,
    pub(crate) normal_texture: Option<Handle<Image>>,
    pub(crate) normal_atlas: Option<TextureAtlas>,
    pub(crate) normal_rect: Option<Rect>,
    pub(crate) hovered_texture: Option<Handle<Image>>,
    pub(crate) hovered_atlas: Option<TextureAtlas>,
    pub(crate) hovered_rect: Option<Rect>,
}

/// Marker component for the text child of a screen button.
#[derive(Component)]
pub(crate) struct ScreenUiButtonText;

/// Runtime interaction state for a texture-backed screen button.
#[derive(Component, Clone)]
pub(crate) struct ScreenUiImageButton {
    pub(crate) pressed_texture: Option<Handle<Image>>,
    pub(crate) pressed_rect: Option<Rect>,
    pub(crate) pressed_node: Option<Node>,
    /// Root this button belongs to; stale and pending roots are ignored.
    pub(crate) root: Entity,
    /// Intent value returned to the story runtime when pressed.
    pub(crate) value: Option<StoredValue>,
    /// Whether press interactions should produce a value.
    pub(crate) enabled: bool,
    /// Whether a disabled button still displays its hover artwork.
    pub(crate) hovered_when_disabled: bool,
    /// Idle source rectangle.
    pub(crate) normal_rect: Option<Rect>,
    /// Idle image handle.
    pub(crate) normal_texture: Handle<Image>,
    /// Idle atlas section, when the texture came from the catalog.
    pub(crate) normal_atlas: Option<TextureAtlas>,
    /// Hover source rectangle, when supplied by the script.
    pub(crate) hovered_rect: Option<Rect>,
    /// Hover image handle, when supplied by the script.
    pub(crate) hovered_texture: Option<Handle<Image>>,
    /// Hover atlas section, when supplied by the script.
    pub(crate) hovered_atlas: Option<TextureAtlas>,
    /// Layout restored while the hovered artwork is displayed.
    pub(crate) hovered_node: Option<Node>,
    /// Layout restored while the idle artwork is displayed.
    pub(crate) normal_node: Node,
    /// Script-authored scale applied while hovering.
    pub(crate) hover_scale: f32,
    /// Script-authored scale applied while pressed.
    pub(crate) press_scale: f32,
}

#[derive(Component)]
pub(crate) struct ScreenUiScrollable {
    pub(crate) speed: f32,
}

#[derive(Component)]
pub(crate) struct ScreenUiToggle {
    pub(crate) checked: bool,
    pub(crate) unchecked_node: Node,
    pub(crate) checked_node: Node,
    pub(crate) unchecked_texture: Handle<Image>,
    pub(crate) unchecked_atlas: Option<TextureAtlas>,
    pub(crate) unchecked_rect: Option<Rect>,
    pub(crate) checked_texture: Handle<Image>,
    pub(crate) checked_atlas: Option<TextureAtlas>,
    pub(crate) checked_rect: Option<Rect>,
}

fn default_interaction_scale() -> f32 {
    1.0
}

fn default_screen_panel() -> bool {
    true
}

fn default_text_size() -> f32 {
    26.0
}

fn default_button_size() -> f32 {
    28.0
}

fn default_button_enabled() -> bool {
    true
}

fn default_bar_max() -> f32 {
    1.0
}

fn default_bar_width() -> f32 {
    320.0
}

fn default_bar_height() -> f32 {
    18.0
}

/// Converts an HKS `[r, g, b, a]` color into Bevy's sRGB color type.
pub(crate) fn color_from_rgba(rgba: [f32; 4]) -> Color {
    Color::srgba(rgba[0], rgba[1], rgba[2], rgba[3])
}
