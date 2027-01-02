//! Authoritative Bevy 0.20 / Taffy 0.14 UI Preview Layout Solver, `EffectivePropertyOwners`,
//! and `HksSourceBackend`-powered Canvas Edit Helpers (Hiraku 0.5.0 RFC P0 #7).
//!
//! Replaces the legacy hand-rolled rectangle calculator and `update_widget_rect` with:
//! 1. Real Bevy `UiSurface` / Taffy layout evaluation matching the 0.5.0 Clean-Slate Lowering Spec
//!    (`box` 1×1 CSS Grid, `column`/`row` Flex, `grid(columns:)` equal-width flex tracks,
//!    two-layer `scroll(axis)` Viewport + Content, sibling-normalized `.weight(w)`,
//!    `.position(x, y, anchor)` anchor offset, and border-deducted containing blocks).
//! 2. `EffectivePropertyOwners` tracking last-write-wins ownership per axis (`width`, `height`,
//!    `position`) so resizing mixed-unit chains like `.size(.pct(80), 360).width(.vw(30))` updates
//!    only the effective owner for each axis while preserving units and raw spelling.
//! 3. Single-source-of-truth `HksSourceBackend` writes for canvas move, resize, and explicit
//!    "Convert to Absolute Placement" — never silently mutating size on move or converting flow
//!    children to `.position(...)`.

use std::collections::HashMap;
use std::ops::Range;

use bevy::{
    prelude::{Entity, UVec2, Vec2, World, default},
    text::{ComputedTextBlock, FontCx},
    ui::{
        AlignItems, AlignSelf, AvailableSpace, Display, FixedMeasure, FlexDirection, GridPlacement,
        GridTrack, JustifyContent, JustifyItems, JustifySelf, LayoutContext, Measure, MeasureArgs,
        Node, NodeMeasure, Overflow, OverflowAxis, PositionType, RepeatedGridTrack, UiRect, Val,
        ui_surface::UiSurface,
    },
};
use hiraku_schema::{
    CallableKey, DimensionConstraints, DimensionUnit, DimensionValue, PropertyLiteral,
    PropertySchema, PropertySubType, ScriptDomain, ValueDomain,
};

use super::project::{EditorProject, ScriptDocument};
use super::ui_document::{
    UiDocumentModel, UiWidgetKind, UiWidgetNode, harvest_ui_document_schema_bundle,
    ui_universal_schema_bundle,
};
use super::universal_inspector::{
    DocumentId, LeafWrite, PathSegment, PropertyAddress, PropertyPath, PropertySession, TargetId,
};

// ---------------------------------------------------------------------------
// 0.5.0 Layout Enums & Per-Node Specification
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UiAnchor {
    #[default]
    TopLeft,
    TopCenter,
    TopRight,
    CenterLeft,
    Center,
    CenterRight,
    BottomLeft,
    BottomCenter,
    BottomRight,
}

impl UiAnchor {
    pub fn from_variant_name(raw: &str) -> Option<Self> {
        let stripped = raw
            .trim()
            .strip_prefix("Anchor.")
            .or_else(|| raw.trim().strip_prefix('.'))
            .unwrap_or(raw.trim());
        match stripped {
            "topLeft" => Some(Self::TopLeft),
            "topCenter" => Some(Self::TopCenter),
            "topRight" => Some(Self::TopRight),
            "centerLeft" => Some(Self::CenterLeft),
            "center" => Some(Self::Center),
            "centerRight" => Some(Self::CenterRight),
            "bottomLeft" => Some(Self::BottomLeft),
            "bottomCenter" => Some(Self::BottomCenter),
            "bottomRight" => Some(Self::BottomRight),
            _ => None,
        }
    }

    pub const fn fraction(self) -> (f32, f32) {
        match self {
            Self::TopLeft => (0.0, 0.0),
            Self::TopCenter => (0.5, 0.0),
            Self::TopRight => (1.0, 0.0),
            Self::CenterLeft => (0.0, 0.5),
            Self::Center => (0.5, 0.5),
            Self::CenterRight => (1.0, 0.5),
            Self::BottomLeft => (0.0, 1.0),
            Self::BottomCenter => (0.5, 1.0),
            Self::BottomRight => (1.0, 1.0),
        }
    }

    pub const fn to_grid_items(self) -> (JustifyItems, AlignItems) {
        let j = match self {
            Self::TopLeft | Self::CenterLeft | Self::BottomLeft => JustifyItems::Start,
            Self::TopCenter | Self::Center | Self::BottomCenter => JustifyItems::Center,
            Self::TopRight | Self::CenterRight | Self::BottomRight => JustifyItems::End,
        };
        let a = match self {
            Self::TopLeft | Self::TopCenter | Self::TopRight => AlignItems::Start,
            Self::CenterLeft | Self::Center | Self::CenterRight => AlignItems::Center,
            Self::BottomLeft | Self::BottomCenter | Self::BottomRight => AlignItems::End,
        };
        (j, a)
    }

    pub const fn to_grid_self(self) -> (JustifySelf, AlignSelf) {
        let j = match self {
            Self::TopLeft | Self::CenterLeft | Self::BottomLeft => JustifySelf::Start,
            Self::TopCenter | Self::Center | Self::BottomCenter => JustifySelf::Center,
            Self::TopRight | Self::CenterRight | Self::BottomRight => JustifySelf::End,
        };
        let a = match self {
            Self::TopLeft | Self::TopCenter | Self::TopRight => AlignSelf::Start,
            Self::CenterLeft | Self::Center | Self::CenterRight => AlignSelf::Center,
            Self::BottomLeft | Self::BottomCenter | Self::BottomRight => AlignSelf::End,
        };
        (j, a)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UiAlign {
    #[default]
    Start,
    Center,
    End,
    Stretch,
}

impl UiAlign {
    pub fn from_variant_name(raw: &str) -> Option<Self> {
        let stripped = raw
            .trim()
            .strip_prefix("Align.")
            .or_else(|| raw.trim().strip_prefix('.'))
            .unwrap_or(raw.trim());
        match stripped {
            "start" => Some(Self::Start),
            "center" => Some(Self::Center),
            "end" => Some(Self::End),
            "stretch" => Some(Self::Stretch),
            _ => None,
        }
    }

    pub const fn to_align_items(self) -> AlignItems {
        match self {
            Self::Start => AlignItems::Start,
            Self::Center => AlignItems::Center,
            Self::End => AlignItems::End,
            Self::Stretch => AlignItems::Stretch,
        }
    }

    pub const fn to_align_self(self) -> AlignSelf {
        match self {
            Self::Start => AlignSelf::Start,
            Self::Center => AlignSelf::Center,
            Self::End => AlignSelf::End,
            Self::Stretch => AlignSelf::Stretch,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UiJustify {
    #[default]
    Start,
    Center,
    End,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

impl UiJustify {
    pub fn from_variant_name(raw: &str) -> Option<Self> {
        let stripped = raw
            .trim()
            .strip_prefix("Justify.")
            .or_else(|| raw.trim().strip_prefix('.'))
            .unwrap_or(raw.trim());
        match stripped {
            "start" => Some(Self::Start),
            "center" => Some(Self::Center),
            "end" => Some(Self::End),
            "spaceBetween" => Some(Self::SpaceBetween),
            "spaceAround" => Some(Self::SpaceAround),
            "spaceEvenly" => Some(Self::SpaceEvenly),
            _ => None,
        }
    }

    pub const fn to_justify_content(self) -> JustifyContent {
        match self {
            Self::Start => JustifyContent::Start,
            Self::Center => JustifyContent::Center,
            Self::End => JustifyContent::End,
            Self::SpaceBetween => JustifyContent::SpaceBetween,
            Self::SpaceAround => JustifyContent::SpaceAround,
            Self::SpaceEvenly => JustifyContent::SpaceEvenly,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UiScrollAxis {
    #[default]
    Vertical,
    Horizontal,
    Both,
}

impl UiScrollAxis {
    pub fn from_variant_name(raw: &str) -> Option<Self> {
        let stripped = raw
            .trim()
            .strip_prefix("Axis.")
            .or_else(|| raw.trim().strip_prefix('.'))
            .unwrap_or(raw.trim());
        match stripped {
            "vertical" => Some(Self::Vertical),
            "horizontal" => Some(Self::Horizontal),
            "both" => Some(Self::Both),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UiPaddingSpec {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiAbsolutePositionSpec {
    pub x: DimensionValue,
    pub y: DimensionValue,
    pub anchor: UiAnchor,
}

/// Complete 0.5.0 per-node layout specification extracted in source order (last-write-wins).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UiNodeLayoutSpec {
    pub width: Option<DimensionValue>,
    pub height: Option<DimensionValue>,
    pub min_width: Option<DimensionValue>,
    pub min_height: Option<DimensionValue>,
    pub max_width: Option<DimensionValue>,
    pub max_height: Option<DimensionValue>,
    pub aspect_ratio: Option<f32>,
    pub weight: Option<f32>,
    /// True whenever ANY `.weight(...)` modifier is authored on the widget chain, even if its
    /// argument is a runtime expression or identifier that `eval_f32` cannot statically evaluate.
    pub has_weight_modifier: bool,
    pub padding: UiPaddingSpec,
    pub gap: f32,
    pub border_width: f32,
    pub align: Option<UiAlign>,
    pub justify: Option<UiJustify>,
    pub align_self: Option<UiAlign>,
    pub content_align: Option<UiAnchor>,
    pub place: Option<UiAnchor>,
    pub position: Option<UiAbsolutePositionSpec>,
    pub offset: [f32; 2],
    pub scroll_axis: UiScrollAxis,
    pub grid_columns: u16,
    pub spacer_fixed_size: Option<f32>,
    pub z_index: i32,
    pub clip: bool,
    pub viewport_design: bool,
    pub safe_area: bool,
    pub slider_vertical: bool,
}

/// Main axis of a flow container for weighted-child protection during canvas resize.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlowMainAxis {
    Horizontal,
    Vertical,
}

/// Environment inputs for the authoritative UI preview layout solver (canvas dimensions,
/// 16:9 design viewport reference size, safe-area insets, and optional known texture sizes).
#[derive(Clone, Debug, PartialEq)]
pub struct UiPreviewEnvironment {
    pub canvas_size: (u32, u32),
    pub design_size: (u32, u32),
    /// Safe-area insets `[top, right, bottom, left]` in logical canvas pixels.
    pub safe_area_insets: [f32; 4],
    /// Optional intrinsic texture sizes keyed by asset/texture ID.
    pub image_sizes: HashMap<String, Vec2>,
}

impl UiPreviewEnvironment {
    pub fn from_canvas(canvas_size: (u32, u32)) -> Self {
        Self {
            canvas_size,
            design_size: canvas_size,
            safe_area_insets: [0.0; 4],
            image_sizes: HashMap::new(),
        }
    }

    pub fn with_design_size(mut self, design_size: (u32, u32)) -> Self {
        self.design_size = design_size;
        self
    }

    pub fn with_safe_area_insets(mut self, insets: [f32; 4]) -> Self {
        self.safe_area_insets = insets;
        self
    }

    pub fn with_image_sizes(mut self, image_sizes: HashMap<String, Vec2>) -> Self {
        self.image_sizes = image_sizes;
        self
    }
}

// ---------------------------------------------------------------------------
// Effective Property Owner Resolution (RFC P0 #7)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SizeAxisOwnerKind {
    /// Owned by `.width(...)` or `.height(...)`.
    SingleModifier,
    /// Owned by `.size(width:, height:)` parameter `width` or `height`.
    SizeModifierParam,
    /// Owned by `.fill()`, `.fillWidth()`, `.fillHeight()`, or `.fit()`.
    ShorthandModifier(&'static str),
}

#[derive(Clone, Debug, PartialEq)]
pub struct AxisPropertyOwner {
    pub kind: SizeAxisOwnerKind,
    pub method: String,
    /// 0-based occurrence index among fluent calls with the same `method` on this widget chain.
    pub occurrence: usize,
    pub call_span: Range<usize>,
    pub unit: DimensionUnit,
    pub raw_spelling: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PositionPropertyOwner {
    pub call_span: Range<usize>,
    /// 0-based occurrence index of the latest `.position(...)` call on this widget chain.
    pub last_occurrence: usize,
    /// 0-based occurrence index of the `.position(...)` call that last explicitly supplied `x`.
    pub x_occurrence: Option<usize>,
    /// 0-based occurrence index of the `.position(...)` call that last explicitly supplied `y`.
    pub y_occurrence: Option<usize>,
    pub x_call_span: Option<Range<usize>>,
    pub y_call_span: Option<Range<usize>>,
    pub x_unit: DimensionUnit,
    pub y_unit: DimensionUnit,
    pub x_raw: Option<String>,
    pub y_raw: Option<String>,
    pub anchor: UiAnchor,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct EffectivePropertyOwners {
    pub width: Option<AxisPropertyOwner>,
    pub height: Option<AxisPropertyOwner>,
    pub position: Option<PositionPropertyOwner>,
}

// ---------------------------------------------------------------------------
// Authoritative Bevy 0.20 / Taffy 0.14 Preview Layout Solver
// ---------------------------------------------------------------------------

fn dim_to_val(dim: DimensionValue) -> Val {
    match dim {
        DimensionValue::Fit => Val::Auto,
        DimensionValue::Fill => Val::Percent(100.0),
        DimensionValue::Px(v) => Val::Px(v as f32),
        DimensionValue::Pct(v) => Val::Percent(v as f32),
        DimensionValue::Vw(v) => Val::Vw(v as f32),
        DimensionValue::Vh(v) => Val::Vh(v as f32),
    }
}

struct PreviewTextMeasure {
    text: String,
    font_size: f32,
}

impl PreviewTextMeasure {
    fn char_advance(ch: char, fs: f32) -> f32 {
        if ch.is_whitespace() {
            fs * 0.32
        } else if ch.is_ascii() {
            fs * 0.56
        } else {
            // Wide / CJK glyphs approximate 1em width.
            fs * 0.96
        }
    }

    fn text_width(s: &str, fs: f32) -> f32 {
        s.chars().map(|ch| Self::char_advance(ch, fs)).sum()
    }

    fn measure_for_limit(&self, max_w: Option<f32>) -> Vec2 {
        let fs = if self.font_size.is_finite() {
            self.font_size.clamp(1.0, 1024.0)
        } else {
            32.0
        };
        let line_h = (fs * 1.35).max(1.0);
        let limit = max_w.filter(|w| w.is_finite() && *w > 0.0);

        let mut total_lines = 0usize;
        let mut widest_line = 0.0f32;

        for raw_para in self.text.split('\n') {
            if raw_para.is_empty() {
                total_lines += 1;
                continue;
            }
            let Some(limit_w) = limit else {
                total_lines += 1;
                widest_line = widest_line.max(Self::text_width(raw_para, fs));
                continue;
            };

            let mut cur_w = 0.0f32;
            let mut para_lines = 1usize;
            for token in raw_para.split_inclusive(|c: char| c.is_whitespace()) {
                let token_w = Self::text_width(token, fs);
                if cur_w > 0.0 && cur_w + token_w > limit_w {
                    widest_line = widest_line.max(cur_w);
                    para_lines += 1;
                    cur_w = 0.0;
                }
                if token_w <= limit_w {
                    cur_w += token_w;
                } else {
                    // Break oversized word/CJK run across lines safely without panicking.
                    for ch in token.chars() {
                        let cw = Self::char_advance(ch, fs);
                        if cur_w > 0.0 && cur_w + cw > limit_w {
                            widest_line = widest_line.max(cur_w);
                            para_lines += 1;
                            cur_w = 0.0;
                        }
                        cur_w += cw;
                    }
                }
            }
            widest_line = widest_line.max(cur_w);
            total_lines += para_lines;
        }

        let lines = total_lines.max(1) as f32;
        let measured_w = match limit {
            Some(lim) => widest_line.min(lim).max(1.0),
            None => widest_line.max(1.0),
        };
        Vec2::new(measured_w, (lines * line_h).max(line_h))
    }

    fn min_content_width(&self) -> f32 {
        let fs = if self.font_size.is_finite() {
            self.font_size.clamp(1.0, 1024.0)
        } else {
            32.0
        };
        self.text
            .split_whitespace()
            .map(|word| Self::text_width(word, fs))
            .fold(0.0f32, f32::max)
            .max(Self::char_advance('M', fs))
    }
}

impl Measure for PreviewTextMeasure {
    fn measure(&mut self, measure_args: MeasureArgs<'_>) -> Vec2 {
        let width_limit = measure_args
            .known_width
            .or_else(|| match measure_args.available_width {
                AvailableSpace::Definite(w) => Some(w),
                AvailableSpace::MinContent => Some(self.min_content_width()),
                AvailableSpace::MaxContent => None,
            });
        let measured = self.measure_for_limit(width_limit);
        Vec2::new(
            measure_args.known_width.unwrap_or(measured.x),
            measure_args.known_height.unwrap_or(measured.y),
        )
    }
}

struct PreviewImageMeasure {
    size: Vec2,
}

impl Measure for PreviewImageMeasure {
    fn measure(&mut self, measure_args: MeasureArgs<'_>) -> Vec2 {
        match (measure_args.known_width, measure_args.known_height) {
            (Some(w), Some(h)) => Vec2::new(w, h),
            (Some(w), None) if self.size.x > 0.0 => Vec2::new(w, w * (self.size.y / self.size.x)),
            (None, Some(h)) if self.size.y > 0.0 => Vec2::new(h * (self.size.x / self.size.y), h),
            _ => self.size,
        }
    }
}

fn intrinsic_leaf_measure(node: &UiWidgetNode, env: &UiPreviewEnvironment) -> Option<NodeMeasure> {
    if !node.children.is_empty() && !matches!(node.kind, UiWidgetKind::Text | UiWidgetKind::Image) {
        return None;
    }
    match node.kind {
        UiWidgetKind::Text => {
            let fs = node.font_size.as_ref().map_or(32.0, |f| f.value);
            let sample = node
                .content_literal
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or("Sample Text")
                .to_owned();
            Some(NodeMeasure::Custom(Box::new(PreviewTextMeasure {
                text: sample,
                font_size: fs,
            })))
        }
        UiWidgetKind::Image => {
            let size = node
                .content_literal
                .as_deref()
                .and_then(|id| env.image_sizes.get(id).copied())
                .filter(|s| s.x > 0.0 && s.y > 0.0)
                .unwrap_or(Vec2::new(240.0, 160.0));
            Some(NodeMeasure::Custom(Box::new(PreviewImageMeasure { size })))
        }
        UiWidgetKind::Slider => {
            let size = if node.layout.slider_vertical {
                Vec2::new(48.0, 320.0)
            } else {
                Vec2::new(320.0, 48.0)
            };
            Some(NodeMeasure::Fixed(FixedMeasure { size }))
        }
        UiWidgetKind::Button => Some(NodeMeasure::Fixed(FixedMeasure {
            size: Vec2::new(160.0, 56.0),
        })),
        UiWidgetKind::Progress => Some(NodeMeasure::Fixed(FixedMeasure {
            size: Vec2::new(320.0, 20.0),
        })),
        UiWidgetKind::Toggle => Some(NodeMeasure::Fixed(FixedMeasure {
            size: Vec2::new(96.0, 40.0),
        })),
        UiWidgetKind::Checkbox => Some(NodeMeasure::Fixed(FixedMeasure {
            size: Vec2::new(32.0, 32.0),
        })),
        UiWidgetKind::TextInput => Some(NodeMeasure::Fixed(FixedMeasure {
            size: Vec2::new(360.0, 48.0),
        })),
        UiWidgetKind::Spacer => Some(NodeMeasure::Fixed(FixedMeasure {
            size: Vec2::new(0.0, 0.0),
        })),
        UiWidgetKind::Custom => Some(NodeMeasure::Fixed(FixedMeasure {
            size: Vec2::new(180.0, 48.0),
        })),
        _ => None,
    }
}

/// Returns the weighted main axis if `node` is a non-positioned weighted child inside a
/// flex flow container (`Row` -> `Horizontal`, `Column | ChoiceOptions` -> `Vertical`).
pub fn weighted_main_axis(model: &UiDocumentModel, node: &UiWidgetNode) -> Option<FlowMainAxis> {
    if node.layout.position.is_some() || node.kind.is_control_flow() {
        return None;
    }
    let mut cur = node.parent_id;
    while let Some(pid) = cur {
        let parent = model.nodes.get(pid)?;
        if parent.kind.is_control_flow() {
            cur = parent.parent_id;
            continue;
        }
        if node.layout.has_weight_modifier || effective_child_weight(node, parent.kind).is_some() {
            return match parent.kind {
                UiWidgetKind::Row => Some(FlowMainAxis::Horizontal),
                UiWidgetKind::Column | UiWidgetKind::ChoiceOptions => Some(FlowMainAxis::Vertical),
                _ => None,
            };
        }
        return None;
    }
    None
}

/// Collects direct layout-participating child node IDs, flattening transparent control-flow
/// nodes (`IfBranch`, `ElseBranch`, `LoopBlock`) so their children participate directly in the
/// enclosing Taffy container (matching runtime UI evaluation).
fn collect_taffy_children(nodes: &[UiWidgetNode], children: &[usize], out: &mut Vec<usize>) {
    for &cid in children {
        if nodes[cid].kind.is_control_flow() {
            collect_taffy_children(nodes, &nodes[cid].children, out);
        } else {
            out.push(cid);
        }
    }
}

/// Computes sibling `.weight(w)` normalization factor per RFC P0-1 (`min_weight >= 1.0`).
fn sibling_weight_scale(nodes: &[UiWidgetNode], child_ids: &[usize], parent_kind: UiWidgetKind) -> f32 {
    if !matches!(
        parent_kind,
        UiWidgetKind::Column | UiWidgetKind::Row | UiWidgetKind::ChoiceOptions
    ) {
        return 1.0;
    }
    let mut min_w = f32::INFINITY;
    for &cid in child_ids {
        let child = &nodes[cid];
        if child.layout.position.is_some() {
            continue;
        }
        let w = effective_child_weight(child, parent_kind);
        if let Some(w) = w
            && w > 0.0
        {
            min_w = min_w.min(w);
        }
    }
    if min_w.is_finite() && min_w > 0.0 && min_w < 1.0 {
        1.0 / min_w
    } else {
        1.0
    }
}

fn effective_child_weight(child: &UiWidgetNode, parent_kind: UiWidgetKind) -> Option<f32> {
    if child.layout.position.is_some() {
        return None;
    }
    if !matches!(
        parent_kind,
        UiWidgetKind::Column | UiWidgetKind::Row | UiWidgetKind::ChoiceOptions
    ) {
        return None;
    }
    if let Some(w) = child.layout.weight
        && w > 0.0
    {
        return Some(w);
    }
    if child.layout.has_weight_modifier && child.layout.weight.is_none() {
        return Some(1.0);
    }
    if child.kind == UiWidgetKind::Spacer && child.layout.spacer_fixed_size.is_none() {
        return Some(1.0);
    }
    None
}

fn build_taffy_node(
    widget: &UiWidgetNode,
    is_root: bool,
    parent_kind: Option<UiWidgetKind>,
    weight_scale: f32,
    safe_area_insets: [f32; 4],
) -> Node {
    let l = &widget.layout;
    let mut n = Node::default();

    // Container display mode (RFC §3.4)
    match widget.kind {
        UiWidgetKind::Box => {
            n.display = Display::Grid;
            n.grid_template_columns = vec![GridTrack::auto()];
            n.grid_template_rows = vec![GridTrack::auto()];
            let (ji, ai) = l.content_align.unwrap_or(UiAnchor::TopLeft).to_grid_items();
            n.justify_items = ji;
            n.align_items = ai;
        }
        UiWidgetKind::Column | UiWidgetKind::ChoiceOptions => {
            n.display = Display::Flex;
            n.flex_direction = FlexDirection::Column;
            n.align_items = l.align.unwrap_or(UiAlign::Start).to_align_items();
            n.justify_content = l.justify.unwrap_or(UiJustify::Start).to_justify_content();
            if l.gap > 0.0 {
                n.row_gap = Val::Px(l.gap);
            }
        }
        UiWidgetKind::Row => {
            n.display = Display::Flex;
            n.flex_direction = FlexDirection::Row;
            n.align_items = l.align.unwrap_or(UiAlign::Start).to_align_items();
            n.justify_content = l.justify.unwrap_or(UiJustify::Start).to_justify_content();
            if l.gap > 0.0 {
                n.column_gap = Val::Px(l.gap);
            }
        }
        UiWidgetKind::Grid => {
            let cols = l.grid_columns.max(1);
            n.display = Display::Grid;
            n.grid_template_columns = vec![RepeatedGridTrack::flex(cols, 1.0)];
            if let Some(ca) = l.content_align {
                let (ji, ai) = ca.to_grid_items();
                n.justify_items = ji;
                n.align_items = ai;
            }
            if l.gap > 0.0 {
                n.column_gap = Val::Px(l.gap);
                n.row_gap = Val::Px(l.gap);
            }
        }
        UiWidgetKind::Scroll => {
            n.display = Display::Flex;
            n.flex_direction = match l.scroll_axis {
                UiScrollAxis::Vertical | UiScrollAxis::Both => FlexDirection::Column,
                UiScrollAxis::Horizontal => FlexDirection::Row,
            };
            n.overflow = match l.scroll_axis {
                UiScrollAxis::Vertical => Overflow {
                    x: OverflowAxis::Clip,
                    y: OverflowAxis::Scroll,
                },
                UiScrollAxis::Horizontal => Overflow {
                    x: OverflowAxis::Scroll,
                    y: OverflowAxis::Clip,
                },
                UiScrollAxis::Both => Overflow::scroll(),
            };
        }
        UiWidgetKind::Button => {
            n.display = Display::Grid;
            n.grid_template_columns = vec![GridTrack::auto()];
            n.grid_template_rows = vec![GridTrack::auto()];
            n.justify_items = JustifyItems::Center;
            n.align_items = AlignItems::Center;
        }
        _ => {
            n.display = Display::Flex;
        }
    }

    if l.clip && widget.kind != UiWidgetKind::Scroll {
        n.overflow = Overflow::clip();
    }

    // Default sizing contract (RFC §3.2)
    let default_w = if is_root {
        Val::Percent(100.0)
    } else {
        match widget.kind {
            UiWidgetKind::Grid => Val::Percent(100.0),
            UiWidgetKind::Scroll if l.scroll_axis == UiScrollAxis::Vertical => Val::Percent(100.0),
            UiWidgetKind::Spacer
                if l.spacer_fixed_size.is_some()
                    && matches!(parent_kind, Some(UiWidgetKind::Row)) =>
            {
                Val::Px(l.spacer_fixed_size.unwrap_or(0.0))
            }
            _ => Val::Auto,
        }
    };
    let default_h = if is_root {
        Val::Percent(100.0)
    } else {
        match widget.kind {
            UiWidgetKind::Scroll if l.scroll_axis == UiScrollAxis::Horizontal => {
                Val::Percent(100.0)
            }
            UiWidgetKind::Spacer
                if l.spacer_fixed_size.is_some()
                    && !matches!(parent_kind, Some(UiWidgetKind::Row)) =>
            {
                Val::Px(l.spacer_fixed_size.unwrap_or(0.0))
            }
            _ => Val::Auto,
        }
    };

    n.width = l.width.map(dim_to_val).unwrap_or(default_w);
    n.height = l.height.map(dim_to_val).unwrap_or(default_h);
    if let Some(mw) = l.min_width {
        n.min_width = dim_to_val(mw);
    }
    if let Some(mh) = l.min_height {
        n.min_height = dim_to_val(mh);
    }
    if let Some(xw) = l.max_width {
        n.max_width = dim_to_val(xw);
    }
    if let Some(xh) = l.max_height {
        n.max_height = dim_to_val(xh);
    }
    if let Some(ar) = l.aspect_ratio
        && ar > 0.0
    {
        n.aspect_ratio = Some(ar);
    }

    // Padding & border (border-box).
    // For `Scroll`, padding (and consumed safe-area insets) live on the inner content node,
    // matching runtime two-layer lowering (`materialization.rs:1096-1125`).
    if widget.kind != UiWidgetKind::Scroll {
        let pad_top = (l.padding.top + safe_area_insets[0]).max(0.0);
        let pad_right = (l.padding.right + safe_area_insets[1]).max(0.0);
        let pad_bottom = (l.padding.bottom + safe_area_insets[2]).max(0.0);
        let pad_left = (l.padding.left + safe_area_insets[3]).max(0.0);
        if pad_top != 0.0 || pad_right != 0.0 || pad_bottom != 0.0 || pad_left != 0.0 {
            n.padding = UiRect {
                left: Val::Px(pad_left),
                right: Val::Px(pad_right),
                top: Val::Px(pad_top),
                bottom: Val::Px(pad_bottom),
            };
        }
    }
    if l.border_width > 0.0 {
        n.border = UiRect::all(Val::Px(l.border_width));
    }

    // Parent-contextual placement & flex weighting
    if let Some(pos) = l.position {
        n.position_type = PositionType::Absolute;
        n.left = dim_to_val(pos.x);
        n.top = dim_to_val(pos.y);
    } else if let Some(pk) = parent_kind {
        match pk {
            UiWidgetKind::Box | UiWidgetKind::Button => {
                n.grid_column = GridPlacement::start(1);
                n.grid_row = GridPlacement::start(1);
                if let Some(place) = l.place {
                    let (js, als) = place.to_grid_self();
                    n.justify_self = js;
                    n.align_self = als;
                }
            }
            UiWidgetKind::Grid => {
                if let Some(place) = l.place {
                    let (js, als) = place.to_grid_self();
                    n.justify_self = js;
                    n.align_self = als;
                }
            }
            UiWidgetKind::Column | UiWidgetKind::Row | UiWidgetKind::ChoiceOptions => {
                if let Some(als) = l.align_self {
                    n.align_self = als.to_align_self();
                }
                if let Some(w) = effective_child_weight(widget, pk) {
                    n.flex_grow = w * weight_scale;
                    n.flex_shrink = 1.0;
                    n.flex_basis = Val::Px(0.0);
                    if pk == UiWidgetKind::Row {
                        if l.min_width.is_none() {
                            n.min_width = Val::Px(0.0);
                        }
                    } else if l.min_height.is_none() {
                        n.min_height = Val::Px(0.0);
                    }
                }
            }
            _ => {}
        }
    }

    n
}

fn build_scroll_content_node(widget: &UiWidgetNode, safe_area_insets: [f32; 4]) -> Node {
    let l = &widget.layout;
    let pad_top = (l.padding.top + safe_area_insets[0]).max(0.0);
    let pad_right = (l.padding.right + safe_area_insets[1]).max(0.0);
    let pad_bottom = (l.padding.bottom + safe_area_insets[2]).max(0.0);
    let pad_left = (l.padding.left + safe_area_insets[3]).max(0.0);
    let mut c = Node {
        display: Display::Flex,
        flex_shrink: 0.0,
        padding: UiRect {
            left: Val::Px(pad_left),
            right: Val::Px(pad_right),
            top: Val::Px(pad_top),
            bottom: Val::Px(pad_bottom),
        },
        align_items: l.align.unwrap_or(UiAlign::Start).to_align_items(),
        justify_content: l.justify.unwrap_or(UiJustify::Start).to_justify_content(),
        ..default()
    };
    match l.scroll_axis {
        UiScrollAxis::Vertical => {
            c.flex_direction = FlexDirection::Column;
            c.width = Val::Percent(100.0);
            c.height = Val::Auto;
            if l.gap > 0.0 {
                c.row_gap = Val::Px(l.gap);
            }
        }
        UiScrollAxis::Horizontal => {
            c.flex_direction = FlexDirection::Row;
            c.width = Val::Auto;
            c.height = Val::Percent(100.0);
            if l.gap > 0.0 {
                c.column_gap = Val::Px(l.gap);
            }
        }
        UiScrollAxis::Both => {
            c.flex_direction = FlexDirection::Column;
            c.width = Val::Auto;
            c.height = Val::Auto;
            if l.gap > 0.0 {
                c.row_gap = Val::Px(l.gap);
            }
        }
    }
    c
}

/// Evaluates authoritative Bevy 0.20 / Taffy 0.14 layout for every widget in `nodes`, writing
/// back `resolved_rect`, `containing_block_rect` (border-deducted parent containing block for
/// `.position`), and `sizing_reference_rect` (flow content area / grid track cell for `%` sizing).
pub fn solve_ui_preview_layout(
    nodes: &mut [UiWidgetNode],
    root_ids: &[usize],
    canvas_size: (u32, u32),
) {
    solve_ui_preview_layout_with_env(
        nodes,
        root_ids,
        &UiPreviewEnvironment::from_canvas(canvas_size),
    );
}

/// Evaluates authoritative Bevy 0.20 / Taffy 0.14 layout with explicit design viewport,
/// safe-area insets, and optional known image dimensions.
pub fn solve_ui_preview_layout_with_env(
    nodes: &mut [UiWidgetNode],
    root_ids: &[usize],
    env: &UiPreviewEnvironment,
) {
    let cw = env.canvas_size.0.max(1) as f32;
    let ch = env.canvas_size.1.max(1) as f32;
    let stage_rect = [0.0, 0.0, cw, ch];
    if nodes.is_empty() || root_ids.is_empty() {
        return;
    }

    let mut world = World::new();
    let mut surface = UiSurface::default();
    let layout_ctx = LayoutContext {
        scale_factor: 1.0,
        physical_size: Vec2::new(cw, ch),
        ..LayoutContext::DEFAULT
    };

    // Root stage container representing the logical viewport (`cw × ch`).
    let stage_entity = world.spawn_empty().id();
    let stage_node = Node {
        display: Display::Grid,
        width: Val::Px(cw),
        height: Val::Px(ch),
        grid_template_columns: vec![GridTrack::auto()],
        grid_template_rows: vec![GridTrack::auto()],
        justify_items: JustifyItems::Start,
        align_items: AlignItems::Start,
        ..default()
    };
    surface.upsert_node(&layout_ctx, stage_entity, &stage_node, None);

    // Optional `.viewport(.design)` wrapper region matching `display.rs::sync_design_viewport_regions`.
    let uses_design_viewport = root_ids
        .iter()
        .any(|&id| nodes.get(id).is_some_and(|n| n.layout.viewport_design));
    let (root_parent_entity, root_stage_rect) = if uses_design_viewport {
        let design_w = env.design_size.0.max(1) as f32;
        let design_h = env.design_size.1.max(1) as f32;
        let region_h = cw * (design_h / design_w);
        let region_ent = world.spawn_empty().id();
        let region_node = Node {
            display: Display::Grid,
            width: Val::Percent(100.0),
            height: Val::Vw(100.0 * design_h / design_w),
            grid_template_columns: vec![GridTrack::auto()],
            grid_template_rows: vec![GridTrack::auto()],
            justify_items: JustifyItems::Start,
            align_items: AlignItems::Start,
            grid_column: GridPlacement::start(1),
            grid_row: GridPlacement::start(1),
            ..default()
        };
        surface.upsert_node(&layout_ctx, region_ent, &region_node, None);
        surface.update_children(stage_entity, std::iter::once(region_ent));
        (region_ent, [0.0, 0.0, cw, region_h])
    } else {
        (stage_entity, stage_rect)
    };

    // Map each non-control-flow `UiWidgetNode` to its Taffy entity (and optional inner scroll
    // content entity for two-layer `scroll(axis)`).
    let mut node_entities: Vec<Option<Entity>> = vec![None; nodes.len()];
    let mut scroll_content_entities: Vec<Option<Entity>> = vec![None; nodes.len()];

    #[allow(clippy::too_many_arguments)]
    fn register_subtree(
        world: &mut World,
        surface: &mut UiSurface,
        layout_ctx: &LayoutContext,
        nodes: &[UiWidgetNode],
        node_entities: &mut [Option<Entity>],
        scroll_content_entities: &mut [Option<Entity>],
        env: &UiPreviewEnvironment,
        parent_entity: Entity,
        parent_kind: Option<UiWidgetKind>,
        child_ids: &[usize],
        is_stage_root: bool,
        safe_area_consumed: bool,
    ) {
        let mut flat_children = Vec::new();
        collect_taffy_children(nodes, child_ids, &mut flat_children);
        let weight_scale = parent_kind
            .map(|pk| sibling_weight_scale(nodes, &flat_children, pk))
            .unwrap_or(1.0);

        let mut taffy_child_entities = Vec::with_capacity(flat_children.len());
        for &id in &flat_children {
            let ent = world.spawn_empty().id();
            node_entities[id] = Some(ent);
            let consumes_safe_area = nodes[id].layout.safe_area && !safe_area_consumed;
            let applied_insets = if consumes_safe_area {
                env.safe_area_insets
            } else {
                [0.0; 4]
            };
            let next_safe_area_consumed = safe_area_consumed || consumes_safe_area;

            let mut bevy_node = build_taffy_node(
                &nodes[id],
                is_stage_root,
                parent_kind,
                weight_scale,
                applied_insets,
            );
            if is_stage_root {
                bevy_node.grid_column = GridPlacement::start(1);
                bevy_node.grid_row = GridPlacement::start(1);
            }
            let measure = intrinsic_leaf_measure(&nodes[id], env);
            surface.upsert_node(layout_ctx, ent, &bevy_node, measure);
            taffy_child_entities.push(ent);

            if nodes[id].kind == UiWidgetKind::Scroll {
                // Two-layer `scroll(axis)` lowering (RFC P1-1): Viewport -> Content container.
                let content_ent = world.spawn_empty().id();
                scroll_content_entities[id] = Some(content_ent);
                let content_node = build_scroll_content_node(&nodes[id], applied_insets);
                surface.upsert_node(layout_ctx, content_ent, &content_node, None);
                surface.update_children(ent, std::iter::once(content_ent));
                let inner_kind = match nodes[id].layout.scroll_axis {
                    UiScrollAxis::Vertical | UiScrollAxis::Both => UiWidgetKind::Column,
                    UiScrollAxis::Horizontal => UiWidgetKind::Row,
                };
                register_subtree(
                    world,
                    surface,
                    layout_ctx,
                    nodes,
                    node_entities,
                    scroll_content_entities,
                    env,
                    content_ent,
                    Some(inner_kind),
                    &nodes[id].children,
                    false,
                    next_safe_area_consumed,
                );
            } else if !nodes[id].children.is_empty() {
                register_subtree(
                    world,
                    surface,
                    layout_ctx,
                    nodes,
                    node_entities,
                    scroll_content_entities,
                    env,
                    ent,
                    Some(nodes[id].kind),
                    &nodes[id].children,
                    false,
                    next_safe_area_consumed,
                );
            }
        }
        surface.update_children(parent_entity, taffy_child_entities.into_iter());
    }

    register_subtree(
        &mut world,
        &mut surface,
        &layout_ctx,
        nodes,
        &mut node_entities,
        &mut scroll_content_entities,
        env,
        root_parent_entity,
        None,
        root_ids,
        true,
        false,
    );

    let mut buffer_query_state = world.query::<&mut ComputedTextBlock>();
    let mut buffer_query = buffer_query_state.query_mut(&mut world);
    let mut font_cx = FontCx::default();
    surface.compute_layout(
        stage_entity,
        UVec2::new(env.canvas_size.0.max(1), env.canvas_size.1.max(1)),
        &mut buffer_query,
        &mut font_cx,
    );

    // Read back authoritative Taffy geometry recursively, accumulating parent origin, anchor
    // percentage offset (`Val2::percent(-ax*100, -ay*100)`), pure visual `.offset(x, y)`,
    // border-deducted `containing_block_rect`, and flow/grid `sizing_reference_rect`.
    #[allow(clippy::too_many_arguments)]
    fn read_back_subtree(
        surface: &mut UiSurface,
        nodes: &mut [UiWidgetNode],
        node_entities: &[Option<Entity>],
        scroll_content_entities: &[Option<Entity>],
        child_ids: &[usize],
        parent_origin: Vec2,
        parent_containing_block: [f32; 4],
        parent_content_rect: [f32; 4],
        grid_cell_rects: Option<&HashMap<usize, [f32; 4]>>,
    ) {
        for &id in child_ids {
            if nodes[id].kind.is_control_flow() {
                nodes[id].containing_block_rect = parent_containing_block;
                nodes[id].sizing_reference_rect = parent_content_rect;
                let kids = nodes[id].children.clone();
                read_back_subtree(
                    surface,
                    nodes,
                    node_entities,
                    scroll_content_entities,
                    &kids,
                    parent_origin,
                    parent_containing_block,
                    parent_content_rect,
                    grid_cell_rects,
                );
                // Union bounding box of laid-out children for control-flow indicator frame.
                let mut min_x = f32::INFINITY;
                let mut min_y = f32::INFINITY;
                let mut max_x = f32::NEG_INFINITY;
                let mut max_y = f32::NEG_INFINITY;
                for &cid in &kids {
                    let r = nodes[cid].resolved_rect;
                    min_x = min_x.min(r[0]);
                    min_y = min_y.min(r[1]);
                    max_x = max_x.max(r[0] + r[2]);
                    max_y = max_y.max(r[1] + r[3]);
                }
                if min_x.is_finite() && min_y.is_finite() && max_x > min_x && max_y > min_y {
                    nodes[id].resolved_rect = [min_x, min_y, max_x - min_x, max_y - min_y];
                } else {
                    nodes[id].resolved_rect = [
                        parent_containing_block[0],
                        parent_containing_block[1],
                        parent_containing_block[2].min(320.0).max(64.0),
                        56.0,
                    ];
                }
                continue;
            }

            let Some(ent) = node_entities[id] else {
                continue;
            };
            let Ok((layout, _unrounded)) = surface.get_layout(ent, true) else {
                continue;
            };

            let w = layout.size.width;
            let h = layout.size.height;
            let mut abs_x = parent_origin.x + layout.location.x;
            let mut abs_y = parent_origin.y + layout.location.y;

            // Apply `.position(anchor:)` self-percentage shift (`Val2::percent(-ax*100, -ay*100)`).
            if let Some(pos) = nodes[id].layout.position {
                let (ax, ay) = pos.anchor.fraction();
                abs_x -= ax * w;
                abs_y -= ay * h;
            }
            // Apply pure visual `.offset(x, y)`.
            abs_x += nodes[id].layout.offset[0];
            abs_y += nodes[id].layout.offset[1];

            nodes[id].resolved_rect = [abs_x, abs_y, w, h];
            nodes[id].containing_block_rect = parent_containing_block;
            nodes[id].sizing_reference_rect = if nodes[id].layout.position.is_some() {
                parent_containing_block
            } else if let Some(cell) = grid_cell_rects.and_then(|map| map.get(&id).copied()) {
                cell
            } else {
                parent_content_rect
            };

            // Compute border-deducted containing block (for absolute `.position` children)
            // and border+padding-deducted content rect (for flow `%` sizing children).
            let cb_x = abs_x + layout.border.left;
            let cb_y = abs_y + layout.border.top;
            let cb_w = (w - layout.border.left - layout.border.right).max(0.0);
            let cb_h = (h - layout.border.top - layout.border.bottom).max(0.0);
            let content_x = cb_x + layout.padding.left;
            let content_y = cb_y + layout.padding.top;
            let content_w = (cb_w - layout.padding.left - layout.padding.right).max(0.0);
            let content_h = (cb_h - layout.padding.top - layout.padding.bottom).max(0.0);

            let mut child_origin = Vec2::new(abs_x, abs_y);
            let mut child_cb = [cb_x, cb_y, cb_w, cb_h];
            let mut child_content = [content_x, content_y, content_w, content_h];

            if let Some(content_ent) = scroll_content_entities[id]
                && let Ok((c_layout, _)) = surface.get_layout(content_ent, true)
            {
                child_origin.x += c_layout.location.x;
                child_origin.y += c_layout.location.y;
                let sc_cb_x = child_origin.x + c_layout.border.left;
                let sc_cb_y = child_origin.y + c_layout.border.top;
                let sc_cb_w =
                    (c_layout.size.width - c_layout.border.left - c_layout.border.right).max(0.0);
                let sc_cb_h =
                    (c_layout.size.height - c_layout.border.top - c_layout.border.bottom).max(0.0);
                child_cb = [sc_cb_x, sc_cb_y, sc_cb_w, sc_cb_h];
                child_content = [
                    sc_cb_x + c_layout.padding.left,
                    sc_cb_y + c_layout.padding.top,
                    (sc_cb_w - c_layout.padding.left - c_layout.padding.right).max(0.0),
                    (sc_cb_h - c_layout.padding.top - c_layout.padding.bottom).max(0.0),
                ];
            }

            // Compute resolved per-child track rectangles when this container is a CSS Grid.
            let child_grid_cells = if nodes[id].kind == UiWidgetKind::Grid {
                let cols = nodes[id].layout.grid_columns.max(1) as usize;
                let gap = nodes[id].layout.gap.max(0.0);
                let track_w = ((child_content[2] - gap * (cols.saturating_sub(1) as f32)).max(0.0))
                    / (cols as f32);
                let mut flat_kids = Vec::new();
                collect_taffy_children(nodes, &nodes[id].children, &mut flat_kids);
                let flow_kids: Vec<usize> = flat_kids
                    .into_iter()
                    .filter(|&cid| nodes[cid].layout.position.is_none())
                    .collect();
                let num_rows = flow_kids.len().div_ceil(cols).max(1);
                let mut row_heights = vec![0.0f32; num_rows];
                let mut row_exact_track_h = vec![None::<f32>; num_rows];
                let mut row_has_definite_non_pct = vec![false; num_rows];
                let mut row_has_ambiguous_pct = vec![false; num_rows];
                for (flow_idx, &cid) in flow_kids.iter().enumerate() {
                    let r = flow_idx / cols;
                    if let Some(c_ent) = node_entities[cid]
                        && let Ok((c_lay, _)) = surface.get_layout(c_ent, true)
                    {
                        let child_layout = &nodes[cid].layout;
                        if let Some(DimensionValue::Pct(pct)) = child_layout.height {
                            if pct > 0.0
                                && c_lay.size.height > 0.0
                                && child_layout.min_height.is_none()
                                && child_layout.max_height.is_none()
                            {
                                let implied_track = c_lay.size.height * 100.0 / (pct as f32);
                                row_exact_track_h[r] = Some(
                                    row_exact_track_h[r]
                                        .map_or(implied_track, |prev| prev.max(implied_track)),
                                );
                                row_heights[r] = row_heights[r].max(implied_track);
                            } else {
                                row_has_ambiguous_pct[r] = true;
                            }
                        } else {
                            if c_lay.size.height > 0.0 {
                                row_has_definite_non_pct[r] = true;
                            }
                            row_heights[r] = row_heights[r].max(c_lay.size.height);
                        }
                    }
                }
                // Taffy distributes excess definite grid height equally across implicit `auto`
                // rows (`align-content: stretch` default). Only apply stretch distribution when
                // rows do not already have an exact inferred track height from a percentage child.
                let total_gaps = gap * (num_rows.saturating_sub(1) as f32);
                let available_h = (child_content[3] - total_gaps).max(0.0);
                if num_rows == 1 && available_h > 0.0 {
                    row_heights[0] = row_heights[0].max(available_h);
                } else if num_rows > 1 && available_h > 0.0 {
                    let sum_h: f32 = row_heights.iter().sum();
                    if sum_h < available_h {
                        let extra_per_row = (available_h - sum_h) / (num_rows as f32);
                        for r in 0..num_rows {
                            if row_exact_track_h[r].is_none() {
                                row_heights[r] += extra_per_row;
                            }
                        }
                    }
                }
                let mut map = HashMap::with_capacity(flow_kids.len());
                let mut cur_y = child_content[1];
                for r in 0..num_rows {
                    let resolved_rh = row_exact_track_h[r].unwrap_or(row_heights[r]);
                    // If a multi-row auto grid row has a clamped/indefinite percentage child and
                    // no definite non-pct sibling or grid height, report 0.0 so percentage height
                    // writeback declines rather than guessing from the child's own height.
                    let track_h = if row_exact_track_h[r].is_none()
                        && row_has_ambiguous_pct[r]
                        && !row_has_definite_non_pct[r]
                        && available_h <= 0.0
                    {
                        0.0
                    } else {
                        resolved_rh
                    };
                    for c in 0..cols {
                        let idx = r * cols + c;
                        let Some(&cid) = flow_kids.get(idx) else {
                            break;
                        };
                        let cell_x = child_content[0] + (c as f32) * (track_w + gap);
                        map.insert(cid, [cell_x, cur_y, track_w, track_h]);
                    }
                    cur_y += resolved_rh + gap;
                }
                Some(map)
            } else {
                None
            };

            let kids = nodes[id].children.clone();
            read_back_subtree(
                surface,
                nodes,
                node_entities,
                scroll_content_entities,
                &kids,
                child_origin,
                child_cb,
                child_content,
                child_grid_cells.as_ref(),
            );
        }
    }

    let roots = root_ids.to_vec();
    read_back_subtree(
        &mut surface,
        nodes,
        &node_entities,
        &scroll_content_entities,
        &roots,
        Vec2::ZERO,
        root_stage_rect,
        root_stage_rect,
        None,
    );
}

// ---------------------------------------------------------------------------
// Single-Source-of-Truth `HksSourceBackend` Canvas Edits (RFC P0 #7)
// ---------------------------------------------------------------------------

fn px_to_dimension_preserving_unit(
    px_val: f32,
    unit: DimensionUnit,
    containing_extent: f32,
    viewport_w: f32,
    viewport_h: f32,
    allow_negative: bool,
) -> DimensionValue {
    let clamped_px = if allow_negative {
        px_val
    } else {
        px_val.max(0.0)
    };
    let round2 = |v: f64| (v * 100.0).round() / 100.0;
    match unit {
        DimensionUnit::Pct => {
            let pct = if containing_extent > 1.0 {
                f64::from(clamped_px) / f64::from(containing_extent) * 100.0
            } else {
                0.0
            };
            DimensionValue::Pct(round2(pct))
        }
        DimensionUnit::Vw => {
            let vw = if viewport_w > 1.0 {
                f64::from(clamped_px) / f64::from(viewport_w) * 100.0
            } else {
                0.0
            };
            DimensionValue::Vw(round2(vw))
        }
        DimensionUnit::Vh => {
            let vh = if viewport_h > 1.0 {
                f64::from(clamped_px) / f64::from(viewport_h) * 100.0
            } else {
                0.0
            };
            DimensionValue::Vh(round2(vh))
        }
        DimensionUnit::Px | DimensionUnit::Fit | DimensionUnit::Fill => {
            DimensionValue::Px(f64::from(clamped_px.round()))
        }
    }
}

fn build_temp_hks_session(
    doc_path: &str,
    source: &str,
    env: &UiPreviewEnvironment,
    entry_name: Option<&str>,
) -> Result<(EditorProject, PropertySession, UiDocumentModel), String> {
    let mut project = EditorProject::load_embedded_demo();
    project.documents.clear();
    project.canvas_size = env.design_size;
    project.documents.insert(
        doc_path.to_owned(),
        ScriptDocument::from_source_lazy(doc_path.to_owned(), source.to_owned(), true),
    );
    let model = super::ui_document::parse_ui_document_entry_with_env(source, env, entry_name);
    if let Some(want) = entry_name
        && model.outline.active_entry_name.as_deref() != Some(want)
    {
        return Err(format!(
            "active UI entry `{want}` not found in `{doc_path}` (resolved `{:?}`)",
            model.outline.active_entry_name
        ));
    }
    let doc_bundle = harvest_ui_document_schema_bundle(source, &model.outline);
    let mut session = PropertySession::new();
    session.register_schema_bundle(ui_universal_schema_bundle().clone());
    session.register_schema_bundle(doc_bundle);
    Ok((project, session, model))
}

fn resolve_widget_target(node: &UiWidgetNode) -> TargetId {
    TargetId::hks_invocation(
        CallableKey::global(ScriptDomain::Ui, node.callee_name.clone()),
        node.invocation_span.clone(),
    )
}

fn find_matching_node_by_id<'a>(
    model: &'a UiDocumentModel,
    node_id: usize,
) -> Option<&'a UiWidgetNode> {
    model.node(node_id)
}

fn verify_widget_identity(
    node: &UiWidgetNode,
    expected_identity: Option<(&str, &Range<usize>)>,
) -> Result<(), String> {
    if let Some((expected_callee, expected_span)) = expected_identity {
        if node.callee_name != expected_callee || &node.invocation_span != expected_span {
            return Err(format!(
                "widget invocation identity mismatch: expected `{expected_callee}` at {:?}, got `{}` at {:?}",
                expected_span, node.callee_name, node.invocation_span
            ));
        }
    }
    Ok(())
}

fn reparse_node_for_entry(
    project: &EditorProject,
    doc_path: &str,
    fallback_source: &str,
    env: &UiPreviewEnvironment,
    effective_entry: Option<&str>,
    node_id: usize,
    expected_callee: &str,
) -> Result<UiWidgetNode, String> {
    let mid_src = project
        .documents
        .get(doc_path)
        .map(|d| d.source.clone())
        .unwrap_or_else(|| fallback_source.to_owned());
    let mid_model =
        super::ui_document::parse_ui_document_entry_with_env(&mid_src, env, effective_entry);
    if let Some(want) = effective_entry
        && mid_model.outline.active_entry_name.as_deref() != Some(want)
    {
        return Err(format!("active UI entry `{want}` lost after edit"));
    }
    let mid_node = find_matching_node_by_id(&mid_model, node_id)
        .ok_or_else(|| "widget node lost after edit".to_owned())?;
    if mid_node.callee_name != expected_callee {
        return Err(format!(
            "widget callee changed unexpectedly after edit: expected `{expected_callee}`, got `{}`",
            mid_node.callee_name
        ));
    }
    Ok(mid_node.clone())
}

/// Applies an absolute-position drag move to an **already-positioned** widget through
/// `HksSourceBackend`, compensating for `anchor` and preserving each axis's unit (`Px`/`Pct`/`Vw`/`Vh`)
/// and raw spelling. NEVER inserts or mutates any sizing modifier (RFC Release Gate #18).
pub fn apply_canvas_move_via_hks(
    source: &str,
    doc_path: &str,
    node_id: usize,
    canvas_size: (u32, u32),
    new_x: f32,
    new_y: f32,
) -> Result<String, String> {
    apply_canvas_move_via_hks_in_entry(
        source,
        doc_path,
        None,
        node_id,
        None,
        canvas_size,
        new_x,
        new_y,
    )
}

/// Entry-scoped variant of [`apply_canvas_move_via_hks`] that targets `entry_name` explicitly and
/// verifies the original widget invocation identity before mutating source.
#[allow(clippy::too_many_arguments)]
pub fn apply_canvas_move_via_hks_in_entry(
    source: &str,
    doc_path: &str,
    entry_name: Option<&str>,
    node_id: usize,
    expected_identity: Option<(&str, &Range<usize>)>,
    canvas_size: (u32, u32),
    new_x: f32,
    new_y: f32,
) -> Result<String, String> {
    let env = UiPreviewEnvironment::from_canvas(canvas_size);
    apply_canvas_move_via_hks_in_entry_with_env(
        source,
        doc_path,
        entry_name,
        node_id,
        expected_identity,
        &env,
        new_x,
        new_y,
    )
}

/// Environment-aware variant of [`apply_canvas_move_via_hks_in_entry`].
#[allow(clippy::too_many_arguments)]
pub fn apply_canvas_move_via_hks_in_entry_with_env(
    source: &str,
    doc_path: &str,
    entry_name: Option<&str>,
    node_id: usize,
    expected_identity: Option<(&str, &Range<usize>)>,
    env: &UiPreviewEnvironment,
    new_x: f32,
    new_y: f32,
) -> Result<String, String> {
    let (mut project, mut session, model) =
        build_temp_hks_session(doc_path, source, env, entry_name)?;
    let effective_entry = model.outline.active_entry_name.clone();
    let node = find_matching_node_by_id(&model, node_id)
        .ok_or_else(|| "widget node not found".to_owned())?
        .clone();
    verify_widget_identity(&node, expected_identity)?;
    let Some(pos_owner) = node.effective_owners.position.clone() else {
        // Flow children MUST NEVER silently gain `.position(...)` on drag!
        return Ok(source.to_owned());
    };

    let cb = node.containing_block_rect;
    let cw = env.canvas_size.0.max(1) as f32;
    let ch = env.canvas_size.1.max(1) as f32;
    let (ax, ay) = pos_owner.anchor.fraction();
    let anchor_x_px = (new_x - node.layout.offset[0] + ax * node.resolved_rect[2]) - cb[0];
    let anchor_y_px = (new_y - node.layout.offset[1] + ay * node.resolved_rect[3]) - cb[1];

    let x_dim =
        px_to_dimension_preserving_unit(anchor_x_px, pos_owner.x_unit, cb[2], cw, ch, true);
    let y_dim =
        px_to_dimension_preserving_unit(anchor_y_px, pos_owner.y_unit, cb[3], cw, ch, true);

    let x_schema = PropertySchema::dimension_position("x");
    let y_schema = PropertySchema::dimension_position("y");

    let x_occ = pos_owner.x_occurrence.unwrap_or(pos_owner.last_occurrence);
    // 1. Write `x` via HksSourceBackend targeting the exact effective `.position` occurrence
    let target_x = resolve_widget_target(&node);
    let addr_x = PropertyAddress::new(
        DocumentId::new(doc_path),
        target_x,
        PropertyPath::new(vec![
            PathSegment::ModifierOccurrence {
                method: "position".into(),
                occurrence: x_occ,
                stable_id: None,
            },
            PathSegment::Field("x".into()),
        ]),
    );
    session
        .commit(
            &mut project,
            &addr_x,
            &x_schema,
            LeafWrite::SetLiteral(PropertyLiteral::Dimension(x_dim)),
            None,
            None,
        )
        .map_err(|e| format!("{e:?}"))?;

    // 2. Re-parse the SAME entry to obtain fresh invocation span and write `y`
    let mid_node = reparse_node_for_entry(
        &project,
        doc_path,
        source,
        env,
        effective_entry.as_deref(),
        node_id,
        &node.callee_name,
    )?;
    let mid_pos_owner = mid_node
        .effective_owners
        .position
        .as_ref()
        .unwrap_or(&pos_owner);
    let y_occ = mid_pos_owner
        .y_occurrence
        .unwrap_or(mid_pos_owner.last_occurrence);
    let target_y = resolve_widget_target(&mid_node);
    let addr_y = PropertyAddress::new(
        DocumentId::new(doc_path),
        target_y,
        PropertyPath::new(vec![
            PathSegment::ModifierOccurrence {
                method: "position".into(),
                occurrence: y_occ,
                stable_id: None,
            },
            PathSegment::Field("y".into()),
        ]),
    );
    session
        .commit(
            &mut project,
            &addr_y,
            &y_schema,
            LeafWrite::SetLiteral(PropertyLiteral::Dimension(y_dim)),
            None,
            None,
        )
        .map_err(|e| format!("{e:?}"))?;

    Ok(project
        .documents
        .get(doc_path)
        .map(|d| d.source.clone())
        .unwrap_or_else(|| source.to_owned()))
}

/// Explicitly converts a flow-laid-out widget to absolute placement (`.position(x, y)`) at its
/// current authoritative Taffy position relative to its containing block, via `HksSourceBackend`.
pub fn convert_widget_to_absolute_placement(
    source: &str,
    doc_path: &str,
    node_id: usize,
    canvas_size: (u32, u32),
) -> Result<String, String> {
    convert_widget_to_absolute_placement_in_entry(
        source,
        doc_path,
        None,
        node_id,
        None,
        canvas_size,
    )
}

/// Entry-scoped variant of [`convert_widget_to_absolute_placement`].
pub fn convert_widget_to_absolute_placement_in_entry(
    source: &str,
    doc_path: &str,
    entry_name: Option<&str>,
    node_id: usize,
    expected_identity: Option<(&str, &Range<usize>)>,
    canvas_size: (u32, u32),
) -> Result<String, String> {
    let env = UiPreviewEnvironment::from_canvas(canvas_size);
    convert_widget_to_absolute_placement_in_entry_with_env(
        source,
        doc_path,
        entry_name,
        node_id,
        expected_identity,
        &env,
    )
}

/// Environment-aware variant of [`convert_widget_to_absolute_placement_in_entry`].
pub fn convert_widget_to_absolute_placement_in_entry_with_env(
    source: &str,
    doc_path: &str,
    entry_name: Option<&str>,
    node_id: usize,
    expected_identity: Option<(&str, &Range<usize>)>,
    env: &UiPreviewEnvironment,
) -> Result<String, String> {
    let (mut project, mut session, model) =
        build_temp_hks_session(doc_path, source, env, entry_name)?;
    let effective_entry = model.outline.active_entry_name.clone();
    let node = find_matching_node_by_id(&model, node_id)
        .ok_or_else(|| "widget node not found".to_owned())?
        .clone();
    verify_widget_identity(&node, expected_identity)?;
    if node.kind.is_control_flow() || node.effective_owners.position.is_some() {
        return Ok(source.to_owned());
    }

    let cb = node.containing_block_rect;
    let rel_x = (node.resolved_rect[0] - cb[0]).round();
    let rel_y = (node.resolved_rect[1] - cb[1]).round();

    let x_schema = PropertySchema::dimension_position("x");
    let y_schema = PropertySchema::dimension_position("y");

    let target_x = resolve_widget_target(&node);
    let addr_x = PropertyAddress::new(
        DocumentId::new(doc_path),
        target_x,
        PropertyPath::new(vec![
            PathSegment::Modifier("position".into()),
            PathSegment::Field("x".into()),
        ]),
    );
    session
        .commit(
            &mut project,
            &addr_x,
            &x_schema,
            LeafWrite::SetLiteral(PropertyLiteral::dim_px(f64::from(rel_x))),
            None,
            None,
        )
        .map_err(|e| format!("{e:?}"))?;

    let mid_node = reparse_node_for_entry(
        &project,
        doc_path,
        source,
        env,
        effective_entry.as_deref(),
        node_id,
        &node.callee_name,
    )?;
    let target_y = resolve_widget_target(&mid_node);
    let addr_y = PropertyAddress::new(
        DocumentId::new(doc_path),
        target_y,
        PropertyPath::new(vec![
            PathSegment::Modifier("position".into()),
            PathSegment::Field("y".into()),
        ]),
    );
    session
        .commit(
            &mut project,
            &addr_y,
            &y_schema,
            LeafWrite::SetLiteral(PropertyLiteral::dim_px(f64::from(rel_y))),
            None,
            None,
        )
        .map_err(|e| format!("{e:?}"))?;

    Ok(project
        .documents
        .get(doc_path)
        .map(|d| d.source.clone())
        .unwrap_or_else(|| source.to_owned()))
}

fn optional_size_dimension_schema(param_name: &str) -> PropertySchema {
    let inner = PropertySchema::dimension_size(param_name);
    let mut schema = PropertySchema::new(param_name, ValueDomain::Optional(Box::new(inner)));
    schema.subtype = PropertySubType::Dimension(DimensionConstraints::size());
    schema
}

/// Removes any shorthand modifier (`.fillWidth()`, `.fillHeight()`, `.fill()`, `.fit()`) currently
/// owning `axis_is_width` on `cur_node`, preserving the untouched sibling axis if a dual-axis
/// shorthand (`.fill()` / `.fit()`) is removed while only one axis is being edited.
#[allow(clippy::too_many_arguments)]
fn clear_shorthand_owner_for_axis(
    project: &mut EditorProject,
    session: &mut PropertySession,
    doc_path: &str,
    fallback_source: &str,
    env: &UiPreviewEnvironment,
    effective_entry: Option<&str>,
    node_id: usize,
    cur_node: &mut UiWidgetNode,
    axis_is_width: bool,
    editing_both_axes: bool,
) -> Result<(), String> {
    let mut guard = 0usize;
    while guard < 8 {
        guard += 1;
        let owner = if axis_is_width {
            cur_node.effective_owners.width.clone()
        } else {
            cur_node.effective_owners.height.clone()
        };
        let Some(AxisPropertyOwner {
            kind: SizeAxisOwnerKind::ShorthandModifier(shorthand),
            occurrence,
            call_span,
            ..
        }) = owner
        else {
            break;
        };

        // Check whether the untouched opposite axis is effectively owned by THIS exact removed
        // dual-axis shorthand (R2-P2-6): e.g. on `.fill().height(40)`, resizing width removes
        // `.fill()` without reinserting `.fillHeight()` because `.height(40)` owns height!
        let other_owner_before = if axis_is_width {
            cur_node.effective_owners.height.as_ref()
        } else {
            cur_node.effective_owners.width.as_ref()
        };
        let other_owned_by_same_shorthand = other_owner_before.is_some_and(|other| {
            other.kind == SizeAxisOwnerKind::ShorthandModifier(shorthand)
                && other.occurrence == occurrence
                && other.call_span == call_span
        });

        let target = resolve_widget_target(cur_node);
        let del_addr = PropertyAddress::new(
            DocumentId::new(doc_path),
            target,
            PropertyPath::new(vec![PathSegment::ModifierOccurrence {
                method: shorthand.to_owned(),
                occurrence,
                stable_id: None,
            }]),
        );
        let bool_schema = PropertySchema::new(shorthand, ValueDomain::Bool);
        session
            .commit(
                project,
                &del_addr,
                &bool_schema,
                LeafWrite::SetLiteral(PropertyLiteral::Bool(false)),
                None,
                None,
            )
            .map_err(|e| format!("{e:?}"))?;

        *cur_node = reparse_node_for_entry(
            project,
            doc_path,
            fallback_source,
            env,
            effective_entry,
            node_id,
            &cur_node.callee_name,
        )?;

        if !editing_both_axes && other_owned_by_same_shorthand {
            match shorthand {
                "fill" => {
                    let keep_method = if axis_is_width {
                        "fillHeight"
                    } else {
                        "fillWidth"
                    };
                    let keep_addr = PropertyAddress::new(
                        DocumentId::new(doc_path),
                        resolve_widget_target(cur_node),
                        PropertyPath::modifier(keep_method),
                    );
                    session
                        .commit(
                            project,
                            &keep_addr,
                            &PropertySchema::new(keep_method, ValueDomain::Bool),
                            LeafWrite::SetLiteral(PropertyLiteral::Bool(true)),
                            None,
                            None,
                        )
                        .map_err(|e| format!("{e:?}"))?;
                    *cur_node = reparse_node_for_entry(
                        project,
                        doc_path,
                        fallback_source,
                        env,
                        effective_entry,
                        node_id,
                        &cur_node.callee_name,
                    )?;
                }
                "fit" => {
                    let keep_method = if axis_is_width { "height" } else { "width" };
                    let keep_addr = PropertyAddress::new(
                        DocumentId::new(doc_path),
                        resolve_widget_target(cur_node),
                        PropertyPath::modifier(keep_method),
                    );
                    session
                        .commit(
                            project,
                            &keep_addr,
                            &PropertySchema::dimension_size("value"),
                            LeafWrite::SetLiteral(PropertyLiteral::Dimension(
                                DimensionValue::Fit,
                            )),
                            None,
                            None,
                        )
                        .map_err(|e| format!("{e:?}"))?;
                    *cur_node = reparse_node_for_entry(
                        project,
                        doc_path,
                        fallback_source,
                        env,
                        effective_entry,
                        node_id,
                        &cur_node.callee_name,
                    )?;
                }
                _ => {}
            }
        }
    }
    Ok(())
}

/// Applies a corner-resize drag to `node_id` through `HksSourceBackend` + `EffectivePropertyOwners`:
/// - Updates ONLY width/height (NEVER inserts or modifies `.position`).
/// - Targets the true last-write-wins owner for each axis independently by occurrence index.
/// - Protects weighted flow main axes (never injects explicit main-axis px alongside `.weight`).
/// - Preserves each axis's unit (`Px`/`Pct`/`Vw`/`Vh`) and raw spelling.
pub fn apply_canvas_resize_via_hks(
    source: &str,
    doc_path: &str,
    node_id: usize,
    canvas_size: (u32, u32),
    new_w: f32,
    new_h: f32,
) -> Result<String, String> {
    let model = super::ui_document::parse_ui_document(source, canvas_size);
    let node = find_matching_node_by_id(&model, node_id)
        .ok_or_else(|| "widget node not found".to_owned())?;
    let w_changed = (new_w - node.resolved_rect[2]).abs() >= 0.5;
    let h_changed = (new_h - node.resolved_rect[3]).abs() >= 0.5;
    let req_w = if w_changed || !h_changed {
        Some(new_w)
    } else {
        None
    };
    let req_h = if h_changed || !w_changed {
        Some(new_h)
    } else {
        None
    };
    apply_canvas_resize_via_hks_in_entry(
        source,
        doc_path,
        None,
        node_id,
        None,
        canvas_size,
        req_w,
        req_h,
    )
}

/// Entry-scoped, per-axis variant of [`apply_canvas_resize_via_hks`].
/// Pass `Some(val)` ONLY for axes that were actually resized; weighted main axes are always
/// protected so invalid `.width(...).weight(...)` / `.height(...).weight(...)` HKS is never emitted.
#[allow(clippy::too_many_arguments)]
pub fn apply_canvas_resize_via_hks_in_entry(
    source: &str,
    doc_path: &str,
    entry_name: Option<&str>,
    node_id: usize,
    expected_identity: Option<(&str, &Range<usize>)>,
    canvas_size: (u32, u32),
    new_w: Option<f32>,
    new_h: Option<f32>,
) -> Result<String, String> {
    let env = UiPreviewEnvironment::from_canvas(canvas_size);
    apply_canvas_resize_via_hks_in_entry_with_env(
        source,
        doc_path,
        entry_name,
        node_id,
        expected_identity,
        &env,
        new_w,
        new_h,
    )
}

/// Environment-aware variant of [`apply_canvas_resize_via_hks_in_entry`].
#[allow(clippy::too_many_arguments)]
pub fn apply_canvas_resize_via_hks_in_entry_with_env(
    source: &str,
    doc_path: &str,
    entry_name: Option<&str>,
    node_id: usize,
    expected_identity: Option<(&str, &Range<usize>)>,
    env: &UiPreviewEnvironment,
    new_w: Option<f32>,
    new_h: Option<f32>,
) -> Result<String, String> {
    let (mut project, mut session, model) =
        build_temp_hks_session(doc_path, source, env, entry_name)?;
    let effective_entry = model.outline.active_entry_name.clone();
    let mut cur_node = find_matching_node_by_id(&model, node_id)
        .ok_or_else(|| "widget node not found".to_owned())?
        .clone();
    verify_widget_identity(&cur_node, expected_identity)?;
    if cur_node.kind.is_control_flow() {
        return Ok(source.to_owned());
    }

    // Protect weighted flow main axis (P1-13 / R2-P1-6): never inject explicit main-axis size
    // alongside `.weight(...)`, including expression-valued weights.
    let weighted_axis = weighted_main_axis(&model, &cur_node);
    let commit_w = match weighted_axis {
        Some(FlowMainAxis::Horizontal) => None,
        _ => new_w.map(|w| w.max(8.0)),
    };
    let commit_h = match weighted_axis {
        Some(FlowMainAxis::Vertical) => None,
        _ => new_h.map(|h| h.max(8.0)),
    };
    if commit_w.is_none() && commit_h.is_none() {
        return Ok(source.to_owned());
    }

    let sizing_ref = cur_node.sizing_reference_rect;
    let cw = env.canvas_size.0.max(1) as f32;
    let ch = env.canvas_size.1.max(1) as f32;
    let editing_both_axes = commit_w.is_some() && commit_h.is_some();

    let w_unit = cur_node
        .effective_owners
        .width
        .as_ref()
        .map(|o| o.unit)
        .filter(|u| u.takes_number())
        .unwrap_or(DimensionUnit::Px);
    let h_unit = cur_node
        .effective_owners
        .height
        .as_ref()
        .map(|o| o.unit)
        .filter(|u| u.takes_number())
        .unwrap_or(DimensionUnit::Px);

    if commit_w.is_some() && w_unit == DimensionUnit::Pct && sizing_ref[2] <= 0.0 {
        return Err("ambiguous percentage width reference".to_owned());
    }
    if commit_h.is_some() && h_unit == DimensionUnit::Pct && sizing_ref[3] <= 0.0 {
        return Err("ambiguous percentage height reference".to_owned());
    }

    let w_dim = commit_w
        .map(|w| px_to_dimension_preserving_unit(w, w_unit, sizing_ref[2], cw, ch, false));
    let h_dim = commit_h
        .map(|h| px_to_dimension_preserving_unit(h, h_unit, sizing_ref[3], cw, ch, false));

    // Clear shorthand owners (`.fillWidth()`, `.fillHeight()`, `.fill()`, `.fit()`) on edited axes
    // so we never mutate an earlier shadowed `.width(...)` / `.height(...)` / `.size(...)`.
    if w_dim.is_some() {
        clear_shorthand_owner_for_axis(
            &mut project,
            &mut session,
            doc_path,
            source,
            env,
            effective_entry.as_deref(),
            node_id,
            &mut cur_node,
            true,
            editing_both_axes,
        )?;
    }
    if h_dim.is_some() {
        clear_shorthand_owner_for_axis(
            &mut project,
            &mut session,
            doc_path,
            source,
            env,
            effective_entry.as_deref(),
            node_id,
            &mut cur_node,
            false,
            editing_both_axes,
        )?;
    }

    // When resizing BOTH axes and neither axis has an owner, write both into a single `.size(width:, height:)`.
    let write_both_to_new_size = editing_both_axes
        && cur_node.effective_owners.width.is_none()
        && cur_node.effective_owners.height.is_none();

    if let Some(dim) = w_dim {
        let (w_path, w_schema) = if write_both_to_new_size {
            (
                PropertyPath::new(vec![
                    PathSegment::Modifier("size".into()),
                    PathSegment::Field("width".into()),
                ]),
                optional_size_dimension_schema("width"),
            )
        } else {
            match cur_node.effective_owners.width.as_ref() {
                Some(AxisPropertyOwner {
                    kind: SizeAxisOwnerKind::SizeModifierParam,
                    occurrence,
                    ..
                }) => (
                    PropertyPath::new(vec![
                        PathSegment::ModifierOccurrence {
                            method: "size".into(),
                            occurrence: *occurrence,
                            stable_id: None,
                        },
                        PathSegment::Field("width".into()),
                    ]),
                    optional_size_dimension_schema("width"),
                ),
                Some(AxisPropertyOwner {
                    kind: SizeAxisOwnerKind::SingleModifier,
                    occurrence,
                    ..
                }) => (
                    PropertyPath::new(vec![PathSegment::ModifierOccurrence {
                        method: "width".into(),
                        occurrence: *occurrence,
                        stable_id: None,
                    }]),
                    PropertySchema::dimension_size("value"),
                ),
                _ => (
                    PropertyPath::modifier("width"),
                    PropertySchema::dimension_size("value"),
                ),
            }
        };

        let addr_w = PropertyAddress::new(
            DocumentId::new(doc_path),
            resolve_widget_target(&cur_node),
            w_path,
        );
        session
            .commit(
                &mut project,
                &addr_w,
                &w_schema,
                LeafWrite::SetLiteral(PropertyLiteral::Dimension(dim)),
                None,
                None,
            )
            .map_err(|e| format!("{e:?}"))?;

        if h_dim.is_some() {
            cur_node = reparse_node_for_entry(
                &project,
                doc_path,
                source,
                env,
                effective_entry.as_deref(),
                node_id,
                &cur_node.callee_name,
            )?;
        }
    }

    if let Some(dim) = h_dim {
        let (h_path, h_schema) = if write_both_to_new_size {
            // Pair with the `.size(...)` call just created for `width`.
            let size_occ = cur_node
                .effective_owners
                .width
                .as_ref()
                .filter(|o| o.kind == SizeAxisOwnerKind::SizeModifierParam)
                .map(|o| o.occurrence);
            let seg = match size_occ {
                Some(occurrence) => PathSegment::ModifierOccurrence {
                    method: "size".into(),
                    occurrence,
                    stable_id: None,
                },
                None => PathSegment::Modifier("size".into()),
            };
            (
                PropertyPath::new(vec![seg, PathSegment::Field("height".into())]),
                optional_size_dimension_schema("height"),
            )
        } else {
            match cur_node.effective_owners.height.as_ref() {
                Some(AxisPropertyOwner {
                    kind: SizeAxisOwnerKind::SizeModifierParam,
                    occurrence,
                    ..
                }) => (
                    PropertyPath::new(vec![
                        PathSegment::ModifierOccurrence {
                            method: "size".into(),
                            occurrence: *occurrence,
                            stable_id: None,
                        },
                        PathSegment::Field("height".into()),
                    ]),
                    optional_size_dimension_schema("height"),
                ),
                Some(AxisPropertyOwner {
                    kind: SizeAxisOwnerKind::SingleModifier,
                    occurrence,
                    ..
                }) => (
                    PropertyPath::new(vec![PathSegment::ModifierOccurrence {
                        method: "height".into(),
                        occurrence: *occurrence,
                        stable_id: None,
                    }]),
                    PropertySchema::dimension_size("value"),
                ),
                _ => (
                    PropertyPath::modifier("height"),
                    PropertySchema::dimension_size("value"),
                ),
            }
        };

        let addr_h = PropertyAddress::new(
            DocumentId::new(doc_path),
            resolve_widget_target(&cur_node),
            h_path,
        );
        session
            .commit(
                &mut project,
                &addr_h,
                &h_schema,
                LeafWrite::SetLiteral(PropertyLiteral::Dimension(dim)),
                None,
                None,
            )
            .map_err(|e| format!("{e:?}"))?;
    }

    Ok(project
        .documents
        .get(doc_path)
        .map(|d| d.source.clone())
        .unwrap_or_else(|| source.to_owned()))
}
