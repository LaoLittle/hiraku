use std::{collections::BTreeMap, ops::Range, sync::Arc};
use crate::{TextError, syntax::Unit};

const MAX_BYTES: usize = 64 * 1024;
pub(crate) const MAX_CONTENT_NODES: usize = 16 * 1024;

/// Default `#highlight[...]` fill color matching Typst's soft yellow (`#fffd11a0`).
pub(crate) const DEFAULT_HIGHLIGHT_RGBA: [u8; 4] = [0xff, 0xfd, 0x11, 0xa0];

/// Standard Typst global palette constants.
pub(crate) const NAMED_COLORS: &[(&str, [u8; 4])] = &[
    ("black", [0x00, 0x00, 0x00, 0xff]),
    ("gray", [0xaa, 0xaa, 0xaa, 0xff]),
    ("silver", [0xdd, 0xdd, 0xdd, 0xff]),
    ("white", [0xff, 0xff, 0xff, 0xff]),
    ("navy", [0x00, 0x1f, 0x3f, 0xff]),
    ("blue", [0x00, 0x74, 0xd9, 0xff]),
    ("aqua", [0x7f, 0xdb, 0xff, 0xff]),
    ("teal", [0x39, 0xcc, 0xcc, 0xff]),
    ("eastern", [0x23, 0x9d, 0xad, 0xff]),
    ("purple", [0xb1, 0x0d, 0xc9, 0xff]),
    ("fuchsia", [0xf0, 0x12, 0xbe, 0xff]),
    ("maroon", [0x85, 0x14, 0x4b, 0xff]),
    ("red", [0xff, 0x41, 0x36, 0xff]),
    ("orange", [0xff, 0x85, 0x1b, 0xff]),
    ("yellow", [0xff, 0xdc, 0x00, 0xff]),
    ("olive", [0x3d, 0x99, 0x70, 0xff]),
    ("green", [0x2e, 0xcc, 0x40, 0xff]),
    ("lime", [0x01, 0xff, 0x70, 0xff]),
];

pub(crate) const BUILTIN_FUNCTIONS: &[&str] = &[
    "text",
    "id",
    "ruby",
    "color",
    "family",
    "strong",
    "b",
    "emph",
    "i",
    "strike",
    "underline",
    "overline",
    "highlight",
    "smallcaps",
    "sub",
    "super",
    "upper",
    "lower",
    "list",
    "enum",
    "h",
    "rgb",
    "luma",
    "oklab",
    "oklch",
    "linebreak",
    "layoutbreak",
    "compact",
    "singleline",
];

pub(crate) fn is_func(name: &str) -> bool {
    BUILTIN_FUNCTIONS.contains(&name)
}

pub(crate) fn builtin_bindings() -> BTreeMap<String, EvalValue> {
    let mut map = BTreeMap::new();
    map.insert(
        "br".to_owned(),
        EvalValue::Content(ContentHandle::linebreak()),
    );
    for &(name, rgba) in NAMED_COLORS {
        map.insert(name.to_owned(), EvalValue::Color(rgba));
    }
    map
}

#[derive(Clone, Debug)]
enum SymSource {
    Codex(codex::Symbol),
    Custom {
        default: &'static str,
        variants: &'static [(&'static str, &'static str)],
    },
}

#[derive(Clone, Debug)]
pub(crate) struct SymVal {
    source: SymSource,
    modifiers: String,
}

impl SymVal {
    pub(crate) fn new(sym: codex::Symbol) -> Self {
        Self {
            source: SymSource::Codex(sym),
            modifiers: String::new(),
        }
    }

    pub(crate) fn custom(
        default: &'static str,
        variants: &'static [(&'static str, &'static str)],
    ) -> Self {
        Self {
            source: SymSource::Custom { default, variants },
            modifiers: String::new(),
        }
    }

    pub(crate) fn with_modifier(mut self, modifier: &str) -> Option<Self> {
        if modifier.is_empty() || modifier.contains('.') {
            return None;
        }
        match self.source {
            SymSource::Codex(sym) => {
                let mut set =
                    codex::ModifierSet::from_raw_dotted(std::mem::take(&mut self.modifiers));
                if !set.contains(modifier) {
                    set.insert_raw(modifier);
                }
                sym.get(set.as_deref())?;
                self.modifiers = set.as_str().to_owned();
                Some(self)
            }
            SymSource::Custom { variants, .. } => {
                if !self.modifiers.is_empty() {
                    return None;
                }
                variants.iter().any(|(m, _)| *m == modifier).then(|| {
                    self.modifiers = modifier.to_owned();
                    self
                })
            }
        }
    }

    pub(crate) fn get(&self) -> &'static str {
        match self.source {
            SymSource::Codex(sym) => {
                let set = codex::ModifierSet::from_raw_dotted(self.modifiers.as_str());
                sym.get(set)
                    .map(|(s, _)| s)
                    .expect("validated codex symbol")
            }
            SymSource::Custom { default, variants } => {
                if self.modifiers.is_empty() {
                    default
                } else {
                    variants
                        .iter()
                        .find_map(|(m, v)| (*m == self.modifiers).then_some(*v))
                        .unwrap_or(default)
                }
            }
        }
    }
}

/// Look up a field on `sym` or a nested `codex::Module`, with VN convenience aliases
/// (`sym.heart`, `sym.music`) in addition to the full `codex::SYM` catalog.
pub(crate) fn step_sym_module(
    module: codex::Module,
    is_root: bool,
    field: &str,
    range: Range<usize>,
) -> Result<EvalValue, TextError> {
    if let Some(binding) = module.get(field) {
        return Ok(match binding.def {
            codex::Def::Symbol(sym) => EvalValue::Symbol(SymVal::new(sym)),
            codex::Def::Module(sub) => EvalValue::SymModule(sub, false),
        });
    }
    if is_root {
        match field {
            "heart" => {
                return Ok(EvalValue::Symbol(SymVal::custom(
                    "♥",
                    &[("filled", "♥"), ("stroked", "♡")],
                )));
            }
            "music" => {
                return Ok(EvalValue::Symbol(SymVal::custom(
                    "♪",
                    &[("beamed", "♫"), ("double", "♫")],
                )));
            }
            _ => {}
        }
    }
    Err(TextError::new(format!("unknown symbol `{field}`"), range))
}

/// Apply `.field` to an `EvalValue::SymModule` or `EvalValue::Symbol`.
pub(crate) fn step_sym_value(
    target: EvalValue,
    field: &str,
    range: Range<usize>,
) -> Result<EvalValue, TextError> {
    match target {
        EvalValue::SymModule(module, is_root) => step_sym_module(module, is_root, field, range),
        EvalValue::Symbol(sym) => sym
            .with_modifier(field)
            .map(EvalValue::Symbol)
            .ok_or_else(|| TextError::new(format!("unknown symbol modifier `{field}`"), range)),
        EvalValue::Placeholder => Ok(EvalValue::Placeholder),
        _ => Err(TextError::new(
            "field access is only supported on `env.*` and `sym.*`",
            range,
        )),
    }
}

#[derive(Clone, Debug)]
pub(crate) enum EvalValue {
    /// Static placeholder used while `Template::parse` collects `env.*` paths without a snapshot.
    Placeholder,
    None,
    Auto,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Em(f64),
    Ratio(f64),
    AngleDeg(f64),
    AbsLength,
    Color([u8; 4]),
    Symbol(SymVal),
    SymModule(codex::Module, bool),
    Content(ContentHandle),
}

/// Shared, immutable content handle tracking exact expanded byte and node counts in O(1)
/// so `#let` rebindings cannot amplify allocations exponentially (P0-02).
#[derive(Clone, Debug)]
pub(crate) struct ContentHandle {
    pub node: Arc<ContentNode>,
    pub bytes: usize,
    pub nodes: usize,
}

impl ContentHandle {
    pub(crate) fn empty() -> Self {
        Self {
            node: Arc::new(ContentNode::Empty),
            bytes: 0,
            nodes: 1,
        }
    }

    pub(crate) fn placeholder() -> Self {
        Self {
            node: Arc::new(ContentNode::Placeholder),
            bytes: 0,
            nodes: 1,
        }
    }

    pub(crate) fn linebreak() -> Self {
        Self {
            node: Arc::new(ContentNode::Linebreak),
            bytes: 1,
            nodes: 1,
        }
    }

    pub(crate) fn layout_break(count: u32) -> Self {
        Self {
            node: Arc::new(ContentNode::LayoutBreak(count)),
            bytes: count as usize,
            nodes: 1,
        }
    }

    pub(crate) fn text(text: String, range: Range<usize>) -> Result<Self, TextError> {
        let bytes = text.len();
        if bytes > MAX_BYTES {
            return Err(TextError::new("text exceeds the 64 KiB limit", range));
        }
        Ok(Self {
            node: Arc::new(ContentNode::Text(text)),
            bytes,
            nodes: 1,
        })
    }

    pub(crate) fn wrap(
        body: ContentHandle,
        build: impl FnOnce(Arc<ContentNode>) -> ContentNode,
        range: Range<usize>,
    ) -> Result<Self, TextError> {
        Self::wrap_with_bytes(body, 0, build, range)
    }

    pub(crate) fn wrap_with_bytes(
        body: ContentHandle,
        extra_bytes: usize,
        build: impl FnOnce(Arc<ContentNode>) -> ContentNode,
        range: Range<usize>,
    ) -> Result<Self, TextError> {
        let bytes = body.bytes.saturating_add(extra_bytes);
        let nodes = body.nodes.saturating_add(1);
        if bytes > MAX_BYTES {
            return Err(TextError::new(
                "expanded rich text exceeds the 64 KiB limit",
                range,
            ));
        }
        if nodes > MAX_CONTENT_NODES {
            return Err(TextError::new("rich text evaluation limit exceeded", range));
        }
        Ok(Self {
            node: Arc::new(build(body.node)),
            bytes,
            nodes,
        })
    }

    pub(crate) fn sequence(
        items: Vec<ContentHandle>,
        range: Range<usize>,
    ) -> Result<Self, TextError> {
        if items.is_empty() {
            return Ok(Self::empty());
        }
        if items.len() == 1 {
            return Ok(items.into_iter().next().expect("single item"));
        }
        let mut total_bytes = 0usize;
        let mut total_nodes = 1usize;
        let mut children = Vec::with_capacity(items.len());
        for item in items {
            total_bytes = total_bytes.saturating_add(item.bytes);
            total_nodes = total_nodes.saturating_add(item.nodes);
            if total_bytes > MAX_BYTES {
                return Err(TextError::new(
                    "expanded rich text exceeds the 64 KiB limit",
                    range,
                ));
            }
            if total_nodes > MAX_CONTENT_NODES {
                return Err(TextError::new("rich text evaluation limit exceeded", range));
            }
            children.push(item.node);
        }
        Ok(Self {
            node: Arc::new(ContentNode::Sequence(children)),
            bytes: total_bytes,
            nodes: total_nodes,
        })
    }
}

impl EvalValue {
    pub(crate) fn from_numeric(value: f64, unit: Unit, range: Range<usize>) -> Result<Self, TextError> {
        if !value.is_finite() {
            return Err(TextError::new("numeric literal must be finite", range));
        }
        Ok(match unit {
            Unit::Em => Self::Em(value),
            Unit::Percent => Self::Ratio(value / 100.0),
            Unit::Deg => Self::AngleDeg(value),
            Unit::Rad => Self::AngleDeg(value.to_degrees()),
            Unit::Pt | Unit::Mm | Unit::Cm | Unit::In => Self::AbsLength,
            Unit::Fr => {
                return Err(TextError::new(
                    "fractional layout units (`fr`) are not supported in VN inline text",
                    range,
                ));
            }
        })
    }
}

#[derive(Clone, Debug)]
pub(crate) enum ContentNode {
    Empty,
    Placeholder,
    Text(String),
    Linebreak,
    LayoutBreak(u32),
    Sequence(Vec<Arc<ContentNode>>),
    Strong(Arc<ContentNode>),
    Emph(Arc<ContentNode>),
    Strike(Arc<ContentNode>),
    Underline(Arc<ContentNode>),
    Overline(Arc<ContentNode>),
    Smallcaps(Arc<ContentNode>),
    Highlight {
        rgba: Option<[u8; 4]>,
        body: Arc<ContentNode>,
    },
    Color {
        rgba: [u8; 4],
        body: Arc<ContentNode>,
    },
    Family {
        name: String,
        body: Arc<ContentNode>,
    },
    Ruby {
        reading: String,
        body: Arc<ContentNode>,
        range: Range<usize>,
    },
    StyledText {
        fill: Option<Option<[u8; 4]>>,
        font: Option<String>,
        bold: Option<bool>,
        italic: Option<bool>,
        size_factor: Option<f64>,
        baseline_em: Option<f64>,
        body: Arc<ContentNode>,
    },
    Case {
        upper: bool,
        body: Arc<ContentNode>,
    },
    Compact(Arc<ContentNode>),
    SingleLine(Arc<ContentNode>),
}

pub(crate) struct EvaluatedArg {
    pub name: Option<(String, Range<usize>)>,
    pub value: EvalValue,
    pub range: Range<usize>,
}

pub(crate) struct CallArgs {
    pub call_range: Range<usize>,
    items: Vec<EvaluatedArg>,
}

impl CallArgs {
    pub(crate) fn new(call_range: Range<usize>, items: Vec<EvaluatedArg>) -> Self {
        Self { call_range, items }
    }

    fn pos_count(&self) -> usize {
        self.items.iter().filter(|a| a.name.is_none()).count()
    }

    fn has_named(&self) -> bool {
        self.items.iter().any(|a| a.name.is_some())
    }

    fn eat_pos(&mut self) -> Option<(EvalValue, Range<usize>)> {
        let idx = self.items.iter().position(|a| a.name.is_none())?;
        let item = self.items.remove(idx);
        Some((item.value, item.range))
    }

    fn expect_pos(&mut self, what: &str) -> Result<(EvalValue, Range<usize>), TextError> {
        self.eat_pos().ok_or_else(|| {
            TextError::new(
                format!("missing required argument: {what}"),
                self.call_range.clone(),
            )
        })
    }

    fn take_all_pos(&mut self) -> Vec<(EvalValue, Range<usize>)> {
        let items = std::mem::take(&mut self.items);
        let mut out = Vec::new();
        for item in items {
            if item.name.is_none() {
                out.push((item.value, item.range));
            } else {
                self.items.push(item);
            }
        }
        out
    }

    fn take_named(&mut self, target: &str) -> Option<(EvalValue, Range<usize>)> {
        let first = self.items.iter().position(|item| {
            item.name
                .as_ref()
                .is_some_and(|(name, _)| name == target)
        })?;
        let tail = self.items.split_off(first);
        let mut found = None;
        for item in tail {
            if item
                .name
                .as_ref()
                .is_some_and(|(name, _)| name == target)
            {
                found = Some((item.value, item.range));
            } else {
                self.items.push(item);
            }
        }
        found
    }

    fn finish(self) -> Result<(), TextError> {
        if let Some(extra) = self.items.into_iter().next() {
            return match extra.name {
                Some((name, range)) => {
                    Err(TextError::new(format!("unexpected argument `{name}`"), range))
                }
                None => Err(TextError::new("unexpected positional argument", extra.range)),
            };
        }
        Ok(())
    }
}

pub(crate) fn value_to_content(
    value: EvalValue,
    range: Range<usize>,
) -> Result<ContentHandle, TextError> {
    let text = match value {
        EvalValue::Placeholder => return Ok(ContentHandle::placeholder()),
        EvalValue::Content(content) => {
            if content.bytes > MAX_BYTES {
                return Err(TextError::new("text exceeds the 64 KiB limit", range));
            }
            if content.nodes > MAX_CONTENT_NODES {
                return Err(TextError::new("rich text evaluation limit exceeded", range));
            }
            return Ok(content);
        }
        EvalValue::None => return Ok(ContentHandle::empty()),
        EvalValue::Str(text) => text,
        EvalValue::Symbol(sym) => sym.get().to_owned(),
        EvalValue::Int(v) => v.to_string(),
        EvalValue::Float(v) if v.is_finite() => format_typst_float(v),
        EvalValue::Bool(v) => v.to_string(),
        EvalValue::SymModule(_, _) => {
            return Err(TextError::new(
                "`sym` must be followed by a symbol name such as `sym.heart`",
                range,
            ));
        }
        _ => {
            return Err(TextError::new(
                "text requires content or a finite scalar value",
                range,
            ));
        }
    };
    ContentHandle::text(text, range)
}

fn format_typst_float(v: f64) -> String {
    if v == 0.0 {
        "0".to_owned()
    } else {
        v.to_string()
    }
}

fn expect_str(value: EvalValue, range: Range<usize>, what: &str) -> Result<Option<String>, TextError> {
    match value {
        EvalValue::Placeholder => Ok(None),
        EvalValue::Str(s) => Ok(Some(s)),
        _ => Err(TextError::new(format!("{what} expects a string"), range)),
    }
}

fn expect_str_or_symbol(
    value: EvalValue,
    range: Range<usize>,
    what: &str,
) -> Result<Option<String>, TextError> {
    match value {
        EvalValue::Placeholder => Ok(None),
        EvalValue::Str(s) => Ok(Some(s)),
        EvalValue::Symbol(sym) => Ok(Some(sym.get().to_owned())),
        _ => Err(TextError::new(
            format!("{what} expects a string or symbol"),
            range,
        )),
    }
}

fn expect_int(value: EvalValue, range: Range<usize>, what: &str) -> Result<Option<i64>, TextError> {
    match value {
        EvalValue::Placeholder => Ok(None),
        EvalValue::Int(v) => Ok(Some(v)),
        _ => Err(TextError::new(format!("{what} expects an integer"), range)),
    }
}

/// Strict `#RRGGBB` or `#RRGGBBAA` parser for `#color("#...", body)`, plus `EvalValue::Color`.
fn parse_strict_color_or_value(
    value: EvalValue,
    range: Range<usize>,
) -> Result<Option<[u8; 4]>, TextError> {
    match value {
        EvalValue::Placeholder => Ok(None),
        EvalValue::Color(rgba) => Ok(Some(rgba)),
        EvalValue::Str(rgba) => {
            let hex = rgba.strip_prefix('#').unwrap_or("");
            if !matches!(hex.len(), 6 | 8) || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
                return Err(TextError::new("color requires #RRGGBB or #RRGGBBAA", range));
            }
            let mut out = [255u8; 4];
            for (i, slot) in out.iter_mut().enumerate().take(hex.len() / 2) {
                *slot = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16)
                    .map_err(|_| TextError::new("invalid hexadecimal color", range.clone()))?;
            }
            Ok(Some(out))
        }
        _ => Err(TextError::new(
            "color expects a `#RRGGBB[AA]` hex string or a color value (e.g. `red`, `rgb(...)`)",
            range,
        )),
    }
}

/// Flexible hex color parser for `rgb("#RGB" | "#RGBA" | "#RRGGBB" | "#RRGGBBAA")`, with optional `#`.
fn parse_rgb_hex(s: &str, range: Range<usize>) -> Result<[u8; 4], TextError> {
    let hex = s.strip_prefix('#').unwrap_or(s);
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(TextError::new(
            "color string contains non-hexadecimal characters",
            range,
        ));
    }
    match hex.len() {
        3 | 4 => {
            let mut out = [255u8; 4];
            for (i, slot) in out.iter_mut().enumerate().take(hex.len()) {
                let nibble = u8::from_str_radix(&hex[i..i + 1], 16).expect("ascii hex");
                *slot = (nibble << 4) | nibble;
            }
            Ok(out)
        }
        6 | 8 => {
            let mut out = [255u8; 4];
            for (i, slot) in out.iter_mut().enumerate().take(hex.len() / 2) {
                *slot = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).expect("ascii hex");
            }
            Ok(out)
        }
        _ => Err(TextError::new(
            "rgb hex string must have 3, 4, 6, or 8 hexadecimal digits",
            range,
        )),
    }
}

/// Channel parser accepting `0..=255` integer, `0%..=100%` ratio, or `0.0..=1.0` float.
fn parse_unit_channel(
    value: EvalValue,
    range: Range<usize>,
    what: &str,
) -> Result<Option<f64>, TextError> {
    match value {
        EvalValue::Placeholder => Ok(None),
        EvalValue::Int(v) if (0..=255).contains(&v) => Ok(Some(v as f64 / 255.0)),
        EvalValue::Int(_) => Err(TextError::new(
            format!("{what} integer must be between 0 and 255"),
            range,
        )),
        EvalValue::Ratio(r) if (0.0..=1.0).contains(&r) => Ok(Some(r)),
        EvalValue::Ratio(_) => Err(TextError::new(
            format!("{what} ratio must be between 0% and 100%"),
            range,
        )),
        EvalValue::Float(f) if (0.0..=1.0).contains(&f) => Ok(Some(f)),
        EvalValue::Float(_) => Err(TextError::new(
            format!("{what} float must be between 0.0 and 1.0"),
            range,
        )),
        _ => Err(TextError::new(
            format!("{what} expects an integer (0..=255), ratio (0%..=100%), or float (0.0..=1.0)"),
            range,
        )),
    }
}

fn parse_ratio_or_float_01(
    value: EvalValue,
    range: Range<usize>,
    what: &str,
) -> Result<Option<f64>, TextError> {
    match value {
        EvalValue::Placeholder => Ok(None),
        EvalValue::Ratio(r) if (0.0..=1.0).contains(&r) => Ok(Some(r)),
        EvalValue::Float(f) if (0.0..=1.0).contains(&f) => Ok(Some(f)),
        EvalValue::Int(0) => Ok(Some(0.0)),
        EvalValue::Int(1) => Ok(Some(1.0)),
        _ => Err(TextError::new(
            format!("{what} must be between 0% and 100% (or 0.0..=1.0)"),
            range,
        )),
    }
}

fn parse_oklab_chroma(
    value: EvalValue,
    range: Range<usize>,
    what: &str,
) -> Result<Option<f64>, TextError> {
    match value {
        EvalValue::Placeholder => Ok(None),
        EvalValue::Float(f) if f.is_finite() => Ok(Some(f)),
        EvalValue::Int(i) => Ok(Some(i as f64)),
        EvalValue::Ratio(r) if r.is_finite() => Ok(Some(r * 0.4)),
        _ => Err(TextError::new(
            format!("{what} expects a float or percentage ratio"),
            range,
        )),
    }
}

fn parse_angle_deg(
    value: EvalValue,
    range: Range<usize>,
    what: &str,
) -> Result<Option<f64>, TextError> {
    match value {
        EvalValue::Placeholder => Ok(None),
        EvalValue::AngleDeg(d) if d.is_finite() => Ok(Some(d)),
        EvalValue::Float(d) if d.is_finite() => Ok(Some(d)),
        EvalValue::Int(d) => Ok(Some(d as f64)),
        _ => Err(TextError::new(
            format!("{what} expects an angle such as `160deg` or `1.5rad`"),
            range,
        )),
    }
}

fn oklab_to_srgba(l: f64, a: f64, b: f64, alpha: f64) -> [u8; 4] {
    let l_ = l + 0.396_337_777_4 * a + 0.215_803_757_3 * b;
    let m_ = l - 0.105_561_345_8 * a - 0.063_854_172_8 * b;
    let s_ = l - 0.089_484_177_5 * a - 1.291_485_548_0 * b;

    let l3 = l_ * l_ * l_;
    let m3 = m_ * m_ * m_;
    let s3 = s_ * s_ * s_;

    let r_lin = 4.076_741_662_1 * l3 - 3.307_711_591_3 * m3 + 0.230_969_929_2 * s3;
    let g_lin = -1.268_438_004_6 * l3 + 2.609_757_401_1 * m3 - 0.341_319_396_5 * s3;
    let b_lin = -0.004_196_086_3 * l3 - 0.703_418_614_7 * m3 + 1.707_614_701_0 * s3;

    let to_srgb_u8 = |c: f64| -> u8 {
        let c = c.clamp(0.0, 1.0);
        let srgb = if c <= 0.003_130_8 {
            12.92 * c
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        };
        (srgb.clamp(0.0, 1.0) * 255.0).round() as u8
    };

    [
        to_srgb_u8(r_lin),
        to_srgb_u8(g_lin),
        to_srgb_u8(b_lin),
        (alpha.clamp(0.0, 1.0) * 255.0).round() as u8,
    ]
}

fn parse_em_scale(
    value: EvalValue,
    range: Range<usize>,
    what: &str,
) -> Result<Option<f64>, TextError> {
    match value {
        EvalValue::Placeholder => Ok(None),
        EvalValue::Em(v) if v.is_finite() => Ok(Some(v)),
        EvalValue::Ratio(v) if v.is_finite() => Ok(Some(v)),
        EvalValue::Float(v) if v.is_finite() => Ok(Some(v)),
        EvalValue::Int(v) => Ok(Some(v as f64)),
        EvalValue::AbsLength => Err(TextError::new(
            format!("{what} must be font-relative (`em` or `%`), not an absolute print length"),
            range,
        )),
        _ => Err(TextError::new(
            format!("{what} expects a relative scale such as `1.25em` or `125%`"),
            range,
        )),
    }
}

pub(crate) fn call_builtin(name: &str, mut args: CallArgs) -> Result<EvalValue, TextError> {
    let call_range = args.call_range.clone();
    match name {
        "text" => eval_text_fn(args),
        "id" => {
            let (val, range) = args.expect_pos("key")?;
            args.finish()?;
            match val {
                EvalValue::Placeholder => Ok(EvalValue::Content(ContentHandle::empty())),
                EvalValue::Content(_) => Ok(EvalValue::Content(ContentHandle::empty())),
                EvalValue::Str(s) if crate::parser::is_valid_text_id(&s) => {
                    Ok(EvalValue::Content(ContentHandle::empty()))
                }
                EvalValue::Int(_) => Err(TextError::new(
                    "integer `#id(n)` salt has been removed; use an explicit key like `#id[key]`",
                    call_range,
                )),
                _ => Err(TextError::new(
                    "`#id[key]` requires a valid key in brackets (e.g. `#id[speaker.hero]`)",
                    range,
                )),
            }
        }
        "ruby" => {
            let (reading_val, reading_range) = args.expect_pos("reading")?;
            let (body_val, body_range) = args.expect_pos("body")?;
            args.finish()?;
            let body = value_to_content(body_val, body_range)?;
            let Some(reading) = expect_str(reading_val, reading_range.clone(), "ruby reading")? else {
                return Ok(EvalValue::Content(ContentHandle::placeholder()));
            };
            if reading.is_empty() || reading.contains(['\n', '\r']) {
                return Err(TextError::new(
                    "ruby requires a nonempty single-line reading",
                    reading_range,
                ));
            }
            let reading_len = reading.len();
            let r = call_range.clone();
            Ok(EvalValue::Content(ContentHandle::wrap_with_bytes(
                body,
                reading_len,
                |b| ContentNode::Ruby {
                    reading,
                    body: b,
                    range: r,
                },
                call_range,
            )?))
        }
        "color" => {
            let (c_val, c_range) = args.expect_pos("color")?;
            let (body_val, body_range) = args.expect_pos("body")?;
            args.finish()?;
            let rgba = parse_strict_color_or_value(c_val, c_range)?;
            let body = value_to_content(body_val, body_range)?;
            Ok(EvalValue::Content(match rgba {
                Some(rgba) => ContentHandle::wrap(
                    body,
                    |b| ContentNode::Color { rgba, body: b },
                    call_range,
                )?,
                None => body,
            }))
        }
        "family" => {
            let (name_val, name_range) = args.expect_pos("family name")?;
            let (body_val, body_range) = args.expect_pos("body")?;
            args.finish()?;
            let body = value_to_content(body_val, body_range)?;
            let Some(family_name) = expect_str(name_val, name_range.clone(), "family")? else {
                return Ok(EvalValue::Content(body));
            };
            validate_font_family(&family_name, name_range)?;
            let name_len = family_name.len();
            Ok(EvalValue::Content(ContentHandle::wrap_with_bytes(
                body,
                name_len,
                |b| ContentNode::Family {
                    name: family_name,
                    body: b,
                },
                call_range,
            )?))
        }
        "strong" | "b" => {
            let (body, range) = args.expect_pos("body")?;
            args.finish()?;
            Ok(EvalValue::Content(ContentHandle::wrap(
                value_to_content(body, range)?,
                ContentNode::Strong,
                call_range,
            )?))
        }
        "emph" | "i" => {
            let (body, range) = args.expect_pos("body")?;
            args.finish()?;
            Ok(EvalValue::Content(ContentHandle::wrap(
                value_to_content(body, range)?,
                ContentNode::Emph,
                call_range,
            )?))
        }
        "strike" => {
            let (body, range) = args.expect_pos("body")?;
            args.finish()?;
            Ok(EvalValue::Content(ContentHandle::wrap(
                value_to_content(body, range)?,
                ContentNode::Strike,
                call_range,
            )?))
        }
        "underline" => {
            let (body, range) = args.expect_pos("body")?;
            args.finish()?;
            Ok(EvalValue::Content(ContentHandle::wrap(
                value_to_content(body, range)?,
                ContentNode::Underline,
                call_range,
            )?))
        }
        "overline" => {
            let (body, range) = args.expect_pos("body")?;
            args.finish()?;
            Ok(EvalValue::Content(ContentHandle::wrap(
                value_to_content(body, range)?,
                ContentNode::Overline,
                call_range,
            )?))
        }
        "smallcaps" => {
            let _all = args.take_named("all");
            let (body, range) = args.expect_pos("body")?;
            args.finish()?;
            Ok(EvalValue::Content(ContentHandle::wrap(
                value_to_content(body, range)?,
                ContentNode::Smallcaps,
                call_range,
            )?))
        }
        "highlight" => {
            let fill_arg = args.take_named("fill");
            let (body_val, body_range) = args.expect_pos("body")?;
            args.finish()?;
            let body = value_to_content(body_val, body_range)?;
            let rgba = match fill_arg {
                None => Some(DEFAULT_HIGHLIGHT_RGBA),
                Some((EvalValue::None, _)) => None,
                Some((EvalValue::Placeholder, _)) => Some(DEFAULT_HIGHLIGHT_RGBA),
                Some((val, range)) => parse_strict_color_or_value(val, range)?,
            };
            Ok(EvalValue::Content(ContentHandle::wrap(
                body,
                |b| ContentNode::Highlight { rgba, body: b },
                call_range,
            )?))
        }
        "sub" => eval_script_shift(args, 0.7, 0.20, "sub"),
        "super" => eval_script_shift(args, 0.7, -0.35, "super"),
        "upper" => eval_case_fn(args, true),
        "lower" => eval_case_fn(args, false),
        "list" => eval_list_fn(args),
        "enum" => eval_enum_fn(args),
        "h" => eval_h_fn(args),
        "rgb" => eval_rgb_fn(args),
        "luma" => eval_luma_fn(args),
        "oklab" => eval_oklab_fn(args),
        "oklch" => eval_oklch_fn(args),
        "linebreak" => {
            args.finish()?;
            Ok(EvalValue::Content(ContentHandle::linebreak()))
        }
        "layoutbreak" => {
            let (count_val, count_range) = args.expect_pos("count")?;
            args.finish()?;
            let Some(count) = expect_int(count_val, count_range.clone(), "layoutbreak count")? else {
                return Ok(EvalValue::Content(ContentHandle::placeholder()));
            };
            if !(1..=65536).contains(&count) {
                return Err(TextError::new(
                    "layoutbreak count must be positive and fit the 64 KiB text limit",
                    count_range,
                ));
            }
            Ok(EvalValue::Content(ContentHandle::layout_break(
                count as u32,
            )))
        }
        "compact" => {
            let (body, range) = args.expect_pos("body")?;
            args.finish()?;
            Ok(EvalValue::Content(ContentHandle::wrap(
                value_to_content(body, range)?,
                ContentNode::Compact,
                call_range,
            )?))
        }
        "singleline" => {
            let (body, range) = args.expect_pos("body")?;
            args.finish()?;
            Ok(EvalValue::Content(ContentHandle::wrap(
                value_to_content(body, range)?,
                ContentNode::SingleLine,
                call_range,
            )?))
        }
        _ => Err(TextError::new(
            format!("unknown Hiraku text function `{name}`; the Typst standard library is disabled"),
            call_range,
        )),
    }
}

fn validate_font_family(name: &str, range: Range<usize>) -> Result<(), TextError> {
    if name.trim().is_empty() || name.chars().any(char::is_control) {
        return Err(TextError::new(
            "family requires a nonempty single-line font family name",
            range,
        ));
    }
    Ok(())
}

fn eval_text_fn(mut args: CallArgs) -> Result<EvalValue, TextError> {
    let call_range = args.call_range.clone();
    if !args.has_named() && args.pos_count() == 1 {
        let (val, range) = args.expect_pos("value")?;
        args.finish()?;
        return Ok(EvalValue::Content(value_to_content(val, range)?));
    }

    let mut fill_arg = args.take_named("fill");
    let font_arg = args.take_named("font");
    let weight_arg = args.take_named("weight");
    let style_arg = args.take_named("style");
    let mut size_arg = args.take_named("size");
    let baseline_arg = args.take_named("baseline");

    // Support Typst positional shorthand like `#text(red)[body]` or `#text(1.25em)[body]`
    while args.pos_count() > 1 {
        let first_is_shorthand = args
            .items
            .iter()
            .find(|a| a.name.is_none())
            .is_some_and(|a| {
                (fill_arg.is_none() && matches!(a.value, EvalValue::Color(_)))
                    || (size_arg.is_none() && matches!(a.value, EvalValue::Em(_) | EvalValue::Ratio(_)))
            });
        if !first_is_shorthand {
            break;
        }
        let (val, range) = args.eat_pos().expect("checked pos_count");
        match val {
            EvalValue::Color(_) => fill_arg = Some((val, range)),
            EvalValue::Em(_) | EvalValue::Ratio(_) => size_arg = Some((val, range)),
            _ => unreachable!(),
        }
    }

    let (body_val, body_range) = args.expect_pos("body")?;
    args.finish()?;
    let body = value_to_content(body_val, body_range)?;

    let fill = match fill_arg {
        None => None,
        Some((EvalValue::None, _)) => Some(None),
        Some((val, range)) => parse_strict_color_or_value(val, range)?.map(Some),
    };

    let font = match font_arg {
        None => None,
        Some((val, range)) => match expect_str(val, range.clone(), "text font")? {
            Some(f) => {
                validate_font_family(&f, range)?;
                Some(f)
            }
            None => None,
        },
    };

    let bold = match weight_arg {
        None => None,
        Some((EvalValue::Placeholder, _)) => None,
        Some((EvalValue::Str(w), range)) => match w.as_str() {
            "bold" | "semibold" | "extrabold" | "black" | "heavy" => Some(true),
            "regular" | "normal" | "medium" | "light" | "extralight" | "thin" => Some(false),
            _ => {
                return Err(TextError::new(
                    "text `weight` expects \"bold\" or \"regular\" (or 100..=900)",
                    range,
                ));
            }
        },
        Some((EvalValue::Int(w), _range)) if (100..=900).contains(&w) => Some(w >= 600),
        Some((_, range)) => {
            return Err(TextError::new(
                "text `weight` expects \"bold\" or \"regular\" (or 100..=900)",
                range,
            ));
        }
    };

    let italic = match style_arg {
        None => None,
        Some((EvalValue::Placeholder, _)) => None,
        Some((EvalValue::Str(s), range)) => match s.as_str() {
            "italic" | "oblique" => Some(true),
            "normal" => Some(false),
            _ => {
                return Err(TextError::new(
                    "text `style` expects \"italic\" or \"normal\"",
                    range,
                ));
            }
        },
        Some((_, range)) => {
            return Err(TextError::new(
                "text `style` expects \"italic\" or \"normal\"",
                range,
            ));
        }
    };

    let size_factor = match size_arg {
        None => None,
        Some((val, range)) => match parse_em_scale(val, range.clone(), "text `size`")? {
            Some(s) if s > 0.0 => Some(s),
            Some(_) => return Err(TextError::new("text `size` must be positive", range)),
            None => None,
        },
    };

    let baseline_em = match baseline_arg {
        None => None,
        Some((val, range)) => parse_em_scale(val, range, "text `baseline`")?,
    };

    let font_len = font.as_deref().map_or(0, str::len);
    Ok(EvalValue::Content(ContentHandle::wrap_with_bytes(
        body,
        font_len,
        |b| ContentNode::StyledText {
            fill,
            font,
            bold,
            italic,
            size_factor,
            baseline_em,
            body: b,
        },
        call_range,
    )?))
}

fn eval_script_shift(
    mut args: CallArgs,
    default_size: f64,
    default_baseline: f64,
    fn_name: &str,
) -> Result<EvalValue, TextError> {
    let call_range = args.call_range.clone();
    let size_arg = args.take_named("size");
    let baseline_arg = args.take_named("baseline");
    let _typographic = args.take_named("typographic");
    let (body_val, body_range) = args.expect_pos("body")?;
    args.finish()?;
    let body = value_to_content(body_val, body_range)?;

    let size_factor = match size_arg {
        None => Some(default_size),
        Some((val, range)) => match parse_em_scale(val, range.clone(), &format!("{fn_name} `size`"))? {
            Some(s) if s > 0.0 => Some(s),
            Some(_) => {
                return Err(TextError::new(
                    format!("{fn_name} `size` must be positive"),
                    range,
                ));
            }
            None => Some(default_size),
        },
    };
    let baseline_em = match baseline_arg {
        None => Some(default_baseline),
        Some((val, range)) => Some(
            parse_em_scale(val, range, &format!("{fn_name} `baseline`"))?.unwrap_or(default_baseline),
        ),
    };

    Ok(EvalValue::Content(ContentHandle::wrap(
        body,
        |b| ContentNode::StyledText {
            fill: None,
            font: None,
            bold: None,
            italic: None,
            size_factor,
            baseline_em,
            body: b,
        },
        call_range,
    )?))
}

fn eval_case_fn(mut args: CallArgs, upper: bool) -> Result<EvalValue, TextError> {
    let call_range = args.call_range.clone();
    let (val, range) = args.expect_pos("body")?;
    args.finish()?;
    match val {
        EvalValue::Placeholder => Ok(EvalValue::Placeholder),
        EvalValue::Str(s) => {
            let transformed = if upper {
                s.to_uppercase()
            } else {
                s.to_lowercase()
            };
            if transformed.len() > MAX_BYTES {
                return Err(TextError::new("text exceeds the 64 KiB limit", range));
            }
            Ok(EvalValue::Str(transformed))
        }
        other => {
            let body = value_to_content(other, range)?;
            Ok(EvalValue::Content(ContentHandle::wrap(
                body,
                |b| ContentNode::Case { upper, body: b },
                call_range,
            )?))
        }
    }
}

fn eval_list_fn(mut args: CallArgs) -> Result<EvalValue, TextError> {
    let call_range = args.call_range.clone();
    let marker = match args.take_named("marker") {
        None => "• ".to_owned(),
        Some((val, range)) => expect_str_or_symbol(val, range, "list `marker`")?
            .unwrap_or_else(|| "• ".to_owned()),
    };
    let indent = match args.take_named("indent") {
        None => String::new(),
        Some((val, range)) => expect_str(val, range, "list `indent`")?.unwrap_or_default(),
    };
    let items = args.take_all_pos();
    args.finish()?;
    if items.is_empty() {
        return Ok(EvalValue::Content(ContentHandle::empty()));
    }
    if items.len() > MAX_CONTENT_NODES {
        return Err(TextError::new("rich text evaluation limit exceeded", call_range));
    }
    if indent.len().saturating_add(marker.len()) > MAX_BYTES {
        return Err(TextError::new(
            "list prefix exceeds the 64 KiB limit",
            call_range,
        ));
    }
    let prefix = format!("{indent}{marker}");
    let prefix_handle = if prefix.is_empty() {
        None
    } else {
        Some(ContentHandle::text(prefix, call_range.clone())?)
    };
    let mut seq = Vec::with_capacity(items.len().min(64) * 3);
    let mut total_bytes = 0usize;
    let mut total_nodes = 1usize;
    for (idx, (item, range)) in items.into_iter().enumerate() {
        if idx > 0 {
            total_bytes = total_bytes.saturating_add(1);
            total_nodes = total_nodes.saturating_add(1);
            if total_bytes > MAX_BYTES {
                return Err(TextError::new(
                    "expanded rich text exceeds the 64 KiB limit",
                    range,
                ));
            }
            if total_nodes > MAX_CONTENT_NODES {
                return Err(TextError::new("rich text evaluation limit exceeded", range));
            }
            seq.push(ContentHandle::linebreak());
        }
        if let Some(prefix_node) = &prefix_handle {
            total_bytes = total_bytes.saturating_add(prefix_node.bytes);
            total_nodes = total_nodes.saturating_add(prefix_node.nodes);
            if total_bytes > MAX_BYTES {
                return Err(TextError::new(
                    "expanded rich text exceeds the 64 KiB limit",
                    range,
                ));
            }
            if total_nodes > MAX_CONTENT_NODES {
                return Err(TextError::new("rich text evaluation limit exceeded", range));
            }
            seq.push(prefix_node.clone());
        }
        let content = value_to_content(item, range.clone())?;
        total_bytes = total_bytes.saturating_add(content.bytes);
        total_nodes = total_nodes.saturating_add(content.nodes);
        if total_bytes > MAX_BYTES {
            return Err(TextError::new(
                "expanded rich text exceeds the 64 KiB limit",
                range,
            ));
        }
        if total_nodes > MAX_CONTENT_NODES {
            return Err(TextError::new("rich text evaluation limit exceeded", range));
        }
        seq.push(content);
    }
    Ok(EvalValue::Content(ContentHandle::sequence(
        seq, call_range,
    )?))
}

fn eval_enum_fn(mut args: CallArgs) -> Result<EvalValue, TextError> {
    let call_range = args.call_range.clone();
    let start = match args.take_named("start") {
        None => 1i64,
        Some((val, range)) => {
            let n = expect_int(val, range.clone(), "enum `start`")?.unwrap_or(1);
            if n < 0 {
                return Err(TextError::new("enum `start` must be non-negative", range));
            }
            n
        }
    };
    let (numbering, num_range) = match args.take_named("numbering") {
        None => ("1.".to_owned(), args.call_range.clone()),
        Some((val, range)) => (
            expect_str(val, range.clone(), "enum `numbering`")?.unwrap_or_else(|| "1.".to_owned()),
            range,
        ),
    };
    if numbering.is_empty() {
        return Err(TextError::new(
            "enum `numbering` pattern must not be empty",
            num_range,
        ));
    }
    let indent = match args.take_named("indent") {
        None => String::new(),
        Some((val, range)) => expect_str(val, range, "enum `indent`")?.unwrap_or_default(),
    };
    let items = args.take_all_pos();
    args.finish()?;
    if items.is_empty() {
        return Ok(EvalValue::Content(ContentHandle::empty()));
    }
    if items.len() > MAX_CONTENT_NODES {
        return Err(TextError::new("rich text evaluation limit exceeded", call_range));
    }

    let min_prefix_len = indent.len().saturating_add(numbering.len());
    let mut seq = Vec::with_capacity(items.len().min(64) * 3);
    let mut total_bytes = 0usize;
    let mut total_nodes = 1usize;
    for (idx, (item, range)) in items.into_iter().enumerate() {
        if idx > 0 {
            total_bytes = total_bytes.saturating_add(1);
            total_nodes = total_nodes.saturating_add(1);
            if total_bytes > MAX_BYTES {
                return Err(TextError::new(
                    "expanded rich text exceeds the 64 KiB limit",
                    range,
                ));
            }
            if total_nodes > MAX_CONTENT_NODES {
                return Err(TextError::new("rich text evaluation limit exceeded", range));
            }
            seq.push(ContentHandle::linebreak());
        }
        // Charge the guaranteed minimum prefix length before formatting or allocating `prefix`.
        if total_bytes.saturating_add(min_prefix_len) > MAX_BYTES {
            return Err(TextError::new(
                "expanded rich text exceeds the 64 KiB limit",
                range,
            ));
        }
        total_nodes = total_nodes.saturating_add(1);
        if total_nodes > MAX_CONTENT_NODES {
            return Err(TextError::new("rich text evaluation limit exceeded", range));
        }
        let num = start.saturating_add(idx as i64) as u64;
        let formatted = format_enum_number(&numbering, num);
        let trailing_space = usize::from(!formatted.ends_with(char::is_whitespace));
        let prefix_len = indent
            .len()
            .saturating_add(formatted.len())
            .saturating_add(trailing_space);
        total_bytes = total_bytes.saturating_add(prefix_len);
        if total_bytes > MAX_BYTES {
            return Err(TextError::new(
                "expanded rich text exceeds the 64 KiB limit",
                range,
            ));
        }
        let mut prefix = String::with_capacity(prefix_len);
        prefix.push_str(&indent);
        prefix.push_str(&formatted);
        if trailing_space != 0 {
            prefix.push(' ');
        }
        seq.push(ContentHandle::text(prefix, range.clone())?);

        let content = value_to_content(item, range.clone())?;
        total_bytes = total_bytes.saturating_add(content.bytes);
        total_nodes = total_nodes.saturating_add(content.nodes);
        if total_bytes > MAX_BYTES {
            return Err(TextError::new(
                "expanded rich text exceeds the 64 KiB limit",
                range,
            ));
        }
        if total_nodes > MAX_CONTENT_NODES {
            return Err(TextError::new("rich text evaluation limit exceeded", range));
        }
        seq.push(content);
    }
    Ok(EvalValue::Content(ContentHandle::sequence(
        seq, call_range,
    )?))
}

fn format_enum_number(pattern: &str, num: u64) -> String {
    let bytes = pattern.as_bytes();
    // 1. Check zero-padded decimal placeholder `0*1` (e.g. "1.", "01.", "001)", "(01)"):
    if let Some(one_idx) = bytes.iter().position(|&b| b == b'1') {
        let mut z_start = one_idx;
        while z_start > 0 && bytes[z_start - 1] == b'0' {
            z_start -= 1;
        }
        let width = one_idx - z_start + 1;
        let mut out = String::with_capacity(pattern.len() + 4);
        out.push_str(&pattern[..z_start]);
        use std::fmt::Write;
        write!(out, "{num:0>width$}").expect("String write");
        out.push_str(&pattern[one_idx + 1..]);
        return out;
    }

    // 2. Check alphabetic / Roman counting symbols `a`, `A`, `i`, `I`:
    for (sym, kind) in [
        ('a', AlphaKind::LowerAlpha),
        ('A', AlphaKind::UpperAlpha),
        ('i', AlphaKind::LowerRoman),
        ('I', AlphaKind::UpperRoman),
    ] {
        if let Some(pos) = pattern.find(sym) {
            let mut out = String::with_capacity(pattern.len() + 4);
            out.push_str(&pattern[..pos]);
            out.push_str(&kind.format(num));
            out.push_str(&pattern[pos + sym.len_utf8()..]);
            return out;
        }
    }

    // 3. Fallback: treat `pattern` as suffix after decimal number (e.g. "." or ")").
    format!("{num}{pattern}")
}

#[derive(Clone, Copy)]
enum AlphaKind {
    LowerAlpha,
    UpperAlpha,
    LowerRoman,
    UpperRoman,
}

impl AlphaKind {
    fn format(self, num: u64) -> String {
        if num == 0 {
            return "0".to_owned();
        }
        match self {
            Self::LowerAlpha | Self::UpperAlpha => {
                let base = if matches!(self, Self::UpperAlpha) { b'A' } else { b'a' };
                let mut n = num;
                let mut chars = Vec::new();
                while n > 0 {
                    let rem = ((n - 1) % 26) as u8;
                    chars.push((base + rem) as char);
                    n = (n - 1) / 26;
                }
                chars.into_iter().rev().collect()
            }
            Self::LowerRoman | Self::UpperRoman => {
                const TABLE: &[(u64, &str)] = &[
                    (1000, "M"),
                    (900, "CM"),
                    (500, "D"),
                    (400, "CD"),
                    (100, "C"),
                    (90, "XC"),
                    (50, "L"),
                    (40, "XL"),
                    (10, "X"),
                    (9, "IX"),
                    (5, "V"),
                    (4, "IV"),
                    (1, "I"),
                ];
                let mut n = num.min(3999);
                let mut out = String::new();
                for &(val, sym) in TABLE {
                    while n >= val {
                        out.push_str(sym);
                        n -= val;
                    }
                }
                if matches!(self, Self::LowerRoman) {
                    out.make_ascii_lowercase();
                }
                out
            }
        }
    }
}

fn eval_h_fn(mut args: CallArgs) -> Result<EvalValue, TextError> {
    let _weak = args.take_named("weak");
    let (amount, range) = args.expect_pos("amount")?;
    args.finish()?;
    match amount {
        EvalValue::Placeholder => Ok(EvalValue::Content(ContentHandle::placeholder())),
        EvalValue::Int(count) => {
            if count < 0 {
                return Err(TextError::new(
                    "horizontal spacing count must not be negative",
                    range,
                ));
            }
            if count as usize > MAX_BYTES {
                return Err(TextError::new(
                    "horizontal spacing exceeds the 64 KiB limit",
                    range,
                ));
            }
            if count == 0 {
                Ok(EvalValue::Content(ContentHandle::empty()))
            } else {
                Ok(EvalValue::Content(ContentHandle::text(
                    " ".repeat(count as usize),
                    range,
                )?))
            }
        }
        other => {
            let Some(em) = parse_em_scale(other, range.clone(), "`#h` spacing")? else {
                return Ok(EvalValue::Content(ContentHandle::placeholder()));
            };
            if em < 0.0 {
                return Err(TextError::new(
                    "horizontal spacing must not be negative",
                    range,
                ));
            }
            if em > 4096.0 {
                return Err(TextError::new(
                    "horizontal spacing exceeds the 64 KiB limit",
                    range,
                ));
            }
            let mut rem = (em * 1000.0).round() as i64;
            if rem == 0 {
                return Ok(EvalValue::Content(ContentHandle::empty()));
            }
            let mut spaces = String::new();
            while rem >= 1000 {
                spaces.push('\u{2003}'); // EM SPACE (1.0em)
                rem -= 1000;
            }
            while rem >= 500 {
                spaces.push('\u{2002}'); // EN SPACE (0.5em)
                rem -= 500;
            }
            if rem >= 300 {
                spaces.push('\u{2004}'); // THREE-PER-EM SPACE (~0.333em)
                rem -= 333;
            }
            if rem >= 225 {
                spaces.push('\u{2005}'); // FOUR-PER-EM SPACE (0.25em)
                rem -= 250;
            }
            while rem >= 125 {
                spaces.push('\u{2009}'); // THIN SPACE (~0.2em)
                rem -= 200;
            }
            if rem >= 40 || spaces.is_empty() {
                spaces.push('\u{200a}'); // HAIR SPACE
            }
            Ok(EvalValue::Content(ContentHandle::text(spaces, range)?))
        }
    }
}

fn eval_rgb_fn(mut args: CallArgs) -> Result<EvalValue, TextError> {
    if args.pos_count() == 1 && !args.has_named() {
        let (val, range) = args.expect_pos("hex or color")?;
        args.finish()?;
        return match val {
            EvalValue::Placeholder => Ok(EvalValue::Placeholder),
            EvalValue::Color(rgba) => Ok(EvalValue::Color(rgba)),
            EvalValue::Str(hex) => Ok(EvalValue::Color(parse_rgb_hex(&hex, range)?)),
            _ => Err(TextError::new(
                "`rgb` single argument must be a hex color string or color value",
                range,
            )),
        };
    }
    let (r_val, r_range) = args.expect_pos("red")?;
    let (g_val, g_range) = args.expect_pos("green")?;
    let (b_val, b_range) = args.expect_pos("blue")?;
    let a_opt = args.eat_pos();
    args.finish()?;

    let r = parse_unit_channel(r_val, r_range, "red")?;
    let g = parse_unit_channel(g_val, g_range, "green")?;
    let b = parse_unit_channel(b_val, b_range, "blue")?;
    let a = match a_opt {
        Some((val, range)) => parse_unit_channel(val, range, "alpha")?,
        None => Some(1.0),
    };
    let (Some(r), Some(g), Some(b), Some(a)) = (r, g, b, a) else {
        return Ok(EvalValue::Placeholder);
    };
    Ok(EvalValue::Color([
        (r * 255.0).round() as u8,
        (g * 255.0).round() as u8,
        (b * 255.0).round() as u8,
        (a * 255.0).round() as u8,
    ]))
}

fn eval_luma_fn(mut args: CallArgs) -> Result<EvalValue, TextError> {
    let (first_val, first_range) = args.expect_pos("lightness")?;
    if matches!(first_val, EvalValue::Color(_)) && args.pos_count() == 0 && !args.has_named() {
        args.finish()?;
        let EvalValue::Color([r, g, b, a]) = first_val else {
            unreachable!()
        };
        let lum = (0.2126 * f64::from(r) + 0.7152 * f64::from(g) + 0.0722 * f64::from(b)).round() as u8;
        return Ok(EvalValue::Color([lum, lum, lum, a]));
    }
    let alpha_opt = args.eat_pos();
    args.finish()?;
    let gray = parse_unit_channel(first_val, first_range, "lightness")?;
    let alpha = match alpha_opt {
        Some((val, range)) => parse_unit_channel(val, range, "alpha")?,
        None => Some(1.0),
    };
    let (Some(gray), Some(alpha)) = (gray, alpha) else {
        return Ok(EvalValue::Placeholder);
    };
    let g = (gray * 255.0).round() as u8;
    let a = (alpha * 255.0).round() as u8;
    Ok(EvalValue::Color([g, g, g, a]))
}

fn eval_oklab_fn(mut args: CallArgs) -> Result<EvalValue, TextError> {
    if args.pos_count() == 1 && !args.has_named() {
        let (val, range) = args.expect_pos("color")?;
        args.finish()?;
        return match val {
            EvalValue::Placeholder => Ok(EvalValue::Placeholder),
            EvalValue::Color(rgba) => Ok(EvalValue::Color(rgba)),
            _ => Err(TextError::new("`oklab` expects `(l, a, b[, alpha])`", range)),
        };
    }
    let (l_val, l_range) = args.expect_pos("lightness")?;
    let (a_val, a_range) = args.expect_pos("a")?;
    let (b_val, b_range) = args.expect_pos("b")?;
    let alpha_opt = args.eat_pos();
    args.finish()?;

    let l = parse_ratio_or_float_01(l_val, l_range, "oklab lightness")?;
    let a = parse_oklab_chroma(a_val, a_range, "oklab `a`")?;
    let b = parse_oklab_chroma(b_val, b_range, "oklab `b`")?;
    let alpha = match alpha_opt {
        Some((val, range)) => parse_ratio_or_float_01(val, range, "oklab alpha")?,
        None => Some(1.0),
    };
    let (Some(l), Some(a), Some(b), Some(alpha)) = (l, a, b, alpha) else {
        return Ok(EvalValue::Placeholder);
    };
    Ok(EvalValue::Color(oklab_to_srgba(l, a, b, alpha)))
}

fn eval_oklch_fn(mut args: CallArgs) -> Result<EvalValue, TextError> {
    if args.pos_count() == 1 && !args.has_named() {
        let (val, range) = args.expect_pos("color")?;
        args.finish()?;
        return match val {
            EvalValue::Placeholder => Ok(EvalValue::Placeholder),
            EvalValue::Color(rgba) => Ok(EvalValue::Color(rgba)),
            _ => Err(TextError::new("`oklch` expects `(l, c, h[, alpha])`", range)),
        };
    }
    let (l_val, l_range) = args.expect_pos("lightness")?;
    let (c_val, c_range) = args.expect_pos("chroma")?;
    let (h_val, h_range) = args.expect_pos("hue")?;
    let alpha_opt = args.eat_pos();
    args.finish()?;

    let l = parse_ratio_or_float_01(l_val, l_range, "oklch lightness")?;
    let c = parse_oklab_chroma(c_val, c_range, "oklch chroma")?;
    let h = parse_angle_deg(h_val, h_range, "oklch hue")?;
    let alpha = match alpha_opt {
        Some((val, range)) => parse_ratio_or_float_01(val, range, "oklch alpha")?,
        None => Some(1.0),
    };
    let (Some(l), Some(c), Some(h), Some(alpha)) = (l, c, h, alpha) else {
        return Ok(EvalValue::Placeholder);
    };
    let rad = h.to_radians();
    Ok(EvalValue::Color(oklab_to_srgba(
        l,
        c * rad.cos(),
        c * rad.sin(),
        alpha,
    )))
}
