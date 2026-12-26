//! [`PetalsColorSwatch`] and [`PetalsColorPanel`] — interactive color swatch trigger and
//! Feathers-native GPU-smooth HSV/RGBA Color Panel widget & anchored popover.
//!
//! Architecture:
//! - **[`PetalsColorSwatch`]**: Clickable swatch button rendering a true checkerboard background
//!   under translucent alpha (via Bevy 0.20's official [`FeathersColorSwatch`] + CSS checkerboard
//!   fallback) + solid/alpha color preview + optional `#RRGGBB` / `#RRGGBBAA` summary label.
//! - **[`PetalsColorPanel`]**:
//!   - 2D HSV Saturation-Value [`PetalsSvColorPlane`] (`ValueChange<Vec2>`, backed by GPU WESL
//!     [`SvColorPlaneMaterial`] using `bevy_render::color_operations::hsv_to_linear_rgb` + layered
//!     `BackgroundGradient` fallback);
//!   - Official Bevy 0.20 [`FeathersColorSlider`] for **Hue** (`0..=360°`, `ColorChannel::HslHue`);
//!   - Official Bevy 0.20 [`FeathersColorSlider`] for **Alpha** (`0.0..=1.0`, `ColorChannel::Alpha`
//!     with native Feathers checkerboard, shown when `has_alpha: true`);
//!   - Synchronized **Hex input (`#RRGGBB` / `#RRGGBBAA`)** + **R / G / B / (A)
//!     [`PetalsScalarInput`] channels** supporting BOTH `is_byte_range: true` (`0..=255`) AND
//!     `is_byte_range: false` (`0.0..=1.0`), with neutral gray channel prefixes;
//!   - Compact row of preset color swatches (white, black, neutral grays, warm/cool accents, and
//!     transparent when `has_alpha` is `true`);
//!   - **Before vs Current** split comparison swatch (clicking `"Before"` reverts to initial color).
//! - Emits [`ColorPanelChange`] with `committed: false` during live scrubbing and `committed: true`
//!   on pointer release, scalar/hex commit, preset selection, or `"Before"` revert.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use bevy::{
    asset::io::embedded::EmbeddedAssetRegistry,
    feathers::{
        constants::{fonts, size},
        controls::{
            ColorChannel, ColorSwatchFg, ColorSwatchValue, FeathersColorSlider,
            FeathersColorSwatch, SliderBaseColor,
        },
        focus::FocusIndicator,
        rounded_corners::RoundedCorners,
    },
    input::{
        ButtonState,
        keyboard::{KeyCode, KeyboardInput},
    },
    input_focus::{FocusLost, FocusedInput, InputFocus, tab_navigation::TabIndex},
    picking::{
        cursor::EntityCursor,
        events::{
            PointerCancel, PointerDrag, PointerDragEnd, PointerDragStart, PointerPress,
            PointerRelease,
        },
        hover::Hovered,
        pointer::PointerButton,
    },
    prelude::*,
    render::render_resource::AsBindGroup,
    shader::{Shader, ShaderRef},
    text::{
        EditableText, FontSize, FontSourceTemplate, FontWeight, LineBreak, TextCursorStyle,
        TextEditChange,
    },
    ui::{
        BackgroundGradient, ColorStop, ComputedUiRenderTargetInfo, Gradient, InteractionDisabled,
        InterpolationColorSpace, LinearGradient, Pressed, UiGlobalTransform, UiScale, UiSystems,
        UiTransform, Val2,
    },
    ui_render::{
        UiMaterialPlugin,
        ui_material::{MaterialNode, UiMaterial},
    },
    ui_widgets::{Activate, Button, SliderValue, TextInput, ValueChange},
    window::SystemCursorIcon,
};

use super::{
    helpers::{set_disabled, visible, widget_font},
    overlay::{Overlay, PetalsOverlaySystems},
    popover::{PopoverPlacement, spawn_anchored_popover},
    scalar_input::{
        PetalsScalarInputProps, ScalarDraftChanged, ScalarEditCancelled, ScalarEditMode,
        ScalarDragState, ScalarValueChange, parse_scalar_text, spawn_scalar_input,
        sync_scalar_input,
    },
    text_field::{FieldSync, seed_text_field},
};
use crate::theme::{
    BorderToken, GAP, PADDING, PetalsPalette, PetalsThemeLocked, PetalsThemeManaged,
    PetalsThemeSystems, RADIUS, SMALL_SIZE, SurfaceToken, TextToken, WidgetStyle,
    paint_widget_styles,
};

/// Embedded shader asset path for [`SvColorPlaneMaterial`].
pub const SV_COLOR_PLANE_SHADER_EMBEDDED_PATH: &str = "hiraku_petals/shaders/sv_color_plane.wesl";
const SV_COLOR_PLANE_SHADER_URI: &str = "embedded://hiraku_petals/shaders/sv_color_plane.wesl";

const SV_COLOR_PLANE_SHADER_BYTES: &[u8] = br#"import bevy_ui_render::ui_vertex_output::UiVertexOutput;
import bevy_render::color_operations::hsv_to_linear_rgb;

struct SvColorPlaneUniform {
    params: vec4<f32>,
}

@group(1) @binding(0) var<uniform> uniform_data: SvColorPlaneUniform;

@fragment
fn fragment(in: UiVertexOutput) -> @location(0) vec4<f32> {
    let hue = fract(uniform_data.params.x);
    let sat = clamp(in.uv.x, 0.0, 1.0);
    let val = clamp(1.0 - in.uv.y, 0.0, 1.0);
    return vec4(hsv_to_linear_rgb(vec3(hue, sat, val)), 1.0);
}
"#;

const SV_PLANE_HEIGHT: f32 = 132.0;
const SV_PLANE_THUMB_SIZE: f32 = 11.0;
const COLOR_PANEL_WIDTH: f32 = 264.0;
const COLOR_PANEL_HEIGHT_RGB: f32 = 294.0;
const COLOR_PANEL_HEIGHT_RGBA: f32 = 318.0;

const CHECKER_LIGHT: Color = Color::srgb(0.36, 0.38, 0.42);
const CHECKER_DARK: Color = Color::srgb(0.20, 0.21, 0.24);

/// Bitmask bit for the Red channel (`0b0001`).
pub const COLOR_CHANNEL_MASK_R: u8 = 0b0001;
/// Bitmask bit for the Green channel (`0b0010`).
pub const COLOR_CHANNEL_MASK_G: u8 = 0b0010;
/// Bitmask bit for the Blue channel (`0b0100`).
pub const COLOR_CHANNEL_MASK_B: u8 = 0b0100;
/// Bitmask bit for the Alpha channel (`0b1000`).
pub const COLOR_CHANNEL_MASK_A: u8 = 0b1000;
/// Bitmask for all three RGB channels (`0b0111`).
pub const COLOR_CHANNEL_MASK_RGB: u8 = 0b0111;
/// Bitmask for all four RGBA channels (`0b1111`).
pub const COLOR_CHANNEL_MASK_ALL: u8 = 0b1111;

/// Default preset swatches displayed in [`PetalsColorPanel`].
pub const DEFAULT_COLOR_PRESETS_RGB: &[[f32; 4]] = &[
    [1.00, 1.00, 1.00, 1.0],
    [0.78, 0.80, 0.84, 1.0],
    [0.46, 0.49, 0.54, 1.0],
    [0.00, 0.00, 0.00, 1.0],
    [0.92, 0.34, 0.36, 1.0],
    [0.95, 0.68, 0.24, 1.0],
    [0.32, 0.78, 0.52, 1.0],
    [0.26, 0.58, 0.96, 1.0],
    [0.66, 0.44, 0.95, 1.0],
];

/// GPU UI material rendering a smooth 2D HSV Saturation-Value gradient plane.
#[derive(AsBindGroup, Asset, TypePath, Default, Debug, Clone)]
pub struct SvColorPlaneMaterial {
    /// `.x` stores normalized hue turns `[0.0, 1.0)`. Packed as `Vec4` for unconditional
    /// 16-byte uniform alignment on native and `wasm32` (WebGPU & WebGL2).
    #[uniform(0)]
    pub params: Vec4,
}

impl UiMaterial for SvColorPlaneMaterial {
    fn fragment_shader() -> ShaderRef {
        SV_COLOR_PLANE_SHADER_URI.into()
    }
}

/// Converts normalized sRGB `[r, g, b, a]` (`0.0..=1.0`) to HSVA `[hue_deg (0..360), sat, val, alpha]`.
pub fn rgba_to_hsva(rgba: [f32; 4]) -> [f32; 4] {
    let r = rgba[0].clamp(0.0, 1.0);
    let g = rgba[1].clamp(0.0, 1.0);
    let b = rgba[2].clamp(0.0, 1.0);
    let a = rgba[3].clamp(0.0, 1.0);

    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;

    let hue = if delta <= 1e-6 {
        0.0
    } else if (max - r).abs() <= 1e-6 {
        60.0 * (((g - b) / delta).rem_euclid(6.0))
    } else if (max - g).abs() <= 1e-6 {
        60.0 * (((b - r) / delta) + 2.0)
    } else {
        60.0 * (((r - g) / delta) + 4.0)
    }
    .rem_euclid(360.0);

    let sat = if max <= 1e-6 { 0.0 } else { delta / max };
    [hue, sat.clamp(0.0, 1.0), max.clamp(0.0, 1.0), a]
}

/// Converts HSVA `[hue_deg (0..360), sat (0..1), val (0..1), alpha (0..1)]` to sRGB `[r, g, b, a]`.
pub fn hsva_to_rgba(hsva: [f32; 4]) -> [f32; 4] {
    let h = hsva[0].rem_euclid(360.0);
    let s = hsva[1].clamp(0.0, 1.0);
    let v = hsva[2].clamp(0.0, 1.0);
    let a = hsva[3].clamp(0.0, 1.0);

    let c = v * s;
    let hp = h / 60.0;
    let x = c * (1.0 - (hp.rem_euclid(2.0) - 1.0).abs());
    let m = v - c;

    let (r1, g1, b1) = if hp < 1.0 {
        (c, x, 0.0)
    } else if hp < 2.0 {
        (x, c, 0.0)
    } else if hp < 3.0 {
        (0.0, c, x)
    } else if hp < 4.0 {
        (0.0, x, c)
    } else if hp < 5.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };

    [
        (r1 + m).clamp(0.0, 1.0),
        (g1 + m).clamp(0.0, 1.0),
        (b1 + m).clamp(0.0, 1.0),
        a,
    ]
}

/// Formats normalized `[r, g, b, a]` as uppercase `#RRGGBB` (when `!include_alpha`) or `#RRGGBBAA`.
pub fn format_color_hex(rgba: [f32; 4], include_alpha: bool) -> String {
    let r = (rgba[0].clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (rgba[1].clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (rgba[2].clamp(0.0, 1.0) * 255.0).round() as u8;
    if include_alpha {
        let a = (rgba[3].clamp(0.0, 1.0) * 255.0).round() as u8;
        format!("#{r:02X}{g:02X}{b:02X}{a:02X}")
    } else {
        format!("#{r:02X}{g:02X}{b:02X}")
    }
}

/// Parses `#RRGGBB`, `#RRGGBBAA` (or `#RGB` / `#RGBA`, with or without leading `#`) into normalized `[f32; 4]`.
pub fn parse_color_hex(raw: &str) -> Option<[f32; 4]> {
    let trimmed = raw.trim();
    let digits = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    match digits.len() {
        3 => {
            let r = u8::from_str_radix(&digits[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&digits[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&digits[2..3], 16).ok()? * 17;
            Some([r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0])
        }
        4 => {
            let r = u8::from_str_radix(&digits[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&digits[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&digits[2..3], 16).ok()? * 17;
            let a = u8::from_str_radix(&digits[3..4], 16).ok()? * 17;
            Some([
                r as f32 / 255.0,
                g as f32 / 255.0,
                b as f32 / 255.0,
                a as f32 / 255.0,
            ])
        }
        6 => {
            let r = u8::from_str_radix(&digits[0..2], 16).ok()?;
            let g = u8::from_str_radix(&digits[2..4], 16).ok()?;
            let b = u8::from_str_radix(&digits[4..6], 16).ok()?;
            Some([r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0])
        }
        8 => {
            let r = u8::from_str_radix(&digits[0..2], 16).ok()?;
            let g = u8::from_str_radix(&digits[2..4], 16).ok()?;
            let b = u8::from_str_radix(&digits[4..6], 16).ok()?;
            let a = u8::from_str_radix(&digits[6..8], 16).ok()?;
            Some([
                r as f32 / 255.0,
                g as f32 / 255.0,
                b as f32 / 255.0,
                a as f32 / 255.0,
            ])
        }
        _ => None,
    }
}

/// Converts a normalized `[0.0..=1.0]` channel into display scalar `(value, formatted)` for either
/// `0..=255` byte range (`is_byte_range: true`) or `0.0..=1.0` float range (`is_byte_range: false`).
pub fn rgba_channel_to_display(channel_01: f32, is_byte_range: bool) -> (f64, String) {
    let clamped = channel_01.clamp(0.0, 1.0);
    if is_byte_range {
        let byte = (clamped * 255.0).round().clamp(0.0, 255.0) as i32;
        (byte as f64, byte.to_string())
    } else {
        let val = ((clamped as f64) * 1000.0).round() / 1000.0;
        let formatted = super::scalar_input::format_scalar_value(val, true, 0, 3);
        (val, formatted)
    }
}

/// Converts a channel display value (`0..=255` byte or `0.0..=1.0` float) back to normalized `[0.0..=1.0]`.
pub fn display_to_rgba_channel(display_value: f64, is_byte_range: bool) -> f32 {
    if !display_value.is_finite() {
        return 0.0;
    }
    if is_byte_range {
        (display_value / 255.0).clamp(0.0, 1.0) as f32
    } else {
        display_value.clamp(0.0, 1.0) as f32
    }
}

// ============================================================================
// 1. PetalsColorSwatch — Interactive Color Swatch Button
// ============================================================================

/// Current RGBA value and display options stored on a [`PetalsColorSwatch`] button.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct PetalsColorSwatchState {
    pub rgba: [f32; 4],
    pub has_alpha: bool,
    pub show_hex: bool,
    pub has_driven_channel: bool,
}

impl Default for PetalsColorSwatchState {
    fn default() -> Self {
        Self {
            rgba: [1.0, 1.0, 1.0, 1.0],
            has_alpha: true,
            show_hex: false,
            has_driven_channel: false,
        }
    }
}

/// Properties for [`PetalsColorSwatch`].
#[derive(Clone, Copy, Debug)]
pub struct PetalsColorSwatchProps {
    /// RGBA color in `[0.0..=1.0; 4]`.
    pub rgba: [f32; 4],
    /// When `true`, displays translucent alpha over checkerboard + split opaque corner and `#RRGGBBAA` summary.
    pub has_alpha: bool,
    /// When `true`, renders an inline `#RRGGBB` / `#RRGGBBAA` label next to the swatch preview.
    pub show_hex: bool,
    /// Width of the color preview box in logical pixels (default `22.0`).
    pub swatch_width: f32,
    /// Height of the color preview box in logical pixels (default `22.0`).
    pub swatch_height: f32,
    /// Whether interaction is disabled.
    pub disabled: bool,
    /// When `true`, renders a subtle purple corner indicator dot showing at least one channel is driven by an expression.
    pub has_driven_channel: bool,
}

impl Default for PetalsColorSwatchProps {
    fn default() -> Self {
        Self {
            rgba: [1.0, 1.0, 1.0, 1.0],
            has_alpha: true,
            show_hex: false,
            swatch_width: 22.0,
            swatch_height: 22.0,
            disabled: false,
            has_driven_channel: false,
        }
    }
}

impl PetalsColorSwatchProps {
    /// Configures whether the purple expression-driver corner indicator dot is displayed.
    pub const fn with_driven_channel(mut self, has_driven_channel: bool) -> Self {
        self.has_driven_channel = has_driven_channel;
        self
    }
}

/// Interactive color swatch trigger button `SceneComponent`.
///
/// Emits [`bevy::ui_widgets::Activate`] when clicked or activated with Space/Enter.
#[derive(SceneComponent, Default, Clone, Reflect)]
#[scene(PetalsColorSwatchProps)]
#[reflect(Component, Default, Clone)]
pub struct PetalsColorSwatch;

#[derive(Component, Default, Clone, Copy)]
struct ColorSwatchHexText;

/// Marker placed on the subtle purple corner driver-indicator dot inside [`PetalsColorSwatch`].
#[derive(Component, Default, Clone, Copy, Debug)]
pub struct ColorSwatchDriverDot;

#[derive(Component, Clone, Copy, Debug)]
pub struct PetalsColorSwatchParts {
    pub root: Entity,
    pub feathers_swatch: Entity,
    pub driver_dot: Entity,
    pub hex_label: Entity,
}

impl PetalsColorSwatch {
    /// Builds the declarative `Scene` for [`PetalsColorSwatch`].
    pub fn scene(props: PetalsColorSwatchProps) -> impl Scene {
        let palette = PetalsPalette::default();
        let color = Color::srgba(props.rgba[0], props.rgba[1], props.rgba[2], props.rgba[3]);
        let opaque_pct: f32 = if props.has_alpha { 40.0 } else { 0.0 };
        let hex_display = visible(props.show_hex);
        let driver_dot_display = visible(props.has_driven_channel);
        let driver_dot_color = palette.driver_dot();
        let hex_text = format_color_hex(props.rgba, props.has_alpha && props.rgba[3] < 0.999);
        let outer_pad = if props.show_hex {
            UiRect {
                left: px(3.0),
                right: px(7.0),
                top: px(2.0),
                bottom: px(2.0),
            }
        } else {
            UiRect::all(px(2.0))
        };

        bsn! {
            Node {
                min_height: size::ROW_HEIGHT,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(6.0),
                padding: outer_pad,
                border: UiRect::all(px(1.0)),
                border_radius: BorderRadius::all(px(RADIUS)),
                flex_shrink: 0.0,
            }
            PetalsColorSwatch
            PetalsColorSwatchState {
                rgba: {props.rgba},
                has_alpha: {props.has_alpha},
                show_hex: {props.show_hex},
                has_driven_channel: {props.has_driven_channel},
            }
            Button
            Hovered
            TabIndex(0)
            FocusIndicator
            PetalsThemeManaged
            EntityCursor::System(SystemCursorIcon::Pointer)
            BackgroundColor({palette.field})
            BorderColor::all(palette.border_field_assigned)
            Children [
                Node {
                    width: px(props.swatch_width),
                    height: px(props.swatch_height),
                    border_radius: BorderRadius::all(px(3.0)),
                    overflow: Overflow::clip(),
                    flex_shrink: 0.0,
                }
                Pickable::IGNORE
                Children [
                    // Crisp 2x2 fallback checkerboard behind FeathersColorSwatch
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(0.0),
                        top: px(0.0),
                        right: px(0.0),
                        bottom: px(0.0),
                        display: Display::Grid,
                        grid_template_columns: vec![
                            RepeatedGridTrack::flex(2, 1.0),
                        ],
                        grid_template_rows: vec![
                            RepeatedGridTrack::flex(2, 1.0),
                        ],
                    }
                    Pickable::IGNORE
                    Children [
                        Node::default()
                        PetalsThemeLocked
                        BackgroundColor(CHECKER_LIGHT)
                        Pickable::IGNORE
                        --
                        Node::default()
                        PetalsThemeLocked
                        BackgroundColor(CHECKER_DARK)
                        Pickable::IGNORE
                        --
                        Node::default()
                        PetalsThemeLocked
                        BackgroundColor(CHECKER_DARK)
                        Pickable::IGNORE
                        --
                        Node::default()
                        PetalsThemeLocked
                        BackgroundColor(CHECKER_LIGHT)
                        Pickable::IGNORE
                    ]
                    --
                    @FeathersColorSwatch {
                        @opaque_color_percentage: opaque_pct,
                        @corners: RoundedCorners::All,
                        @border_radius: 3.0,
                    }
                    Node {
                        width: percent(100.0),
                        height: percent(100.0),
                        min_width: px(0.0),
                    }
                    ColorSwatchValue(color)
                    PetalsThemeLocked
                    Pickable::IGNORE
                    --
                    Node {
                        display: driver_dot_display,
                        position_type: PositionType::Absolute,
                        right: px(1.5),
                        top: px(1.5),
                        width: px(6.0),
                        height: px(6.0),
                        border: UiRect::all(px(1.0)),
                        border_radius: BorderRadius::MAX,
                    }
                    ColorSwatchDriverDot
                    PetalsThemeLocked
                    BackgroundColor(driver_dot_color)
                    BorderColor::all(Color::srgba(0.08, 0.06, 0.12, 0.88))
                    ZIndex(2)
                    Pickable::IGNORE
                ]
                --
                Node {
                    display: hex_display,
                }
                ColorSwatchHexText
                Text(hex_text)
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(SMALL_SIZE),
                    weight: FontWeight::NORMAL,
                }
                TextColor({palette.text_primary})
                PetalsThemeManaged
                Pickable::IGNORE
            ]
        }
    }
}

/// Imperatively spawns a [`PetalsColorSwatch`] button under `parent` (safe with or without `AssetServer`).
pub fn spawn_color_swatch(
    world: &mut World,
    parent: Entity,
    props: PetalsColorSwatchProps,
) -> PetalsColorSwatchParts {
    let palette = world
        .get_resource::<PetalsPalette>()
        .copied()
        .unwrap_or_default();
    let mono_font = widget_font(world, true, SMALL_SIZE);
    let outer_pad = if props.show_hex {
        UiRect {
            left: px(3.0),
            right: px(7.0),
            top: px(2.0),
            bottom: px(2.0),
        }
    } else {
        UiRect::all(px(2.0))
    };

    let root = world
        .spawn((
            ChildOf(parent),
            Node {
                min_height: px(24.0),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(6.0),
                padding: outer_pad,
                border: UiRect::all(px(1.0)),
                border_radius: BorderRadius::all(px(RADIUS)),
                flex_shrink: 0.0,
                ..default()
            },
            PetalsColorSwatch,
            PetalsColorSwatchState {
                rgba: props.rgba,
                has_alpha: props.has_alpha,
                show_hex: props.show_hex,
                has_driven_channel: props.has_driven_channel,
            },
            Button,
            Hovered::default(),
            TabIndex(0),
            FocusIndicator,
            PetalsThemeManaged,
            EntityCursor::System(if props.disabled {
                SystemCursorIcon::NotAllowed
            } else {
                SystemCursorIcon::Pointer
            }),
            BackgroundColor(palette.field),
            BorderColor::all(palette.border_field_assigned),
        ))
        .id();

    let preview_wrap = world
        .spawn((
            ChildOf(root),
            Node {
                width: px(props.swatch_width),
                height: px(props.swatch_height),
                border_radius: BorderRadius::all(px(3.0)),
                overflow: Overflow::clip(),
                flex_shrink: 0.0,
                ..default()
            },
            Pickable::IGNORE,
        ))
        .id();

    spawn_checkerboard_backdrop(world, preview_wrap);

    let color = Color::srgba(props.rgba[0], props.rgba[1], props.rgba[2], props.rgba[3]);
    let opaque_pct = if props.has_alpha { 40.0 } else { 0.0 };
    let feathers_swatch = spawn_feathers_color_swatch_child(world, preview_wrap, color, opaque_pct, 3.0);

    let driver_dot = world
        .spawn((
            ChildOf(preview_wrap),
            Node {
                display: visible(props.has_driven_channel),
                position_type: PositionType::Absolute,
                right: px(1.5),
                top: px(1.5),
                width: px(6.0),
                height: px(6.0),
                border: UiRect::all(px(1.0)),
                border_radius: BorderRadius::MAX,
                ..default()
            },
            ColorSwatchDriverDot,
            PetalsThemeLocked,
            BackgroundColor(palette.driver_dot()),
            BorderColor::all(Color::srgba(0.08, 0.06, 0.12, 0.88)),
            ZIndex(2),
            Pickable::IGNORE,
        ))
        .id();

    let hex_str = format_color_hex(props.rgba, props.has_alpha && props.rgba[3] < 0.999);
    let hex_label = world
        .spawn((
            ChildOf(root),
            Node {
                display: visible(props.show_hex),
                ..default()
            },
            ColorSwatchHexText,
            Text::new(hex_str),
            mono_font,
            TextColor(palette.text_primary),
            PetalsThemeManaged,
            Pickable::IGNORE,
        ))
        .id();

    let parts = PetalsColorSwatchParts {
        root,
        feathers_swatch,
        driver_dot,
        hex_label,
    };
    world.entity_mut(root).insert(parts);
    set_disabled(world, root, props.disabled);
    parts
}

/// Updates an existing [`PetalsColorSwatch`] in-place with new RGBA color and display settings
/// (preserving its current `has_driven_channel` indicator state).
pub fn sync_color_swatch(
    world: &mut World,
    swatch_root: Entity,
    rgba: [f32; 4],
    has_alpha: bool,
    show_hex: bool,
    disabled: bool,
) {
    let has_driven_channel = world
        .get::<PetalsColorSwatchState>(swatch_root)
        .is_some_and(|s| s.has_driven_channel);
    sync_color_swatch_with_driver(
        world,
        swatch_root,
        rgba,
        has_alpha,
        show_hex,
        has_driven_channel,
        disabled,
    );
}

/// Updates an existing [`PetalsColorSwatch`] in-place, including `has_driven_channel`.
pub fn sync_color_swatch_with_driver(
    world: &mut World,
    swatch_root: Entity,
    rgba: [f32; 4],
    has_alpha: bool,
    show_hex: bool,
    has_driven_channel: bool,
    disabled: bool,
) {
    let palette = world
        .get_resource::<PetalsPalette>()
        .copied()
        .unwrap_or_default();
    if let Some(mut state) = world.get_mut::<PetalsColorSwatchState>(swatch_root) {
        let next = PetalsColorSwatchState {
            rgba,
            has_alpha,
            show_hex,
            has_driven_channel,
        };
        if *state != next {
            *state = next;
        }
    }
    set_disabled(world, swatch_root, disabled);
    let color = Color::srgba(rgba[0], rgba[1], rgba[2], rgba[3]);
    if let Some(parts) = world.get::<PetalsColorSwatchParts>(swatch_root).copied() {
        apply_feathers_swatch_color(world, parts.feathers_swatch, color);
        if let Some(mut dot_node) = world.get_mut::<Node>(parts.driver_dot) {
            dot_node.display = visible(has_driven_channel);
        }
        if let Some(mut dot_bg) = world.get_mut::<BackgroundColor>(parts.driver_dot) {
            dot_bg.0 = palette.driver_dot();
        }
        if let Some(mut node) = world.get_mut::<Node>(parts.hex_label) {
            node.display = visible(show_hex);
        }
        if let Some(mut text) = world.get_mut::<Text>(parts.hex_label) {
            text.0 = format_color_hex(rgba, has_alpha && rgba[3] < 0.999);
        }
    }
}

/// Toggles the subtle purple corner driver-indicator dot on an existing [`PetalsColorSwatch`].
pub fn set_color_swatch_driven_channel(
    world: &mut World,
    swatch_root: Entity,
    has_driven_channel: bool,
) {
    let palette = world
        .get_resource::<PetalsPalette>()
        .copied()
        .unwrap_or_default();
    if let Some(mut state) = world.get_mut::<PetalsColorSwatchState>(swatch_root) {
        state.has_driven_channel = has_driven_channel;
    }
    if let Some(parts) = world.get::<PetalsColorSwatchParts>(swatch_root).copied() {
        if let Some(mut dot_node) = world.get_mut::<Node>(parts.driver_dot) {
            dot_node.display = visible(has_driven_channel);
        }
        if let Some(mut dot_bg) = world.get_mut::<BackgroundColor>(parts.driver_dot) {
            dot_bg.0 = palette.driver_dot();
        }
    }
}

fn spawn_checkerboard_backdrop(world: &mut World, parent: Entity) -> Entity {
    let grid = world
        .spawn((
            ChildOf(parent),
            Node {
                position_type: PositionType::Absolute,
                left: px(0.0),
                top: px(0.0),
                right: px(0.0),
                bottom: px(0.0),
                display: Display::Grid,
                grid_template_columns: vec![RepeatedGridTrack::flex(4, 1.0)],
                grid_template_rows: vec![RepeatedGridTrack::flex(2, 1.0)],
                ..default()
            },
            Pickable::IGNORE,
        ))
        .id();
    for row in 0..2 {
        for col in 0..4 {
            let fill = if (row + col) % 2 == 0 {
                CHECKER_LIGHT
            } else {
                CHECKER_DARK
            };
            world.spawn((
                ChildOf(grid),
                Node::default(),
                PetalsThemeLocked,
                BackgroundColor(fill),
                Pickable::IGNORE,
            ));
        }
    }
    grid
}

fn can_spawn_bsn_scene(world: &World) -> bool {
    world.contains_resource::<AssetServer>()
        && world.contains_resource::<Assets<bevy::scene::ScenePatch>>()
}

fn spawn_feathers_color_swatch_child(
    world: &mut World,
    parent: Entity,
    color: Color,
    opaque_pct: f32,
    radius: f32,
) -> Entity {
    let swatch = if can_spawn_bsn_scene(world) {
        world
            .spawn_scene(bsn! {
                @FeathersColorSwatch {
                    @opaque_color_percentage: opaque_pct,
                    @corners: RoundedCorners::All,
                    @border_radius: radius,
                }
            })
            .expect("spawn FeathersColorSwatch")
            .id()
    } else {
        let s = world
            .spawn((
                Node {
                    border_radius: BorderRadius::all(px(radius)),
                    ..default()
                },
                FeathersColorSwatch,
                ColorSwatchValue(color),
            ))
            .id();
        world.spawn((
            ChildOf(s),
            Node {
                position_type: PositionType::Absolute,
                left: px(0.0),
                top: px(0.0),
                right: px(0.0),
                bottom: px(0.0),
                border_radius: BorderRadius::all(px(radius)),
                ..default()
            },
            ColorSwatchFg,
            BackgroundColor(color),
            PetalsThemeLocked,
            Pickable::IGNORE,
        ));
        if opaque_pct > 0.0 {
            world.spawn((
                ChildOf(s),
                Node {
                    position_type: PositionType::Absolute,
                    left: percent(100.0 - opaque_pct.clamp(0.0, 100.0)),
                    top: px(0.0),
                    right: px(0.0),
                    bottom: px(0.0),
                    ..default()
                },
                ColorSwatchFg,
                BackgroundColor(color.with_alpha(1.0)),
                PetalsThemeLocked,
                Pickable::IGNORE,
                ZIndex(1),
            ));
        }
        s
    };
    world.entity_mut(swatch).insert((
        ChildOf(parent),
        PetalsThemeLocked,
        Pickable::IGNORE,
        ColorSwatchValue(color),
    ));
    if let Some(mut node) = world.get_mut::<Node>(swatch) {
        node.width = percent(100.0);
        node.height = percent(100.0);
        node.min_width = px(0.0);
    }
    apply_feathers_swatch_color(world, swatch, color);
    swatch
}

fn spawn_feathers_color_slider_child(
    world: &mut World,
    parent: Entity,
    channel: ColorChannel,
    value: f32,
    base_color: Color,
) -> Entity {
    let slider = if can_spawn_bsn_scene(world) {
        world
            .spawn_scene(bsn! {
                @FeathersColorSlider {
                    @value: value,
                    @channel: channel,
                }
            })
            .expect("spawn FeathersColorSlider")
            .id()
    } else {
        use bevy::feathers::controls::ColorSlider;
        use bevy::ui_widgets::{Slider, SliderOrientation, SliderThumb, TrackClick};
        let s = world
            .spawn((
                Node {
                    display: Display::Grid,
                    height: px(16.0),
                    flex_grow: 1.0,
                    ..default()
                },
                Slider {
                    track_click: TrackClick::Snap,
                    orientation: SliderOrientation::Horizontal,
                },
                ColorSlider { channel },
                SliderValue(value),
                channel.range(),
                TabIndex(0),
                EntityCursor::System(SystemCursorIcon::Pointer),
            ))
            .id();
        world.spawn((
            ChildOf(s),
            Node {
                width: px(14.0),
                height: px(14.0),
                ..default()
            },
            SliderThumb,
        ));
        s
    };
    world
        .entity_mut(slider)
        .insert((ChildOf(parent), SliderBaseColor(base_color)));
    slider
}

fn apply_feathers_swatch_color(world: &mut World, swatch: Entity, color: Color) {
    world.entity_mut(swatch).insert(ColorSwatchValue(color));
    let children = world
        .get::<Children>(swatch)
        .map(|c| c.to_vec())
        .unwrap_or_default();
    if let Some(&first) = children.first() {
        world
            .entity_mut(first)
            .insert((BackgroundColor(color), PetalsThemeLocked, Pickable::IGNORE));
    }
    if let Some(&second) = children.get(1) {
        world.entity_mut(second).insert((
            BackgroundColor(color.with_alpha(1.0)),
            PetalsThemeLocked,
            Pickable::IGNORE,
        ));
    }
}

// ============================================================================
// 2. PetalsSvColorPlane — 2D HSV Saturation-Value Plane (ValueChange<Vec2>)
// ============================================================================

/// 2D HSV Saturation-Value picker plane emitting [`ValueChange<Vec2>`] (`x = saturation 0..=1`,
/// `y = value 0..=1`).
#[derive(Component, Default, Clone, Copy, Debug, Reflect)]
#[reflect(Component, Default, Clone)]
pub struct PetalsSvColorPlane;

/// Current `(saturation, value)` thumb coordinates and `hue` (`0..=360°`) for [`PetalsSvColorPlane`].
#[derive(Component, Clone, Copy, Debug, PartialEq, Reflect)]
#[reflect(Component, Default, Clone)]
pub struct SvColorPlaneValue {
    pub saturation: f32,
    pub value: f32,
    pub hue: f32,
}

impl Default for SvColorPlaneValue {
    fn default() -> Self {
        Self {
            saturation: 1.0,
            value: 1.0,
            hue: 0.0,
        }
    }
}

#[derive(Component, Default, Clone, Copy)]
struct SvPlaneDragState {
    pressed: bool,
    dragging: bool,
}

#[derive(Component, Default, Clone, Copy)]
struct SvPlaneInner;

#[derive(Component, Default, Clone, Copy)]
struct SvPlaneThumb;

fn sv_fallback_gradient(hue_deg: f32) -> BackgroundGradient {
    let pure_rgb = hsva_to_rgba([hue_deg, 1.0, 1.0, 1.0]);
    let pure_hue = Color::srgb(pure_rgb[0], pure_rgb[1], pure_rgb[2]);
    // Note: in Bevy's BackgroundGradient, later gradients in the Vec draw behind or over earlier ones;
    // placing dark vertical value ramp + white-to-hue horizontal ramp provides an immediate visual
    // preview even in headless/no-shader worlds while SvColorPlaneMaterial renders GPU-exact HSV.
    BackgroundGradient(vec![
        Gradient::Linear(LinearGradient {
            angle: LinearGradient::TO_BOTTOM,
            stops: vec![
                ColorStop::new(Color::srgba(0.0, 0.0, 0.0, 0.0), percent(0.0)),
                ColorStop::new(Color::srgba(0.0, 0.0, 0.0, 1.0), percent(100.0)),
            ],
            color_space: InterpolationColorSpace::Srgba,
        }),
        Gradient::Linear(LinearGradient {
            angle: LinearGradient::TO_RIGHT,
            stops: vec![
                ColorStop::new(Color::WHITE, percent(0.0)),
                ColorStop::new(pure_hue, percent(100.0)),
            ],
            color_space: InterpolationColorSpace::Srgba,
        }),
    ])
}

fn spawn_sv_color_plane(world: &mut World, parent: Entity, hsva: [f32; 4]) -> Entity {
    let palette = world
        .get_resource::<PetalsPalette>()
        .copied()
        .unwrap_or_default();

    let plane = world
        .spawn((
            ChildOf(parent),
            Node {
                width: percent(100.0),
                height: px(SV_PLANE_HEIGHT),
                padding: UiRect::all(px(3.0)),
                border: UiRect::all(px(1.0)),
                border_radius: BorderRadius::all(px(RADIUS)),
                display: Display::Flex,
                ..default()
            },
            PetalsSvColorPlane,
            SvColorPlaneValue {
                saturation: hsva[1],
                value: hsva[2],
                hue: hsva[0],
            },
            SvPlaneDragState::default(),
            PetalsThemeManaged,
            BackgroundColor(palette.card),
            BorderColor::all(palette.border_workbench),
            EntityCursor::System(SystemCursorIcon::Crosshair),
        ))
        .id();

    let mut inner_cmd = world.spawn((
        ChildOf(plane),
        Node {
            flex_grow: 1.0,
            align_self: AlignSelf::Stretch,
            border_radius: BorderRadius::all(px(3.0)),
            overflow: Overflow::clip(),
            ..default()
        },
        SvPlaneInner,
        PetalsThemeLocked,
        sv_fallback_gradient(hsva[0]),
        EntityCursor::System(SystemCursorIcon::Crosshair),
    ));
    inner_cmd
        .observe(on_sv_plane_press)
        .observe(on_sv_plane_release)
        .observe(on_sv_plane_drag_start)
        .observe(on_sv_plane_drag)
        .observe(on_sv_plane_drag_end)
        .observe(on_sv_plane_drag_cancel);
    let inner = inner_cmd.id();

    if let Some(mut mats) = world.get_resource_mut::<Assets<SvColorPlaneMaterial>>() {
        let handle = mats.add(SvColorPlaneMaterial {
            params: Vec4::new((hsva[0] / 360.0).rem_euclid(1.0), 0.0, 0.0, 0.0),
        });
        world.entity_mut(inner).insert(MaterialNode(handle));
    }

    world.spawn((
        ChildOf(inner),
        Node {
            position_type: PositionType::Absolute,
            left: percent((hsva[1] * 100.0).clamp(0.0, 100.0)),
            top: percent(((1.0 - hsva[2]) * 100.0).clamp(0.0, 100.0)),
            width: px(SV_PLANE_THUMB_SIZE),
            height: px(SV_PLANE_THUMB_SIZE),
            border: UiRect::all(px(2.0)),
            border_radius: BorderRadius::MAX,
            ..default()
        },
        SvPlaneThumb,
        PetalsThemeLocked,
        BorderColor::all(Color::WHITE),
        Outline {
            width: px(1.0),
            offset: px(0.0),
            color: Color::BLACK,
        },
        Pickable::IGNORE,
        UiTransform::from_translation(Val2::percent(-50.0, -50.0)),
    ));

    plane
}

fn compute_sv_from_pointer(
    node: &ComputedNode,
    node_target: &ComputedUiRenderTargetInfo,
    transform: &UiGlobalTransform,
    pointer_position: Vec2,
    ui_scale: f32,
) -> Option<Vec2> {
    let scale = ui_scale.max(0.01);
    let pos = node.normalize_point(
        *transform,
        pointer_position * node_target.scale_factor() / scale,
    )?;
    let uv = (pos + Vec2::splat(0.5)).clamp(Vec2::ZERO, Vec2::ONE);
    Some(Vec2::new(uv.x, 1.0 - uv.y))
}

fn on_sv_plane_press(
    mut press: On<PointerPress>,
    q_inner: Query<
        (
            &ComputedNode,
            &ComputedUiRenderTargetInfo,
            &UiGlobalTransform,
            &ChildOf,
        ),
        With<SvPlaneInner>,
    >,
    mut q_plane: Query<(&mut SvPlaneDragState, Has<InteractionDisabled>), With<PetalsSvColorPlane>>,
    ui_scale: Option<Res<UiScale>>,
    mut commands: Commands,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok((node, target, transform, &ChildOf(plane))) = q_inner.get(press.entity) else {
        return;
    };
    let Ok((mut state, disabled)) = q_plane.get_mut(plane) else {
        return;
    };
    press.propagate(false);
    if disabled {
        return;
    }
    state.pressed = true;
    state.dragging = false;
    let scale = ui_scale.map(|s| s.0).unwrap_or(1.0);
    if let Some(sv) = compute_sv_from_pointer(node, target, transform, press.pointer.position, scale)
    {
        commands.trigger(ValueChange {
            source: plane,
            value: sv,
            is_final: false,
        });
    }
}

fn on_sv_plane_drag_start(
    mut drag_start: On<PointerDragStart>,
    q_inner: Query<&ChildOf, With<SvPlaneInner>>,
    mut q_plane: Query<(&mut SvPlaneDragState, Has<InteractionDisabled>), With<PetalsSvColorPlane>>,
) {
    let Ok(&ChildOf(plane)) = q_inner.get(drag_start.entity) else {
        return;
    };
    let Ok((mut state, disabled)) = q_plane.get_mut(plane) else {
        return;
    };
    drag_start.propagate(false);
    if !disabled {
        state.dragging = true;
    }
}

fn on_sv_plane_drag(
    mut drag: On<PointerDrag>,
    q_inner: Query<
        (
            &ComputedNode,
            &ComputedUiRenderTargetInfo,
            &UiGlobalTransform,
            &ChildOf,
        ),
        With<SvPlaneInner>,
    >,
    q_plane: Query<(&SvPlaneDragState, Has<InteractionDisabled>), With<PetalsSvColorPlane>>,
    ui_scale: Option<Res<UiScale>>,
    mut commands: Commands,
) {
    let Ok((node, target, transform, &ChildOf(plane))) = q_inner.get(drag.entity) else {
        return;
    };
    let Ok((state, disabled)) = q_plane.get(plane) else {
        return;
    };
    drag.propagate(false);
    if disabled || !state.dragging {
        return;
    }
    let scale = ui_scale.map(|s| s.0).unwrap_or(1.0);
    if let Some(sv) = compute_sv_from_pointer(node, target, transform, drag.pointer.position, scale)
    {
        commands.trigger(ValueChange {
            source: plane,
            value: sv,
            is_final: false,
        });
    }
}

fn on_sv_plane_drag_end(
    mut drag_end: On<PointerDragEnd>,
    q_inner: Query<
        (
            &ComputedNode,
            &ComputedUiRenderTargetInfo,
            &UiGlobalTransform,
            &ChildOf,
        ),
        With<SvPlaneInner>,
    >,
    mut q_plane: Query<
        (&mut SvPlaneDragState, &SvColorPlaneValue, Has<InteractionDisabled>),
        With<PetalsSvColorPlane>,
    >,
    ui_scale: Option<Res<UiScale>>,
    mut commands: Commands,
) {
    let Ok((node, target, transform, &ChildOf(plane))) = q_inner.get(drag_end.entity) else {
        return;
    };
    let Ok((mut state, cur_val, disabled)) = q_plane.get_mut(plane) else {
        return;
    };
    drag_end.propagate(false);
    if state.dragging && !disabled {
        let scale = ui_scale.map(|s| s.0).unwrap_or(1.0);
        let sv = compute_sv_from_pointer(node, target, transform, drag_end.pointer.position, scale)
            .unwrap_or(Vec2::new(cur_val.saturation, cur_val.value));
        state.dragging = false;
        state.pressed = false;
        commands.trigger(ValueChange {
            source: plane,
            value: sv,
            is_final: true,
        });
    } else {
        state.dragging = false;
        state.pressed = false;
    }
}

fn on_sv_plane_release(
    mut release: On<PointerRelease>,
    q_inner: Query<
        (
            &ComputedNode,
            &ComputedUiRenderTargetInfo,
            &UiGlobalTransform,
            &ChildOf,
        ),
        With<SvPlaneInner>,
    >,
    mut q_plane: Query<
        (&mut SvPlaneDragState, &SvColorPlaneValue, Has<InteractionDisabled>),
        With<PetalsSvColorPlane>,
    >,
    ui_scale: Option<Res<UiScale>>,
    mut commands: Commands,
) {
    if release.button != PointerButton::Primary {
        return;
    }
    let Ok((node, target, transform, &ChildOf(plane))) = q_inner.get(release.entity) else {
        return;
    };
    let Ok((mut state, cur_val, disabled)) = q_plane.get_mut(plane) else {
        return;
    };
    release.propagate(false);
    if state.pressed && !state.dragging && !disabled {
        let scale = ui_scale.map(|s| s.0).unwrap_or(1.0);
        let sv = compute_sv_from_pointer(node, target, transform, release.pointer.position, scale)
            .unwrap_or(Vec2::new(cur_val.saturation, cur_val.value));
        state.pressed = false;
        commands.trigger(ValueChange {
            source: plane,
            value: sv,
            is_final: true,
        });
    }
    state.pressed = false;
}

#[derive(EntityEvent, Clone, Copy, Debug)]
struct SvPlaneDragCancelled {
    #[event_target]
    entity: Entity,
}

fn on_sv_plane_drag_cancel(
    mut cancel: On<PointerCancel>,
    q_inner: Query<&ChildOf, With<SvPlaneInner>>,
    mut q_plane: Query<&mut SvPlaneDragState, With<PetalsSvColorPlane>>,
    mut commands: Commands,
) {
    cancel.propagate(false);
    if let Ok(&ChildOf(plane)) = q_inner.get(cancel.entity)
        && let Ok(mut state) = q_plane.get_mut(plane)
    {
        let was_active = state.pressed || state.dragging;
        state.pressed = false;
        state.dragging = false;
        if was_active {
            commands.trigger(SvPlaneDragCancelled { entity: plane });
        }
    }
}

fn update_sv_plane_visuals(
    q_planes: Query<(&SvColorPlaneValue, &Children), Changed<SvColorPlaneValue>>,
    q_children: Query<&Children>,
    mut q_inner: Query<(
        &mut BackgroundGradient,
        Option<&MaterialNode<SvColorPlaneMaterial>>,
    ), With<SvPlaneInner>>,
    mut q_thumb: Query<&mut Node, With<SvPlaneThumb>>,
    mut materials: Option<ResMut<Assets<SvColorPlaneMaterial>>>,
    mut commands: Commands,
) {
    for (val, children) in &q_planes {
        let Some(&inner_ent) = children.first() else {
            continue;
        };
        if let Ok((mut grad, mat_node)) = q_inner.get_mut(inner_ent) {
            *grad = sv_fallback_gradient(val.hue);
            let hue_turns = (val.hue / 360.0).rem_euclid(1.0);
            if let Some(ref mut mats) = materials {
                if let Some(existing) = mat_node {
                    if let Some(mut mat) = mats.get_mut(existing.id()) {
                        mat.params.x = hue_turns;
                    }
                } else {
                    let handle = mats.add(SvColorPlaneMaterial {
                        params: Vec4::new(hue_turns, 0.0, 0.0, 0.0),
                    });
                    commands.entity(inner_ent).insert(MaterialNode(handle));
                }
            }
        }
        if let Ok(inner_children) = q_children.get(inner_ent)
            && let Some(&thumb_ent) = inner_children.first()
            && let Ok(mut thumb_node) = q_thumb.get_mut(thumb_ent)
        {
            thumb_node.left = percent((val.saturation * 100.0).clamp(0.0, 100.0));
            thumb_node.top = percent(((1.0 - val.value) * 100.0).clamp(0.0, 100.0));
        }
    }
}

// ============================================================================
// 3. PetalsColorPanel — Full Color Panel Widget & Anchored Popover
// ============================================================================

/// Emitted on a [`PetalsColorPanel`] root entity during live scrubbing (`committed: false`)
/// and on atomic commit (`committed: true` on pointer release, hex/scalar commit, preset click,
/// or `"Before"` revert).
///
/// `changed_mask` encodes which RGBA channels (`0b0001` R, `0b0010` G, `0b0100` B, `0b1000` A)
/// were actually modified and unlocked. Locked driver channels (`locked_channels[i].is_some()`)
/// NEVER have bit `i` set in `changed_mask`.
#[derive(EntityEvent, Clone, Copy, Debug, PartialEq)]
pub struct ColorPanelChange {
    #[event_target]
    pub entity: Entity,
    pub rgba: [f32; 4],
    pub changed_mask: u8,
    pub committed: bool,
}

impl Default for ColorPanelChange {
    fn default() -> Self {
        Self {
            entity: Entity::PLACEHOLDER,
            rgba: [1.0, 1.0, 1.0, 1.0],
            changed_mask: COLOR_CHANNEL_MASK_ALL,
            committed: false,
        }
    }
}

/// Emitted on a [`PetalsColorPanel`] root entity when an active SV-plane drag, Hue/Alpha slider
/// drag, or R/G/B/(A) channel edit is cancelled (via `PointerCancel`, `Escape`, or
/// [`ScalarEditCancelled`]), after restoring the pre-interaction `(rgba, hsva)` state and all
/// child controls.
#[derive(EntityEvent, Clone, Copy, Debug, PartialEq)]
pub struct ColorPanelCancelled {
    #[event_target]
    pub entity: Entity,
    pub restored_rgba: [f32; 4],
}

/// Marker component placed on read-only purple Blender-Driver pill badges (`fx: <expr_label>`)
/// that replace locked channels inside a [`PetalsColorPanel`].
#[derive(Component, Clone, Debug, PartialEq, Eq)]
pub struct ColorChannelDriverBadge {
    pub channel: usize,
    pub expression: String,
}

/// Per-channel expression lock labels attached to a [`PetalsColorPanel`] root entity.
#[derive(Component, Clone, Debug, Default, PartialEq, Eq)]
pub struct PetalsColorPanelLocks {
    pub locked_channels: [Option<String>; 4],
}

/// Properties for [`PetalsColorPanel`].
#[derive(Clone, Debug, PartialEq)]
pub struct PetalsColorPanelProps {
    /// Initial RGBA color in normalized `[0.0..=1.0; 4]`.
    pub rgba: [f32; 4],
    /// Whether alpha editing (Alpha [`FeathersColorSlider`], `#RRGGBBAA`, `A` channel, and
    /// transparent preset) is shown.
    pub has_alpha: bool,
    /// When `true`, R/G/B/(A) [`PetalsScalarInput`] channels edit integers `0..=255`;
    /// when `false`, they edit normalized floats `0.0..=1.0`.
    pub is_byte_range: bool,
    /// Optional expression driver lock labels per RGBA channel (e.g.
    /// `[None, None, None, Some("fadeAlpha".into())]`). Locked channels render as read-only
    /// purple `fx: <expr>` pills and are strictly excluded from [`ColorPanelChange::changed_mask`].
    pub locked_channels: [Option<String>; 4],
}

impl Default for PetalsColorPanelProps {
    fn default() -> Self {
        Self {
            rgba: [1.0, 1.0, 1.0, 1.0],
            has_alpha: true,
            is_byte_range: true,
            locked_channels: [None, None, None, None],
        }
    }
}

impl PetalsColorPanelProps {
    /// Configures per-channel driver locks (`[R, G, B, A]`).
    pub fn with_locked_channels(mut self, locked_channels: [Option<String>; 4]) -> Self {
        self.locked_channels = locked_channels;
        self
    }

    /// Locks a single RGBA channel `idx` (`0..4`) to a read-only driver expression label.
    pub fn with_locked_channel(mut self, idx: usize, expr_label: impl Into<String>) -> Self {
        if idx < 4 {
            self.locked_channels[idx] = Some(expr_label.into());
        }
        self
    }
}

/// Live state stored on a [`PetalsColorPanel`] root entity.
#[derive(Component, Clone, Copy, Debug)]
pub struct PetalsColorPanelState {
    pub initial_rgba: [f32; 4],
    pub rgba: [f32; 4],
    pub hsva: [f32; 4],
    pub has_alpha: bool,
    pub is_byte_range: bool,
    /// Bitmask of locked channels (`bit i == 1` when `locked_channels[i].is_some()`).
    pub locked_mask: u8,
    pub pending_slider_commit: bool,
    pub(crate) pending_slider_mask: u8,
    /// `true` only when the user actually modified the Hex text input since its last seed/commit (§7.4).
    pub hex_dirty: bool,
    /// Pre-interaction `(rgba, hsva)` baseline captured when starting an SV-plane drag, slider drag,
    /// or R/G/B/(A) channel edit so `PointerCancel`, `Escape`, and `ScalarEditCancelled` restore
    /// full float & hue precision (§7.5).
    pub active_interaction_baseline: Option<([f32; 4], [f32; 4])>,
    pub(crate) hex_key_handled_this_frame: Option<KeyCode>,
}

impl PetalsColorPanelState {
    fn new(props: &PetalsColorPanelProps) -> Self {
        let mut rgba = [
            props.rgba[0].clamp(0.0, 1.0),
            props.rgba[1].clamp(0.0, 1.0),
            props.rgba[2].clamp(0.0, 1.0),
            if props.has_alpha {
                props.rgba[3].clamp(0.0, 1.0)
            } else {
                1.0
            },
        ];
        if !props.has_alpha {
            rgba[3] = 1.0;
        }
        let mut locked_mask = 0u8;
        for (i, lock) in props.locked_channels.iter().enumerate() {
            if lock.is_some() {
                locked_mask |= 1 << i;
            }
        }
        let hsva = rgba_to_hsva(rgba);
        Self {
            initial_rgba: rgba,
            rgba,
            hsva,
            has_alpha: props.has_alpha,
            is_byte_range: props.is_byte_range,
            locked_mask,
            pending_slider_commit: false,
            pending_slider_mask: 0,
            hex_dirty: false,
            active_interaction_baseline: None,
            hex_key_handled_this_frame: None,
        }
    }

    /// Returns `true` when channel `idx` (`0..4`) is locked by an expression driver.
    #[inline]
    pub const fn is_channel_locked(&self, idx: usize) -> bool {
        idx < 4 && (self.locked_mask & (1 << idx)) != 0
    }

    /// Returns the bitmask of channels enabled on this panel and not locked by a driver.
    #[inline]
    pub const fn writable_mask(&self) -> u8 {
        let enabled = if self.has_alpha {
            COLOR_CHANNEL_MASK_ALL
        } else {
            COLOR_CHANNEL_MASK_RGB
        };
        enabled & !self.locked_mask
    }

    /// Intersects `attempted_mask` with [`Self::writable_mask`] so locked channels are never set.
    #[inline]
    pub const fn effective_changed_mask(&self, attempted_mask: u8) -> u8 {
        attempted_mask & self.writable_mask()
    }

    fn capture_baseline_if_needed(&mut self) {
        if self.active_interaction_baseline.is_none() {
            self.active_interaction_baseline = Some((self.rgba, self.hsva));
        }
    }

    /// Updates `rgba` on unlocked channels matched by `mask` and synchronizes `hsva` while
    /// preserving indeterminate Hue/Saturation across gray, white, and black values.
    fn apply_rgba_masked(&mut self, candidate_rgba: [f32; 4], mask: u8) {
        let eff = self.effective_changed_mask(mask);
        let mut next_rgba = self.rgba;
        for i in 0..3 {
            if (eff & (1 << i)) != 0 {
                next_rgba[i] = candidate_rgba[i].clamp(0.0, 1.0);
            }
        }
        if !self.has_alpha {
            next_rgba[3] = 1.0;
        } else if (eff & COLOR_CHANNEL_MASK_A) != 0 {
            next_rgba[3] = candidate_rgba[3].clamp(0.0, 1.0);
        }
        self.rgba = next_rgba;

        let next_hsva = rgba_to_hsva(next_rgba);
        let max_c = next_rgba[0].max(next_rgba[1]).max(next_rgba[2]);
        let min_c = next_rgba[0].min(next_rgba[1]).min(next_rgba[2]);
        let chroma = max_c - min_c;

        if chroma > 1e-5 {
            self.hsva[0] = next_hsva[0];
        }
        if max_c > 1e-5 {
            self.hsva[1] = next_hsva[1];
        }
        self.hsva[2] = next_hsva[2];
        self.hsva[3] = next_rgba[3];
    }

    /// Updates `rgba` from an external sync value on unlocked channels and synchronizes `hsva`.
    fn apply_rgba(&mut self, next_rgba: [f32; 4]) {
        self.apply_rgba_masked(next_rgba, COLOR_CHANNEL_MASK_ALL);
    }
}

/// Entity handles for all sub-controls inside a spawned [`PetalsColorPanel`].
#[derive(Component, Clone, Copy, Debug)]
pub struct PetalsColorPanelParts {
    pub root: Entity,
    pub sv_plane: Entity,
    pub hue_slider: Entity,
    pub alpha_row: Entity,
    pub alpha_slider: Entity,
    pub before_button: Entity,
    pub before_swatch: Entity,
    pub current_swatch: Entity,
    pub hex_frame: Entity,
    pub hex_input: Entity,
    pub channel_inputs: [Entity; 4],
    pub presets_row: Entity,
}

/// Returned by [`spawn_color_panel_popover`], bundling the [`Overlay`] in [`OverlayStack`] and
/// the mounted [`PetalsColorPanel`] inside `overlay.panel`.
#[derive(Component, Clone, Copy, Debug)]
pub struct ColorPanelPopover {
    pub overlay: Overlay,
    pub color_panel: Entity,
    pub parts: PetalsColorPanelParts,
}

/// Declarative `SceneComponent` marker for [`PetalsColorPanel`].
#[derive(SceneComponent, Default, Clone, Reflect)]
#[scene(PetalsColorPanelProps)]
#[reflect(Component, Default, Clone)]
pub struct PetalsColorPanel;

#[derive(Component, Clone, Default)]
struct PendingColorPanelInit(PetalsColorPanelProps);

#[derive(Component, Clone, Copy)]
struct ColorPanelChannelIndex(usize);

#[derive(Component, Clone, Copy)]
struct ColorPanelPresetSwatch([f32; 4]);

#[derive(Component, Default, Clone, Copy)]
struct ColorPanelBeforeRevert;

#[derive(Component, Default, Clone, Copy)]
struct ColorPanelHexInput;

#[derive(Component, Default, Clone, Copy)]
struct ColorPanelHexFrame {
    invalid: bool,
}

impl PetalsColorPanel {
    /// Builds the declarative `Scene` for [`PetalsColorPanel`].
    pub fn scene(props: PetalsColorPanelProps) -> impl Scene {
        bsn! {
            Node {
                width: px(COLOR_PANEL_WIDTH),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(GAP),
                padding: UiRect::all(px(PADDING)),
            }
            PetalsColorPanel
            PendingColorPanelInit(props)
            PetalsThemeManaged
        }
    }
}

/// Computes the recommended logical popover size for [`PetalsColorPanelProps`].
pub const fn color_panel_popover_size(has_alpha: bool) -> Vec2 {
    Vec2::new(
        COLOR_PANEL_WIDTH,
        if has_alpha {
            COLOR_PANEL_HEIGHT_RGBA
        } else {
            COLOR_PANEL_HEIGHT_RGB
        },
    )
}

/// Spawns an anchored, `Escape`- and outside-click-dismissible Color Panel Popover registered in
/// [`crate::OverlayStack`].
///
/// Observe [`ColorPanelChange`] on `returned.color_panel` to receive live previews (`committed: false`)
/// and atomic commits (`committed: true`).
pub fn spawn_color_panel_popover(
    world: &mut World,
    anchor: Entity,
    props: PetalsColorPanelProps,
) -> ColorPanelPopover {
    let size = color_panel_popover_size(props.has_alpha);
    let overlay = spawn_anchored_popover(world, anchor, size, PopoverPlacement::BottomStart, 4.0);
    if let Some(mut panel_node) = world.get_mut::<Node>(overlay.panel) {
        panel_node.padding = UiRect::ZERO;
        panel_node.height = Val::Auto;
        panel_node.min_height = px(size.y);
    }
    let parts = spawn_color_panel(world, overlay.panel, props);
    if let Some(mut root_node) = world.get_mut::<Node>(parts.root) {
        root_node.width = percent(100.0);
    }
    let palette = world
        .get_resource::<PetalsPalette>()
        .copied()
        .unwrap_or_default();
    paint_widget_styles(world, overlay.root, &palette);

    let handle = ColorPanelPopover {
        overlay,
        color_panel: parts.root,
        parts,
    };
    world.entity_mut(overlay.root).insert(handle);
    handle
}

/// Imperatively mounts a [`PetalsColorPanel`] under `parent` and returns all internal handles.
pub fn spawn_color_panel(
    world: &mut World,
    parent: Entity,
    props: PetalsColorPanelProps,
) -> PetalsColorPanelParts {
    let palette = world
        .get_resource::<PetalsPalette>()
        .copied()
        .unwrap_or_default();
    let state = PetalsColorPanelState::new(&props);
    let locks = PetalsColorPanelLocks {
        locked_channels: props.locked_channels,
    };

    let root = world
        .spawn((
            ChildOf(parent),
            Node {
                width: px(COLOR_PANEL_WIDTH),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(GAP),
                padding: UiRect::all(px(PADDING)),
                ..default()
            },
            PetalsColorPanel,
            state,
            locks.clone(),
            PetalsThemeManaged,
        ))
        .id();

    populate_color_panel_children(world, root, state, &locks.locked_channels, &palette)
}

fn populate_color_panel_children(
    world: &mut World,
    root: Entity,
    state: PetalsColorPanelState,
    locked_channels: &[Option<String>; 4],
    palette: &PetalsPalette,
) -> PetalsColorPanelParts {
    // 1. 2D Saturation-Value Plane
    let sv_plane = spawn_sv_color_plane(world, root, state.hsva);
    world
        .entity_mut(sv_plane)
        .observe(on_panel_sv_plane_change)
        .observe(on_panel_sv_plane_cancelled);

    // 2. Hue ColorSlider (0..360°)
    let hue_row = world
        .spawn((
            ChildOf(root),
            Node {
                width: percent(100.0),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(GAP),
                ..default()
            },
        ))
        .id();
    spawn_panel_mini_label(world, hue_row, "H", palette);

    let base_srgba = Color::srgba(state.rgba[0], state.rgba[1], state.rgba[2], state.rgba[3]);
    let hue_slider = spawn_feathers_color_slider_child(
        world,
        hue_row,
        ColorChannel::HslHue,
        state.hsva[0],
        base_srgba,
    );
    world
        .entity_mut(hue_slider)
        .observe(on_panel_hue_slider_change)
        .observe(on_panel_slider_pointer_release)
        .observe(on_panel_slider_pointer_cancel);

    // 3. Optional Alpha ColorSlider (0.0..1.0) — replaced by purple Blender-Driver pill when channel 3 is locked!
    let alpha_row = world
        .spawn((
            ChildOf(root),
            Node {
                width: percent(100.0),
                display: visible(state.has_alpha),
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(GAP),
                ..default()
            },
        ))
        .id();
    spawn_panel_mini_label(world, alpha_row, "A", palette);

    let alpha_slider = if let Some(ref expr_label) = locked_channels[3] {
        spawn_driver_channel_pill(world, alpha_row, 3, expr_label, palette)
    } else {
        let slider = spawn_feathers_color_slider_child(
            world,
            alpha_row,
            ColorChannel::Alpha,
            state.rgba[3],
            base_srgba,
        );
        world
            .entity_mut(slider)
            .observe(on_panel_alpha_slider_change)
            .observe(on_panel_slider_pointer_release)
            .observe(on_panel_slider_pointer_cancel);
        slider
    };

    // 4. Before vs Current Split Swatch + Synchronized Hex Input Row
    let compare_hex_row = world
        .spawn((
            ChildOf(root),
            Node {
                width: percent(100.0),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(GAP),
                ..default()
            },
        ))
        .id();

    let split_box = world
        .spawn((
            ChildOf(compare_hex_row),
            Node {
                width: px(58.0),
                height: px(24.0),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                border: UiRect::all(px(1.0)),
                border_radius: BorderRadius::all(px(RADIUS)),
                overflow: Overflow::clip(),
                flex_shrink: 0.0,
                ..default()
            },
            PetalsThemeManaged,
            BorderColor::all(palette.border_field_assigned),
        ))
        .id();

    // Left half: "Before" (clickable button reverting to initial_rgba)
    let before_button = world
        .spawn((
            ChildOf(split_box),
            Node {
                width: percent(50.0),
                height: percent(100.0),
                overflow: Overflow::clip(),
                ..default()
            },
            Button,
            ColorPanelBeforeRevert,
            TabIndex(0),
            EntityCursor::System(SystemCursorIcon::Pointer),
        ))
        .observe(on_panel_before_revert)
        .id();
    spawn_checkerboard_backdrop(world, before_button);
    let init_color = Color::srgba(
        state.initial_rgba[0],
        state.initial_rgba[1],
        state.initial_rgba[2],
        state.initial_rgba[3],
    );
    let before_swatch =
        spawn_feathers_color_swatch_child(world, before_button, init_color, 0.0, 0.0);

    // Right half: "Current"
    let current_wrap = world
        .spawn((
            ChildOf(split_box),
            Node {
                width: percent(50.0),
                height: percent(100.0),
                overflow: Overflow::clip(),
                ..default()
            },
            Pickable::IGNORE,
        ))
        .id();
    spawn_checkerboard_backdrop(world, current_wrap);
    let current_swatch =
        spawn_feathers_color_swatch_child(world, current_wrap, base_srgba, 0.0, 0.0);

    // Synchronized Hex input (#RRGGBB / #RRGGBBAA)
    let hex_str = format_color_hex(state.rgba, state.has_alpha);
    let hex_frame = world
        .spawn((
            ChildOf(compare_hex_row),
            Node {
                min_height: px(24.0),
                flex_grow: 1.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(4.0),
                padding: UiRect::axes(px(6.0), px(2.0)),
                border: UiRect::all(px(1.0)),
                border_radius: BorderRadius::all(px(RADIUS)),
                overflow: Overflow::clip(),
                ..default()
            },
            ColorPanelHexFrame { invalid: false },
            PetalsThemeManaged,
            BackgroundColor(palette.input_bg),
            BorderColor::all(palette.border_field_assigned),
        ))
        .id();
    spawn_panel_mini_label(world, hex_frame, "HEX", palette);

    let mut hex_editable = EditableText::new(&hex_str);
    hex_editable.allow_newlines = false;
    hex_editable.visible_lines = Some(1.0);
    hex_editable.max_characters = Some(9);
    let hex_font = widget_font(world, true, SMALL_SIZE);

    let hex_input = world
        .spawn((
            ChildOf(hex_frame),
            Node {
                flex_grow: 1.0,
                min_width: px(56.0),
                align_items: AlignItems::Center,
                overflow: Overflow::clip(),
                ..default()
            },
            ColorPanelHexInput,
            PetalsThemeManaged,
            TextInput,
            hex_editable,
            TextCursorStyle {
                color: palette.input_cursor,
                selection_color: palette.input_selection,
                unfocused_selection_color: palette.input_selection_unfocused,
                ..default()
            },
            TextLayout {
                linebreak: LineBreak::NoWrap,
                ..default()
            },
            TabIndex(0),
            hex_font,
            TextColor(palette.input_text),
            FieldSync {
                last_committed: hex_str,
                pending_seed: None,
            },
            EntityCursor::System(SystemCursorIcon::Text),
        ))
        .observe(on_panel_hex_text_edited)
        .observe(on_panel_hex_key)
        .observe(on_panel_hex_focus_lost)
        .id();

    // 5. Synchronized R / G / B / (A) PetalsScalarInput Channels (strictly neutral gray prefixes!)
    let channels_row = world
        .spawn((
            ChildOf(root),
            Node {
                width: percent(100.0),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(4.0),
                ..default()
            },
        ))
        .id();

    let labels = ["R", "G", "B", "A"];
    let mut channel_inputs = [Entity::PLACEHOLDER; 4];
    for idx in 0..4 {
        if let Some(ref expr_label) = locked_channels[idx] {
            let pill = spawn_driver_channel_pill(world, channels_row, idx, expr_label, palette);
            if idx == 3
                && !state.has_alpha
                && let Some(mut node) = world.get_mut::<Node>(pill)
            {
                node.display = Display::None;
            }
            channel_inputs[idx] = pill;
        } else {
            let scalar_props =
                build_channel_scalar_props(state.rgba[idx], labels[idx], state.is_byte_range);
            let scalar_parts = spawn_scalar_input(world, channels_row, scalar_props);
            if let Some(mut node) = world.get_mut::<Node>(scalar_parts.root) {
                node.min_width = px(0.0);
                node.padding = UiRect::axes(px(4.0), px(2.0));
                if idx == 3 && !state.has_alpha {
                    node.display = Display::None;
                }
            }
            world
                .entity_mut(scalar_parts.root)
                .insert(ColorPanelChannelIndex(idx))
                .observe(on_panel_channel_scalar_change)
                .observe(on_panel_channel_scalar_draft_changed)
                .observe(on_panel_channel_scalar_cancelled);
            channel_inputs[idx] = scalar_parts.root;
        }
    }

    // 6. Preset Color Swatches Row
    let presets_row = world
        .spawn((
            ChildOf(root),
            Node {
                width: percent(100.0),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                align_items: AlignItems::Center,
                column_gap: px(4.0),
                row_gap: px(4.0),
                padding: UiRect::top(px(2.0)),
                ..default()
            },
        ))
        .id();

    for &preset in DEFAULT_COLOR_PRESETS_RGB {
        spawn_preset_swatch_button(world, presets_row, preset, palette);
    }
    if state.has_alpha {
        spawn_preset_swatch_button(world, presets_row, [0.0, 0.0, 0.0, 0.0], palette);
    }

    let parts = PetalsColorPanelParts {
        root,
        sv_plane,
        hue_slider,
        alpha_row,
        alpha_slider,
        before_button,
        before_swatch,
        current_swatch,
        hex_frame,
        hex_input,
        channel_inputs,
        presets_row,
    };
    world.entity_mut(root).insert(parts);
    parts
}

fn spawn_driver_channel_pill(
    world: &mut World,
    parent: Entity,
    channel: usize,
    expr_label: &str,
    palette: &PetalsPalette,
) -> Entity {
    let mut font = widget_font(world, true, SMALL_SIZE);
    font.weight = FontWeight::SEMIBOLD;
    let pill = world
        .spawn((
            ChildOf(parent),
            Node {
                min_height: px(24.0),
                min_width: px(0.0),
                flex_grow: 1.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                padding: UiRect::axes(px(6.0), px(2.0)),
                border: UiRect::all(px(1.0)),
                border_radius: BorderRadius::all(px(10.0)),
                overflow: Overflow::clip(),
                ..default()
            },
            ColorChannelDriverBadge {
                channel,
                expression: expr_label.to_string(),
            },
            PetalsThemeManaged,
            WidgetStyle::frame(SurfaceToken::Driver, BorderToken::Driver),
        ))
        .id();
    world.spawn((
        ChildOf(pill),
        Node {
            overflow: Overflow::clip(),
            ..default()
        },
        Text::new(format!("fx: {expr_label}")),
        TextLayout {
            linebreak: LineBreak::NoWrap,
            ..default()
        },
        font,
        WidgetStyle::ink(TextToken::Driver),
        Pickable::IGNORE,
    ));
    paint_widget_styles(world, pill, palette);
    pill
}

fn spawn_panel_mini_label(
    world: &mut World,
    parent: Entity,
    text: &str,
    palette: &PetalsPalette,
) -> Entity {
    let mut font = widget_font(world, false, SMALL_SIZE);
    font.weight = FontWeight::SEMIBOLD;
    world
        .spawn((
            ChildOf(parent),
            Text::new(text),
            font,
            TextColor(palette.text_muted),
            PetalsThemeManaged,
            Pickable::IGNORE,
        ))
        .id()
}

fn spawn_preset_swatch_button(
    world: &mut World,
    parent: Entity,
    preset: [f32; 4],
    palette: &PetalsPalette,
) -> Entity {
    let btn = world
        .spawn((
            ChildOf(parent),
            Node {
                width: px(20.0),
                height: px(20.0),
                border: UiRect::all(px(1.0)),
                border_radius: BorderRadius::all(px(4.0)),
                overflow: Overflow::clip(),
                flex_shrink: 0.0,
                ..default()
            },
            Button,
            ColorPanelPresetSwatch(preset),
            TabIndex(0),
            PetalsThemeManaged,
            BorderColor::all(palette.border_workbench),
            EntityCursor::System(SystemCursorIcon::Pointer),
        ))
        .observe(on_panel_preset_activate)
        .id();
    spawn_checkerboard_backdrop(world, btn);
    let color = Color::srgba(preset[0], preset[1], preset[2], preset[3]);
    spawn_feathers_color_swatch_child(world, btn, color, 0.0, 3.0);
    btn
}

fn build_channel_scalar_props(
    channel_01: f32,
    label: &str,
    is_byte_range: bool,
) -> PetalsScalarInputProps {
    let (val, formatted) = rgba_channel_to_display(channel_01, is_byte_range);
    let (allow_float, max, step, max_dec) = if is_byte_range {
        (false, 255.0, 1.0, 0)
    } else {
        (true, 1.0, 0.01, 3)
    };
    let mut props = PetalsScalarInputProps::new(formatted, allow_float)
        .with_range(Some(0.0), Some(max))
        .with_step(Some(step))
        .with_decimals(0, max_dec)
        .with_prefix(label)
        // Keep R/G/B/A prefixes strictly neutral gray per user design decision (#521)!
        .with_prefix_accent(None);
    props.value = val;
    props.assigned = true;
    props
}

/// Synchronizes a mounted [`PetalsColorPanel`] from an external `[f32; 4]` value without disrupting
/// any focused text input or active drag gesture.
pub fn sync_color_panel(world: &mut World, panel_root: Entity, rgba: [f32; 4]) {
    let Some(mut state) = world.get_mut::<PetalsColorPanelState>(panel_root) else {
        return;
    };
    state.apply_rgba(rgba);
    let snapshot = *state;
    sync_color_panel_controls_world(world, panel_root, snapshot, None);
}

fn sync_color_panel_controls_world(
    world: &mut World,
    panel_root: Entity,
    state: PetalsColorPanelState,
    skip_channel: Option<usize>,
) {
    let Some(parts) = world.get::<PetalsColorPanelParts>(panel_root).copied() else {
        return;
    };
    let srgba = Color::srgba(state.rgba[0], state.rgba[1], state.rgba[2], state.rgba[3]);

    if let Some(mut sv) = world.get_mut::<SvColorPlaneValue>(parts.sv_plane) {
        let next = SvColorPlaneValue {
            saturation: state.hsva[1],
            value: state.hsva[2],
            hue: state.hsva[0],
        };
        if *sv != next {
            *sv = next;
        }
    }

    world
        .entity_mut(parts.hue_slider)
        .insert((SliderValue(state.hsva[0]), SliderBaseColor(srgba)));
    if !state.is_channel_locked(3) {
        world
            .entity_mut(parts.alpha_slider)
            .insert((SliderValue(state.rgba[3]), SliderBaseColor(srgba)));
    }

    apply_feathers_swatch_color(world, parts.current_swatch, srgba);

    // Sync Hex input unless currently focused by keyboard.
    let focused = world.get_resource::<InputFocus>().and_then(InputFocus::get);
    if focused != Some(parts.hex_input) {
        let hex_str = format_color_hex(state.rgba, state.has_alpha);
        if let Ok((mut editable, mut sync)) = world
            .entity_mut(parts.hex_input)
            .get_components_mut::<(&mut EditableText, &mut FieldSync)>()
        {
            seed_text_field(&mut editable, &mut sync, hex_str);
        }
        if let Some(mut frame) = world.get_mut::<ColorPanelHexFrame>(parts.hex_frame) {
            frame.invalid = false;
        }
        if let Some(mut st) = world.get_mut::<PetalsColorPanelState>(panel_root) {
            st.hex_dirty = false;
        }
    }

    // Sync R / G / B / (A) scalar channels (skip_channel, locked channels, and is_scalar_input_active guard active edits).
    let labels = ["R", "G", "B", "A"];
    for idx in 0..4 {
        if skip_channel == Some(idx)
            || state.is_channel_locked(idx)
            || (!state.has_alpha && idx == 3)
        {
            continue;
        }
        let props = build_channel_scalar_props(state.rgba[idx], labels[idx], state.is_byte_range);
        sync_scalar_input(world, parts.channel_inputs[idx], &props);
    }
}

fn find_color_panel_root(
    from: Entity,
    q_parents: &Query<&ChildOf>,
    q_panels: &Query<(), With<PetalsColorPanelState>>,
) -> Option<Entity> {
    if q_panels.contains(from) {
        return Some(from);
    }
    q_parents
        .iter_ancestors(from)
        .find(|ancestor| q_panels.contains(*ancestor))
}

fn on_init_pending_color_panel(
    q_pending: Query<(Entity, &PendingColorPanelInit)>,
    mut commands: Commands,
) {
    for (root, PendingColorPanelInit(props)) in &q_pending {
        let props = props.clone();
        commands.queue(move |world: &mut World| {
            if world.get_entity(root).is_err() {
                return;
            }
            world.entity_mut(root).remove::<PendingColorPanelInit>();
            let palette = world
                .get_resource::<PetalsPalette>()
                .copied()
                .unwrap_or_default();
            let state = PetalsColorPanelState::new(&props);
            let locks = PetalsColorPanelLocks {
                locked_channels: props.locked_channels,
            };
            world.entity_mut(root).insert((state, locks.clone()));
            populate_color_panel_children(world, root, state, &locks.locked_channels, &palette);
        });
    }
}

fn cancel_color_panel_interaction_world(world: &mut World, panel_root: Entity) -> bool {
    let Some(parts) = world.get::<PetalsColorPanelParts>(panel_root).copied() else {
        return false;
    };
    if let Some(mut sv_drag) = world.get_mut::<SvPlaneDragState>(parts.sv_plane) {
        sv_drag.pressed = false;
        sv_drag.dragging = false;
    }
    world.entity_mut(parts.hue_slider).remove::<Pressed>();
    world.entity_mut(parts.alpha_slider).remove::<Pressed>();

    let baseline = world
        .get_mut::<PetalsColorPanelState>(panel_root)
        .and_then(|mut st| {
            st.pending_slider_commit = false;
            st.hex_dirty = false;
            let base = st.active_interaction_baseline.take()?;
            st.rgba = base.0;
            st.hsva = base.1;
            Some((base.0, *st))
        });

    let Some((restored_rgba, snapshot)) = baseline else {
        return false;
    };

    // Ensure any channel scalar that was mid-edit returns to Idle before syncing restored text.
    for &ch_ent in &parts.channel_inputs {
        if let Some(mut drag) = world.get_mut::<ScalarDragState>(ch_ent)
            && drag.mode != ScalarEditMode::Idle
        {
            drag.mode = ScalarEditMode::Idle;
        }
    }
    sync_color_panel_controls_world(world, panel_root, snapshot, None);
    world.trigger(ColorPanelCancelled {
        entity: panel_root,
        restored_rgba,
    });
    true
}

fn on_panel_sv_plane_cancelled(
    ev: On<SvPlaneDragCancelled>,
    q_parents: Query<&ChildOf>,
    q_panels_marker: Query<(), With<PetalsColorPanelState>>,
    mut commands: Commands,
) {
    let Some(panel_root) = find_color_panel_root(ev.entity, &q_parents, &q_panels_marker) else {
        return;
    };
    commands.queue(move |world: &mut World| {
        if world.get_entity(panel_root).is_ok() {
            cancel_color_panel_interaction_world(world, panel_root);
        }
    });
}

fn on_panel_sv_plane_change(
    ev: On<ValueChange<Vec2>>,
    q_parents: Query<&ChildOf>,
    q_panels_marker: Query<(), With<PetalsColorPanelState>>,
    mut q_panels: Query<&mut PetalsColorPanelState>,
    mut commands: Commands,
) {
    let Some(panel_root) = find_color_panel_root(ev.source, &q_parents, &q_panels_marker) else {
        return;
    };
    let Ok(mut state) = q_panels.get_mut(panel_root) else {
        return;
    };
    let changed_mask = state.effective_changed_mask(COLOR_CHANNEL_MASK_RGB);
    if changed_mask == 0 {
        state.active_interaction_baseline = None;
        return;
    }
    if !ev.is_final {
        state.capture_baseline_if_needed();
    } else {
        state.active_interaction_baseline = None;
    }
    state.hsva[1] = ev.value.x.clamp(0.0, 1.0);
    state.hsva[2] = ev.value.y.clamp(0.0, 1.0);
    let candidate_rgba = hsva_to_rgba(state.hsva);
    let mut next_rgba = state.rgba;
    for i in 0..3 {
        if (changed_mask & (1 << i)) != 0 {
            next_rgba[i] = candidate_rgba[i];
        }
    }
    next_rgba[3] = if state.has_alpha { state.rgba[3] } else { 1.0 };
    state.rgba = next_rgba;
    state.hsva[3] = next_rgba[3];
    state.hex_dirty = false;
    let snapshot = *state;
    let committed = ev.is_final;

    commands.queue(move |world: &mut World| {
        if world.get_entity(panel_root).is_ok() {
            sync_color_panel_controls_world(world, panel_root, snapshot, None);
            world.trigger(ColorPanelChange {
                entity: panel_root,
                rgba: snapshot.rgba,
                changed_mask,
                committed,
            });
        }
    });
}

fn on_panel_hue_slider_change(
    ev: On<ValueChange<f32>>,
    q_parents: Query<&ChildOf>,
    q_panels_marker: Query<(), With<PetalsColorPanelState>>,
    mut q_panels: Query<&mut PetalsColorPanelState>,
    mut commands: Commands,
) {
    let Some(panel_root) = find_color_panel_root(ev.source, &q_parents, &q_panels_marker) else {
        return;
    };
    let Ok(mut state) = q_panels.get_mut(panel_root) else {
        return;
    };
    let changed_mask = state.effective_changed_mask(COLOR_CHANNEL_MASK_RGB);
    if changed_mask == 0 {
        state.pending_slider_commit = false;
        state.active_interaction_baseline = None;
        return;
    }
    if !ev.is_final {
        state.capture_baseline_if_needed();
    } else {
        state.active_interaction_baseline = None;
    }
    state.hsva[0] = ev.value.clamp(0.0, 360.0);
    let candidate_rgba = hsva_to_rgba(state.hsva);
    let mut next_rgba = state.rgba;
    for i in 0..3 {
        if (changed_mask & (1 << i)) != 0 {
            next_rgba[i] = candidate_rgba[i];
        }
    }
    next_rgba[3] = if state.has_alpha { state.rgba[3] } else { 1.0 };
    state.rgba = next_rgba;
    state.pending_slider_commit = !ev.is_final;
    state.pending_slider_mask = changed_mask;
    state.hex_dirty = false;
    let snapshot = *state;
    let committed = ev.is_final;

    commands.queue(move |world: &mut World| {
        if world.get_entity(panel_root).is_ok() {
            sync_color_panel_controls_world(world, panel_root, snapshot, None);
            world.trigger(ColorPanelChange {
                entity: panel_root,
                rgba: snapshot.rgba,
                changed_mask,
                committed,
            });
        }
    });
}

fn on_panel_alpha_slider_change(
    ev: On<ValueChange<f32>>,
    q_parents: Query<&ChildOf>,
    q_panels_marker: Query<(), With<PetalsColorPanelState>>,
    mut q_panels: Query<&mut PetalsColorPanelState>,
    mut commands: Commands,
) {
    let Some(panel_root) = find_color_panel_root(ev.source, &q_parents, &q_panels_marker) else {
        return;
    };
    let Ok(mut state) = q_panels.get_mut(panel_root) else {
        return;
    };
    let changed_mask = state.effective_changed_mask(COLOR_CHANNEL_MASK_A);
    if changed_mask == 0 {
        state.pending_slider_commit = false;
        state.active_interaction_baseline = None;
        return;
    }
    if !ev.is_final {
        state.capture_baseline_if_needed();
    } else {
        state.active_interaction_baseline = None;
    }
    let a = ev.value.clamp(0.0, 1.0);
    state.rgba[3] = a;
    state.hsva[3] = a;
    state.pending_slider_commit = !ev.is_final;
    state.pending_slider_mask = changed_mask;
    state.hex_dirty = false;
    let snapshot = *state;
    let committed = ev.is_final;

    commands.queue(move |world: &mut World| {
        if world.get_entity(panel_root).is_ok() {
            sync_color_panel_controls_world(world, panel_root, snapshot, None);
            world.trigger(ColorPanelChange {
                entity: panel_root,
                rgba: snapshot.rgba,
                changed_mask,
                committed,
            });
        }
    });
}

fn on_panel_slider_pointer_release(
    release: On<PointerRelease>,
    q_parents: Query<&ChildOf>,
    q_panels_marker: Query<(), With<PetalsColorPanelState>>,
    mut q_panels: Query<&mut PetalsColorPanelState>,
    mut commands: Commands,
) {
    if release.button != PointerButton::Primary {
        return;
    }
    let Some(panel_root) = find_color_panel_root(release.entity, &q_parents, &q_panels_marker)
    else {
        return;
    };
    let Ok(mut state) = q_panels.get_mut(panel_root) else {
        return;
    };
    if state.pending_slider_commit {
        state.pending_slider_commit = false;
        state.active_interaction_baseline = None;
        let changed_mask = state.effective_changed_mask(state.pending_slider_mask);
        state.pending_slider_mask = 0;
        if changed_mask != 0 {
            let rgba = state.rgba;
            commands.trigger(ColorPanelChange {
                entity: panel_root,
                rgba,
                changed_mask,
                committed: true,
            });
        }
    }
}

fn on_panel_slider_pointer_cancel(
    mut cancel: On<PointerCancel>,
    q_parents: Query<&ChildOf>,
    q_panels_marker: Query<(), With<PetalsColorPanelState>>,
    mut commands: Commands,
) {
    cancel.propagate(false);
    let Some(panel_root) = find_color_panel_root(cancel.entity, &q_parents, &q_panels_marker)
    else {
        return;
    };
    commands.queue(move |world: &mut World| {
        if world.get_entity(panel_root).is_ok() {
            cancel_color_panel_interaction_world(world, panel_root);
        }
    });
}

fn on_panel_channel_scalar_change(
    ev: On<ScalarValueChange>,
    q_idx: Query<&ColorPanelChannelIndex>,
    q_parents: Query<&ChildOf>,
    q_panels_marker: Query<(), With<PetalsColorPanelState>>,
    mut q_panels: Query<&mut PetalsColorPanelState>,
    mut commands: Commands,
) {
    let Ok(&ColorPanelChannelIndex(idx)) = q_idx.get(ev.entity) else {
        return;
    };
    let Some(panel_root) = find_color_panel_root(ev.entity, &q_parents, &q_panels_marker) else {
        return;
    };
    let Ok(mut state) = q_panels.get_mut(panel_root) else {
        return;
    };
    if idx >= 4 || (idx == 3 && !state.has_alpha) {
        return;
    }
    let changed_mask = state.effective_changed_mask(1 << idx);
    if changed_mask == 0 {
        return;
    }

    if !ev.committed {
        state.capture_baseline_if_needed();
    } else {
        state.active_interaction_baseline = None;
    }
    let mut next_rgba = state.rgba;
    next_rgba[idx] = display_to_rgba_channel(ev.value, state.is_byte_range);
    state.apply_rgba_masked(next_rgba, changed_mask);
    state.hex_dirty = false;
    let snapshot = *state;
    let committed = ev.committed;
    let skip = (!committed).then_some(idx);

    commands.queue(move |world: &mut World| {
        if world.get_entity(panel_root).is_ok() {
            sync_color_panel_controls_world(world, panel_root, snapshot, skip);
            world.trigger(ColorPanelChange {
                entity: panel_root,
                rgba: snapshot.rgba,
                changed_mask,
                committed,
            });
        }
    });
}

fn on_panel_channel_scalar_draft_changed(
    ev: On<ScalarDraftChanged>,
    q_idx: Query<&ColorPanelChannelIndex>,
    q_parents: Query<&ChildOf>,
    q_panels_marker: Query<(), With<PetalsColorPanelState>>,
    mut q_panels: Query<&mut PetalsColorPanelState>,
    mut commands: Commands,
) {
    if ev.validation != super::form_row::ValidationState::Valid {
        return;
    }
    let Ok(&ColorPanelChannelIndex(idx)) = q_idx.get(ev.entity) else {
        return;
    };
    let Some(panel_root) = find_color_panel_root(ev.entity, &q_parents, &q_panels_marker) else {
        return;
    };
    let Ok(mut state) = q_panels.get_mut(panel_root) else {
        return;
    };
    if idx >= 4 || (idx == 3 && !state.has_alpha) {
        return;
    }
    let changed_mask = state.effective_changed_mask(1 << idx);
    if changed_mask == 0 {
        return;
    }
    let Some(parsed_display) = parse_scalar_text(&ev.text, !state.is_byte_range) else {
        return;
    };
    state.capture_baseline_if_needed();
    let mut next_rgba = state.rgba;
    next_rgba[idx] = display_to_rgba_channel(parsed_display, state.is_byte_range);
    state.apply_rgba_masked(next_rgba, changed_mask);
    state.hex_dirty = false;
    let snapshot = *state;

    commands.queue(move |world: &mut World| {
        if world.get_entity(panel_root).is_ok() {
            sync_color_panel_controls_world(world, panel_root, snapshot, Some(idx));
            world.trigger(ColorPanelChange {
                entity: panel_root,
                rgba: snapshot.rgba,
                changed_mask,
                committed: false,
            });
        }
    });
}

fn on_panel_channel_scalar_cancelled(
    ev: On<ScalarEditCancelled>,
    q_idx: Query<&ColorPanelChannelIndex>,
    q_parents: Query<&ChildOf>,
    q_panels_marker: Query<(), With<PetalsColorPanelState>>,
    mut commands: Commands,
) {
    if q_idx.get(ev.entity).is_err() {
        return;
    }
    let Some(panel_root) = find_color_panel_root(ev.entity, &q_parents, &q_panels_marker) else {
        return;
    };
    commands.queue(move |world: &mut World| {
        if world.get_entity(panel_root).is_ok() {
            cancel_color_panel_interaction_world(world, panel_root);
        }
    });
}

fn on_panel_preset_activate(
    ev: On<Activate>,
    q_preset: Query<&ColorPanelPresetSwatch>,
    q_parents: Query<&ChildOf>,
    q_panels_marker: Query<(), With<PetalsColorPanelState>>,
    mut q_panels: Query<&mut PetalsColorPanelState>,
    mut commands: Commands,
) {
    let Ok(&ColorPanelPresetSwatch(preset)) = q_preset.get(ev.entity) else {
        return;
    };
    let Some(panel_root) = find_color_panel_root(ev.entity, &q_parents, &q_panels_marker) else {
        return;
    };
    let Ok(mut state) = q_panels.get_mut(panel_root) else {
        return;
    };
    let changed_mask = state.effective_changed_mask(COLOR_CHANNEL_MASK_ALL);
    if changed_mask == 0 {
        return;
    }
    state.active_interaction_baseline = None;
    state.hex_dirty = false;
    state.apply_rgba_masked(preset, changed_mask);
    let snapshot = *state;

    commands.queue(move |world: &mut World| {
        if world.get_entity(panel_root).is_ok() {
            sync_color_panel_controls_world(world, panel_root, snapshot, None);
            world.trigger(ColorPanelChange {
                entity: panel_root,
                rgba: snapshot.rgba,
                changed_mask,
                committed: true,
            });
        }
    });
}

fn on_panel_before_revert(
    ev: On<Activate>,
    q_before: Query<(), With<ColorPanelBeforeRevert>>,
    q_parents: Query<&ChildOf>,
    q_panels_marker: Query<(), With<PetalsColorPanelState>>,
    mut q_panels: Query<&mut PetalsColorPanelState>,
    mut commands: Commands,
) {
    if !q_before.contains(ev.entity) {
        return;
    }
    let Some(panel_root) = find_color_panel_root(ev.entity, &q_parents, &q_panels_marker) else {
        return;
    };
    let Ok(mut state) = q_panels.get_mut(panel_root) else {
        return;
    };
    let changed_mask = state.effective_changed_mask(COLOR_CHANNEL_MASK_ALL);
    if changed_mask == 0 {
        return;
    }
    let initial = state.initial_rgba;
    state.active_interaction_baseline = None;
    state.hex_dirty = false;
    state.apply_rgba_masked(initial, changed_mask);
    let snapshot = *state;

    commands.queue(move |world: &mut World| {
        if world.get_entity(panel_root).is_ok() {
            sync_color_panel_controls_world(world, panel_root, snapshot, None);
            world.trigger(ColorPanelChange {
                entity: panel_root,
                rgba: snapshot.rgba,
                changed_mask,
                committed: true,
            });
        }
    });
}

fn on_panel_hex_text_edited(
    ev: On<TextEditChange>,
    q_parents: Query<&ChildOf>,
    q_panels_marker: Query<(), With<PetalsColorPanelState>>,
    mut q_panels: Query<(&mut PetalsColorPanelState, &PetalsColorPanelParts)>,
    mut q_hex: Query<(&EditableText, &mut FieldSync)>,
    mut q_frames: Query<&mut ColorPanelHexFrame>,
    focus: Option<Res<InputFocus>>,
) {
    let hex_ent = ev.event_target();
    let Some(panel_root) = find_color_panel_root(hex_ent, &q_parents, &q_panels_marker) else {
        return;
    };
    let Ok((mut state, parts)) = q_panels.get_mut(panel_root) else {
        return;
    };
    let Ok((editable, mut sync)) = q_hex.get_mut(hex_ent) else {
        return;
    };
    if editable.is_composing() {
        return;
    }
    let current = editable.value().to_string();
    if sync.pending_seed.take().as_ref() == Some(&current) {
        return;
    }
    let is_focused = focus
        .as_ref()
        .and_then(|f| f.get())
        .is_some_and(|f| f == hex_ent);
    if !is_focused || current == sync.last_committed {
        return;
    }
    sync.last_committed.clone_from(&current);
    state.hex_dirty = true;
    if let Ok(mut frame) = q_frames.get_mut(parts.hex_frame) {
        frame.invalid = parse_color_hex(&current).is_none();
    }
}

fn on_panel_hex_key(
    mut key_ev: On<FocusedInput<KeyboardInput>>,
    q_parents: Query<&ChildOf>,
    q_panels_marker: Query<(), With<PetalsColorPanelState>>,
    mut q_panels: Query<&mut PetalsColorPanelState>,
    mut focus: Option<ResMut<InputFocus>>,
    mut overlay_stack: Option<ResMut<super::overlay::OverlayStack>>,
    mut commands: Commands,
) {
    if key_ev.input.state != ButtonState::Pressed {
        return;
    }
    let hex_ent = key_ev.event_target();
    let Some(panel_root) = find_color_panel_root(hex_ent, &q_parents, &q_panels_marker) else {
        return;
    };
    match key_ev.input.key_code {
        KeyCode::Enter | KeyCode::NumpadEnter => {
            if let Ok(mut st) = q_panels.get_mut(panel_root) {
                st.hex_key_handled_this_frame = Some(KeyCode::Enter);
            }
            key_ev.propagate(false);
            commands.queue(move |world: &mut World| {
                if try_commit_panel_hex(world, panel_root)
                    && let Some(mut f) = world.get_resource_mut::<InputFocus>()
                    && f.get() == Some(hex_ent)
                {
                    f.clear();
                }
            });
        }
        KeyCode::Escape => {
            if let Ok(mut st) = q_panels.get_mut(panel_root) {
                st.hex_key_handled_this_frame = Some(KeyCode::Escape);
            }
            if let Some(ref mut stack) = overlay_stack {
                stack.escape_consumed_by_control = true;
            }
            key_ev.propagate(false);
            if let Some(ref mut f) = focus
                && f.get() == Some(hex_ent)
            {
                f.clear();
            }
            commands.queue(move |world: &mut World| {
                revert_panel_hex(world, panel_root);
            });
        }
        _ => {}
    }
}

fn on_panel_hex_focus_lost(
    lost: On<FocusLost>,
    q_parents: Query<&ChildOf>,
    q_panels_marker: Query<(), With<PetalsColorPanelState>>,
    mut commands: Commands,
) {
    let hex_ent = lost.event_target();
    let Some(panel_root) = find_color_panel_root(hex_ent, &q_parents, &q_panels_marker) else {
        return;
    };
    commands.queue(move |world: &mut World| {
        if !try_commit_panel_hex(world, panel_root) {
            revert_panel_hex(world, panel_root);
        }
    });
}

fn sync_panel_hex_keys_system(
    keys: Option<Res<ButtonInput<KeyCode>>>,
    mut focus: Option<ResMut<InputFocus>>,
    mut overlay_stack: Option<ResMut<super::overlay::OverlayStack>>,
    mut q_panels: Query<(Entity, &PetalsColorPanelParts, &mut PetalsColorPanelState)>,
    q_sv_drags: Query<&SvPlaneDragState>,
    q_pressed: Query<(), With<Pressed>>,
    mut commands: Commands,
) {
    let focused = focus.as_ref().and_then(|f| f.get());
    for (panel_root, parts, mut state) in &mut q_panels {
        let handled_key = state.hex_key_handled_this_frame.take();
        let Some(ref k) = keys else {
            continue;
        };

        if focused == Some(parts.hex_input) {
            if (k.just_pressed(KeyCode::Enter) || k.just_pressed(KeyCode::NumpadEnter))
                && handled_key != Some(KeyCode::Enter)
            {
                let hex_ent = parts.hex_input;
                commands.queue(move |world: &mut World| {
                    if try_commit_panel_hex(world, panel_root)
                        && let Some(mut f) = world.get_resource_mut::<InputFocus>()
                        && f.get() == Some(hex_ent)
                    {
                        f.clear();
                    }
                });
            } else if k.just_pressed(KeyCode::Escape) && handled_key != Some(KeyCode::Escape) {
                if let Some(ref mut stack) = overlay_stack {
                    stack.escape_consumed_by_control = true;
                }
                if let Some(ref mut f) = focus {
                    f.clear();
                }
                commands.queue(move |world: &mut World| {
                    revert_panel_hex(world, panel_root);
                });
            }
            continue;
        }

        // Escape during an active SV-plane drag or Hue/Alpha slider drag cancels and restores baseline (§7.5)!
        let sv_dragging = q_sv_drags
            .get(parts.sv_plane)
            .is_ok_and(|d| d.pressed || d.dragging);
        let slider_dragging = state.pending_slider_commit
            || q_pressed.contains(parts.hue_slider)
            || q_pressed.contains(parts.alpha_slider);
        if k.just_pressed(KeyCode::Escape)
            && (sv_dragging || slider_dragging)
            && state.active_interaction_baseline.is_some()
        {
            if let Some(ref mut stack) = overlay_stack {
                stack.escape_consumed_by_control = true;
            }
            commands.queue(move |world: &mut World| {
                if world.get_entity(panel_root).is_ok() {
                    cancel_color_panel_interaction_world(world, panel_root);
                }
            });
        }
    }
}

/// Commits the current text inside `panel_root`'s Hex input if the user actually modified it
/// and it parses as a valid hex color.
///
/// When the Hex text was NOT edited since its last seed/commit (`!hex_dirty && raw == last_committed`),
/// this is a strict no-op (`true`) so focusing and blurring Hex never overwrites float RGBA precision
/// with 8-bit rounded hex values (§7.4).
pub fn try_commit_panel_hex(world: &mut World, panel_root: Entity) -> bool {
    let Some(parts) = world.get::<PetalsColorPanelParts>(panel_root).copied() else {
        return false;
    };
    let Some(state_prev) = world.get::<PetalsColorPanelState>(panel_root).copied() else {
        return false;
    };
    let Some(raw) = world
        .get::<EditableText>(parts.hex_input)
        .map(|e| e.value().to_string())
    else {
        return false;
    };
    let last_seeded = world
        .get::<FieldSync>(parts.hex_input)
        .map(|s| s.last_committed.clone())
        .unwrap_or_default();

    // Precision guard (§7.4): never re-parse 8-bit hex back over float RGBA unless the user edited Hex!
    if !state_prev.hex_dirty && raw == last_seeded {
        if let Some(mut frame) = world.get_mut::<ColorPanelHexFrame>(parts.hex_frame) {
            frame.invalid = false;
        }
        return true;
    }

    if let Some(mut parsed) = parse_color_hex(&raw) {
        if !state_prev.has_alpha {
            parsed[3] = 1.0;
        }
        let changed_mask = state_prev.effective_changed_mask(COLOR_CHANNEL_MASK_ALL);
        let mut next_state = state_prev;
        next_state.active_interaction_baseline = None;
        next_state.hex_dirty = false;
        if changed_mask != 0 {
            next_state.apply_rgba_masked(parsed, changed_mask);
        }
        if let Some(mut st) = world.get_mut::<PetalsColorPanelState>(panel_root) {
            *st = next_state;
        }
        if let Some(mut frame) = world.get_mut::<ColorPanelHexFrame>(parts.hex_frame) {
            frame.invalid = false;
        }
        let canonical_hex = format_color_hex(next_state.rgba, next_state.has_alpha);
        if let Ok((mut editable, mut sync)) = world
            .entity_mut(parts.hex_input)
            .get_components_mut::<(&mut EditableText, &mut FieldSync)>()
        {
            seed_text_field(&mut editable, &mut sync, canonical_hex);
        }
        sync_color_panel_controls_world(world, panel_root, next_state, None);
        if changed_mask != 0
            && (next_state.rgba != state_prev.rgba
                || raw.trim() != format_color_hex(state_prev.rgba, state_prev.has_alpha))
        {
            world.trigger(ColorPanelChange {
                entity: panel_root,
                rgba: next_state.rgba,
                changed_mask,
                committed: true,
            });
        }
        true
    } else {
        if let Some(mut frame) = world.get_mut::<ColorPanelHexFrame>(parts.hex_frame) {
            frame.invalid = true;
        }
        false
    }
}

fn revert_panel_hex(world: &mut World, panel_root: Entity) {
    let Some(parts) = world.get::<PetalsColorPanelParts>(panel_root).copied() else {
        return;
    };
    let Some(state) = world.get::<PetalsColorPanelState>(panel_root).copied() else {
        return;
    };
    if let Some(mut st) = world.get_mut::<PetalsColorPanelState>(panel_root) {
        st.hex_dirty = false;
    }
    let canonical = format_color_hex(state.rgba, state.has_alpha);
    if let Ok((mut editable, mut sync)) = world
        .entity_mut(parts.hex_input)
        .get_components_mut::<(&mut EditableText, &mut FieldSync)>()
    {
        seed_text_field(&mut editable, &mut sync, canonical);
    }
    if let Some(mut frame) = world.get_mut::<ColorPanelHexFrame>(parts.hex_frame) {
        frame.invalid = false;
    }
}

// ============================================================================
// 4. Plugin & Reactive Style Systems
// ============================================================================

pub(super) struct PetalsColorPanelPlugin;

impl Plugin for PetalsColorPanelPlugin {
    fn build(&self, app: &mut App) {
        if let Some(embedded) = app.world().get_resource::<EmbeddedAssetRegistry>() {
            embedded.insert_asset(
                PathBuf::new(),
                Path::new(SV_COLOR_PLANE_SHADER_EMBEDDED_PATH),
                SV_COLOR_PLANE_SHADER_BYTES,
            );
        }
        if app.world().contains_resource::<EmbeddedAssetRegistry>()
            && app.world().contains_resource::<AssetServer>()
            && app.world().contains_resource::<Assets<Shader>>()
        {
            app.add_plugins(UiMaterialPlugin::<SvColorPlaneMaterial>::default());
        }

        app.add_systems(
            Update,
            (on_init_pending_color_panel, sync_panel_hex_keys_system)
                .chain()
                .before(PetalsOverlaySystems::Escape),
        )
        .add_systems(
            PostUpdate,
            (
                update_sv_plane_visuals,
                sync_feathers_swatch_fg_fallback,
                update_color_swatch_styles,
                update_hex_frame_styles,
            )
                .in_set(PetalsThemeSystems::ApplyWidgetStyles)
                .before(UiSystems::Prepare),
        );
    }
}

/// Ensures [`FeathersColorSwatch`] foreground children stay synchronized with [`ColorSwatchValue`]
/// even in minimal headless worlds where `FeathersPlugins` wasn't installed.
fn sync_feathers_swatch_fg_fallback(
    q_swatches: Query<(&ColorSwatchValue, &Children), Changed<ColorSwatchValue>>,
    mut q_fg: Query<&mut BackgroundColor, With<ColorSwatchFg>>,
) {
    for (val, children) in &q_swatches {
        if let Some(&first) = children.first()
            && let Ok(mut bg) = q_fg.get_mut(first)
        {
            bg.0 = val.0;
        }
        if let Some(&second) = children.get(1)
            && let Ok(mut bg) = q_fg.get_mut(second)
        {
            bg.0 = val.0.with_alpha(1.0);
        }
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn update_color_swatch_styles(
    palette: Res<PetalsPalette>,
    mut q_swatches: Query<
        (
            Entity,
            &PetalsColorSwatchState,
            &Hovered,
            Has<Pressed>,
            Has<InteractionDisabled>,
            &mut BackgroundColor,
            &mut BorderColor,
            &Children,
        ),
        With<PetalsColorSwatch>,
    >,
    q_changed: Query<
        Entity,
        (
            With<PetalsColorSwatch>,
            Or<(
                Added<PetalsColorSwatch>,
                Changed<PetalsColorSwatchState>,
                Changed<Hovered>,
                Added<Pressed>,
                Added<InteractionDisabled>,
            )>,
        ),
    >,
    mut removed_pressed: RemovedComponents<Pressed>,
    mut removed_disabled: RemovedComponents<InteractionDisabled>,
    q_children: Query<&Children>,
    mut q_feathers_swatch: Query<&mut ColorSwatchValue, With<FeathersColorSwatch>>,
    mut q_driver_dots: Query<
        (&mut Node, &mut BackgroundColor),
        (With<ColorSwatchDriverDot>, Without<PetalsColorSwatch>),
    >,
    mut q_hex_labels: Query<
        (&mut Node, &mut Text, &mut TextColor),
        (With<ColorSwatchHexText>, Without<ColorSwatchDriverDot>),
    >,
    mut commands: Commands,
) {
    let palette_changed = palette.is_changed();
    let mut dirty = HashSet::new();
    if !palette_changed {
        for e in &q_changed {
            dirty.insert(e);
        }
        for e in removed_pressed.read() {
            dirty.insert(e);
        }
        for e in removed_disabled.read() {
            dirty.insert(e);
        }
        if dirty.is_empty() {
            return;
        }
    } else {
        removed_pressed.clear();
        removed_disabled.clear();
    }

    for (entity, state, hovered, pressed, disabled, mut bg, mut border, children) in &mut q_swatches
    {
        if !palette_changed && !dirty.contains(&entity) {
            continue;
        }

        let next_bg = if disabled {
            palette.field.with_alpha(0.55)
        } else if pressed {
            palette.button_bg_pressed
        } else if hovered.0 {
            palette.hover
        } else {
            palette.field
        };
        if bg.0 != next_bg {
            bg.0 = next_bg;
        }

        let next_border_col = if disabled {
            palette.border_field_unassigned
        } else if pressed {
            palette.accent
        } else if hovered.0 {
            palette.border_off_hover
        } else {
            palette.border_field_assigned
        };
        let next_border = BorderColor::all(next_border_col);
        if *border != next_border {
            *border = next_border;
        }

        commands
            .entity(entity)
            .insert(EntityCursor::System(if disabled {
                SystemCursorIcon::NotAllowed
            } else {
                SystemCursorIcon::Pointer
            }));

        let color = Color::srgba(state.rgba[0], state.rgba[1], state.rgba[2], state.rgba[3]);
        for child in children.iter() {
            if let Ok(grand) = q_children.get(child) {
                for g in grand.iter() {
                    if let Ok(mut sv) = q_feathers_swatch.get_mut(g)
                        && sv.0 != color
                    {
                        sv.0 = color;
                    }
                    if let Ok((mut dot_node, mut dot_bg)) = q_driver_dots.get_mut(g) {
                        dot_node.display = visible(state.has_driven_channel);
                        let expected_dot = palette.driver_dot();
                        if dot_bg.0 != expected_dot {
                            dot_bg.0 = expected_dot;
                        }
                    }
                }
            }
            if let Ok((mut node, mut text, mut ink)) = q_hex_labels.get_mut(child) {
                node.display = visible(state.show_hex);
                let expected_hex =
                    format_color_hex(state.rgba, state.has_alpha && state.rgba[3] < 0.999);
                if text.0 != expected_hex {
                    text.0 = expected_hex;
                }
                let expected_ink = if disabled {
                    palette.input_text_disabled
                } else {
                    palette.text_primary
                };
                if ink.0 != expected_ink {
                    ink.0 = expected_ink;
                }
            }
        }
    }
}

fn update_hex_frame_styles(
    palette: Res<PetalsPalette>,
    focus: Option<Res<InputFocus>>,
    mut q_frames: Query<
        (
            &ColorPanelHexFrame,
            &Children,
            &mut BackgroundColor,
            &mut BorderColor,
        ),
        With<ColorPanelHexFrame>,
    >,
    q_hex_inputs: Query<(), With<ColorPanelHexInput>>,
) {
    let focused = focus.as_ref().and_then(|f| f.get());
    for (frame, children, mut bg, mut border) in &mut q_frames {
        if bg.0 != palette.input_bg {
            bg.0 = palette.input_bg;
        }
        let has_focus = focused.is_some_and(|f| children.contains(&f) && q_hex_inputs.contains(f));
        let col = if frame.invalid {
            palette.border_error
        } else if has_focus {
            palette.border_selected
        } else {
            palette.border_field_assigned
        };
        let next = BorderColor::all(col);
        if *border != next {
            *border = next;
        }
    }
}
