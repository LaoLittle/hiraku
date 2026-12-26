//! Core Layer-2 identity, orthogonal snapshot, channel-masked write, and draft-cache types
//! for Hiraku's Universal Inspector (Astra Review §7.1–7.3, §8).

use std::collections::BTreeMap;
use std::fmt;
use std::ops::{BitAnd, BitAndAssign, BitOr, BitOrAssign, Not};

use hiraku_schema::{
    CallableKey, ColorEncoding, ConditionValue, EmptyContainerPolicy, ExpressionMode,
    NumericLiteral, ParamId, PreviewCapability, PropertyLiteral, RelativePathSegment,
    RelativePropPath, SignatureKey, StructSchemaRef,
};
use hiraku_script::Span;
use serde::{Deserialize, Serialize};

use super::super::project::DiagnosticSeverity;

/// Logical project-relative document identifier (e.g. `"scripts/ch01.hks"` or `"settings.hson"`).
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DocumentId(pub String);

impl DocumentId {
    pub fn new(path: impl Into<String>) -> Self {
        Self(path.into())
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    pub fn is_hson(&self) -> bool {
        self.0.ends_with(".hson")
    }

    pub fn is_hks(&self) -> bool {
        self.0.ends_with(".hks")
    }
}

impl From<&str> for DocumentId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl From<String> for DocumentId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl fmt::Display for DocumentId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Identifies the inspected root statement, expression, UI widget call, or HSON document object
/// inside a [`DocumentId`] (§7.1).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum TargetId {
    /// Whole `.hson` configuration file root map (e.g. `settings.hson`, `akari.char.hson`).
    HsonRoot {
        schema: StructSchemaRef,
    },
    /// Specific HKS call / constructor / fluent chain identified by its root expression byte span
    /// (start..end in the target generation's source) and callable schema key.
    HksInvocation {
        callable: CallableKey,
        /// Byte range `[start, end)` of the full inspected expression or statement in the HKS file
        /// (covering any trailing content block and post-block fluent modifier chain).
        expr_range: (usize, usize),
    },
    /// Standalone `.{ ... }` struct/record literal in an HKS document.
    HksStructLiteral {
        schema: StructSchemaRef,
        expr_range: (usize, usize),
    },
}

impl TargetId {
    pub fn hson_root(schema: impl Into<StructSchemaRef>) -> Self {
        Self::HsonRoot {
            schema: schema.into(),
        }
    }

    pub fn hks_invocation(callable: CallableKey, range: std::ops::Range<usize>) -> Self {
        Self::HksInvocation {
            callable,
            expr_range: (range.start, range.end),
        }
    }

    pub fn hks_struct_literal(
        schema: impl Into<StructSchemaRef>,
        range: std::ops::Range<usize>,
    ) -> Self {
        Self::HksStructLiteral {
            schema: schema.into(),
            expr_range: (range.start, range.end),
        }
    }
}

/// Session-scoped monotonic identifier assigned to repeatable list or `.pose(...)` items so
/// delayed UI events never write to a shifted neighbour after an earlier item is deleted (§7.1).
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct StableItemId(pub u64);

impl StableItemId {
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }
}

/// Unique identifier of an active [`super::PropertySession`].
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct SessionId(pub u64);

impl SessionId {
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }
}

/// One hierarchical step along a [`PropertyPath`] (§2.2.1, §7.1).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum PathSegment {
    /// Projected property on the root invocation (e.g. `"id"`, `"tint"`, `"patch"`).
    RootProp(String),
    /// Singleton fluent modifier (e.g. `"tint"`, `"time"`, `"colorGrade"`).
    Modifier(String),
    /// Mutually exclusive fluent modifier group (e.g. `"visibility"` across `.show()` / `.hide()`).
    ExclusiveGroup(String),
    /// Repeatable `OrderedList` / `Sequential` fluent modifier addressed by occurrence index
    /// and optional session-stable item ID (e.g. `.pose("smile")`).
    ModifierOccurrence {
        method: String,
        occurrence: usize,
        stable_id: Option<StableItemId>,
    },
    /// Named field inside a `Struct`, `.{ ... }` `PartialRecord`, or `.hson` map.
    Field(String),
    /// Individual numeric/color component channel (`0..4`).
    Channel(u8),
    /// Element inside a sequence (`[...]` list or `(...)` tuple).
    ListIndex(usize),
    /// Dynamic key entry inside a `ValueDomain::Map`.
    MapKey(String),
    /// Payload slot of an active `Enum` variant or `Union` member.
    VariantPayload {
        variant: String,
        prop: String,
    },
}

/// Logical hierarchical property path within a [`TargetId`], usable directly as an incremental
/// UI reconciliation key (`Eq + Ord + Hash`) (§2.2.1, §7.1).
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PropertyPath(pub Vec<PathSegment>);

impl PropertyPath {
    pub const fn root() -> Self {
        Self(Vec::new())
    }

    pub fn new(segments: Vec<PathSegment>) -> Self {
        Self(segments)
    }

    pub fn root_prop(id: impl Into<String>) -> Self {
        Self(vec![PathSegment::RootProp(id.into())])
    }

    pub fn modifier(method: impl Into<String>) -> Self {
        Self(vec![PathSegment::Modifier(method.into())])
    }

    pub fn exclusive_group(group: impl Into<String>) -> Self {
        Self(vec![PathSegment::ExclusiveGroup(group.into())])
    }

    pub fn field(name: impl Into<String>) -> Self {
        Self(vec![PathSegment::Field(name.into())])
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn segments(&self) -> &[PathSegment] {
        &self.0
    }

    pub fn child(&self, segment: PathSegment) -> Self {
        let mut next = self.0.clone();
        next.push(segment);
        Self(next)
    }

    pub fn child_field(&self, field: impl Into<String>) -> Self {
        self.child(PathSegment::Field(field.into()))
    }

    pub fn child_channel(&self, channel: u8) -> Self {
        self.child(PathSegment::Channel(channel))
    }

    pub fn child_index(&self, index: usize) -> Self {
        self.child(PathSegment::ListIndex(index))
    }

    pub fn parent(&self) -> Option<Self> {
        if self.0.is_empty() {
            None
        } else {
            let mut next = self.0.clone();
            next.pop();
            Some(Self(next))
        }
    }

    /// Resolves a pure-data [`RelativePropPath`] (such as `"../hdr"`, `"../name"`, or `"../time"`)
    /// relative to `self`.
    pub fn resolve_relative(&self, rel: &RelativePropPath) -> Option<Self> {
        let mut stack = self.0.clone();
        for seg in rel.segments() {
            match seg {
                RelativePathSegment::Current => {}
                RelativePathSegment::Parent => {
                    if stack.pop().is_none() {
                        return None;
                    }
                }
                RelativePathSegment::Named(name) => {
                    // Match sibling conventions: if at root of an HKS invocation, resolve either
                    // as a sibling RootProp or Modifier; inside a Field/Record, resolve as Field.
                    let next_seg = match self.0.first() {
                        Some(
                            PathSegment::Modifier(_)
                            | PathSegment::ExclusiveGroup(_)
                            | PathSegment::ModifierOccurrence { .. },
                        ) if stack.is_empty() => PathSegment::Modifier(name.to_owned()),
                        Some(PathSegment::RootProp(_)) if stack.is_empty() => {
                            PathSegment::RootProp(name.to_owned())
                        }
                        _ => PathSegment::Field(name.to_owned()),
                    };
                    stack.push(next_seg);
                }
            }
        }
        Some(Self(stack))
    }
}

impl fmt::Display for PropertyPath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (idx, seg) in self.0.iter().enumerate() {
            if idx > 0 {
                formatter.write_str(".")?;
            }
            match seg {
                PathSegment::RootProp(name) | PathSegment::Field(name) => {
                    formatter.write_str(name)?;
                }
                PathSegment::Modifier(method) => write!(formatter, "{method}()")?,
                PathSegment::ExclusiveGroup(group) => write!(formatter, "group({group})")?,
                PathSegment::ModifierOccurrence {
                    method, occurrence, ..
                } => write!(formatter, "{method}()[{occurrence}]")?,
                PathSegment::Channel(ch) => write!(formatter, "ch{ch}")?,
                PathSegment::ListIndex(i) => write!(formatter, "[{i}]")?,
                PathSegment::MapKey(k) => write!(formatter, "[{k:?}]")?,
                PathSegment::VariantPayload { variant, prop } => {
                    write!(formatter, "({variant}).{prop}")?;
                }
            }
        }
        Ok(())
    }
}

/// Logical address of a property independent of transient byte offsets (§7.1).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PropertyAddress {
    pub document: DocumentId,
    pub target: TargetId,
    pub path: PropertyPath,
}

impl PropertyAddress {
    pub fn new(
        document: impl Into<DocumentId>,
        target: TargetId,
        path: PropertyPath,
    ) -> Self {
        Self {
            document: document.into(),
            target,
            path,
        }
    }

    pub fn with_path(&self, path: PropertyPath) -> Self {
        Self {
            document: self.document.clone(),
            target: self.target.clone(),
            path,
        }
    }

    pub fn child(&self, segment: PathSegment) -> Self {
        self.with_path(self.path.child(segment))
    }
}

/// Exact generation-stamped source anchor captured when a snapshot is read (§7.1).
///
/// Write/remove operations verify `source_generation` and `stable_item_id` against the current
/// document state so stale asynchronous UI events are cleanly rejected instead of corrupting
/// shifted source spans.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EditAnchor {
    pub source_generation: u64,
    pub signature: SignatureKey,
    pub source_span: Span,
    pub stable_item_id: Option<StableItemId>,
}

impl EditAnchor {
    pub fn new(
        source_generation: u64,
        signature: impl Into<SignatureKey>,
        source_span: Span,
    ) -> Self {
        Self {
            source_generation,
            signature: signature.into(),
            source_span,
            stable_item_id: None,
        }
    }

    pub fn with_stable_item_id(mut self, item_id: StableItemId) -> Self {
        self.stable_item_id = Some(item_id);
        self
    }
}

/// Token stamping an in-flight UI widget drag, popover, or text edit to a specific session and
/// form generation (§7.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct InteractionToken {
    pub session_id: SessionId,
    pub form_generation: u64,
    pub interaction_id: u64,
}

/// Bitmask of RGBA / Vec4 channels (`0b0001` = ch0/R, `0b0010` = ch1/G, `0b0100` = ch2/B, `0b1000` = ch3/A),
/// layout-compatible with `hiraku_petals::ColorPanelChange::changed_mask` (§7.3 P0).
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct ChannelMask(pub u8);

impl ChannelMask {
    pub const NONE: Self = Self(0);
    pub const CH0: Self = Self(1 << 0);
    pub const CH1: Self = Self(1 << 1);
    pub const CH2: Self = Self(1 << 2);
    pub const CH3: Self = Self(1 << 3);
    pub const R: Self = Self::CH0;
    pub const G: Self = Self::CH1;
    pub const B: Self = Self::CH2;
    pub const A: Self = Self::CH3;
    pub const RGB: Self = Self(0b0111);
    pub const RGBA: Self = Self(0b1111);
    pub const ALL: Self = Self(0xFF);

    pub const fn from_bits(bits: u8) -> Self {
        Self(bits)
    }

    pub const fn bits(self) -> u8 {
        self.0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn for_channel(channel: u8) -> Self {
        if channel < 8 {
            Self(1u8 << channel)
        } else {
            Self::NONE
        }
    }

    pub const fn first_n(count: usize) -> Self {
        if count >= 8 {
            Self::ALL
        } else if count == 0 {
            Self::NONE
        } else {
            Self(((1u16 << count) - 1) as u8)
        }
    }

    pub const fn contains(self, channel: u8) -> bool {
        channel < 8 && (self.0 & (1u8 << channel)) != 0
    }

    pub fn insert(&mut self, channel: u8) {
        if channel < 8 {
            self.0 |= 1u8 << channel;
        }
    }

    pub fn remove(&mut self, channel: u8) {
        if channel < 8 {
            self.0 &= !(1u8 << channel);
        }
    }

    pub const fn intersection(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }
}

impl BitAnd for ChannelMask {
    type Output = Self;

    fn bitand(self, rhs: Self) -> Self::Output {
        Self(self.0 & rhs.0)
    }
}

impl BitAndAssign for ChannelMask {
    fn bitand_assign(&mut self, rhs: Self) {
        self.0 &= rhs.0;
    }
}

impl BitOr for ChannelMask {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for ChannelMask {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl Not for ChannelMask {
    type Output = Self;

    fn not(self) -> Self::Output {
        Self(!self.0)
    }
}

/// Per-channel state inside [`ReadValue::Composite`] (§7.2–7.3).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ChannelRead {
    Literal {
        value: NumericLiteral,
        raw_spelling: String,
    },
    Driven {
        expr_source: String,
        mode: ExpressionMode,
    },
    Omitted {
        default: Option<NumericLiteral>,
    },
    Mixed,
    Invalid {
        raw_text: String,
    },
}

impl ChannelRead {
    pub fn literal_int(value: i64, raw_spelling: impl Into<String>) -> Self {
        Self::Literal {
            value: NumericLiteral::Int(value),
            raw_spelling: raw_spelling.into(),
        }
    }

    pub fn literal_float(value: f64, raw_spelling: impl Into<String>) -> Self {
        Self::Literal {
            value: NumericLiteral::Float(value),
            raw_spelling: raw_spelling.into(),
        }
    }

    pub const fn is_driven(&self) -> bool {
        matches!(self, Self::Driven { .. })
    }

    pub const fn is_writable_literal_or_omitted(&self) -> bool {
        matches!(self, Self::Literal { .. } | Self::Omitted { .. } | Self::Mixed)
    }

    pub fn effective_number(&self) -> Option<NumericLiteral> {
        match self {
            Self::Literal { value, .. } => Some(*value),
            Self::Omitted { default } => *default,
            Self::Driven { .. } | Self::Mixed | Self::Invalid { .. } => None,
        }
    }

    pub fn to_lossy_f64(&self) -> Option<f64> {
        self.effective_number().map(NumericLiteral::to_lossy_f64)
    }

    pub fn driver_expression(&self) -> Option<&str> {
        match self {
            Self::Driven { expr_source, .. } => Some(expr_source.as_str()),
            _ => None,
        }
    }
}

/// Orthogonal value payload of a [`PropertySnapshot`] (§7.2).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ReadValue {
    Literal {
        value: PropertyLiteral,
        raw_spelling: Option<String>,
    },
    Driven {
        expr_source: String,
        mode: ExpressionMode,
        inferred_type_ok: bool,
    },
    Composite {
        channels: Vec<ChannelRead>,
    },
    Omitted {
        effective_default: Option<PropertyLiteral>,
    },
    Mixed,
    Invalid {
        raw_text: String,
        message: String,
    },
}

impl ReadValue {
    pub fn as_literal(&self) -> Option<&PropertyLiteral> {
        match self {
            Self::Literal { value, .. } => Some(value),
            _ => None,
        }
    }

    pub fn effective_literal(&self) -> Option<&PropertyLiteral> {
        match self {
            Self::Literal { value, .. } => Some(value),
            Self::Omitted { effective_default } => effective_default.as_ref(),
            _ => None,
        }
    }

    pub fn raw_spelling(&self) -> Option<&str> {
        match self {
            Self::Literal { raw_spelling, .. } => raw_spelling.as_deref(),
            _ => None,
        }
    }

    pub const fn is_driven(&self) -> bool {
        matches!(self, Self::Driven { .. })
    }

    pub const fn is_mixed(&self) -> bool {
        matches!(self, Self::Mixed)
    }

    pub fn has_driven_channel(&self) -> bool {
        match self {
            Self::Driven { .. } => true,
            Self::Composite { channels } => channels.iter().any(ChannelRead::is_driven),
            _ => false,
        }
    }
}

/// Orthogonal source presence state distinguishing omitted defaults from explicit overrides
/// (including hand-authored values equal to the default) (§7.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Presence {
    Absent,
    Explicit,
    Mixed,
}

/// Concrete source mutation performed when the user clicks `Revert` (`↺`) (§4.7, §5.5, §7.2).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum RevertSemantics {
    /// Deletes an optional fluent modifier link (e.g. `.tint(...)`, `.time(300ms)`).
    RemoveFluentModifier {
        method: String,
    },
    /// Deletes an optional call argument and labels any shifted trailing positional arguments.
    OmitCallArgument {
        param: ParamId,
    },
    /// Deletes a field from a `.{ ... }` record patch or `.hson` map while honoring
    /// [`EmptyContainerPolicy`] on ancestor containers.
    RemoveRecordKey {
        key: String,
        parent_policy: EmptyContainerPolicy,
    },
    /// Rewrites a required parameter or field in place to its declared default literal.
    WriteDefaultLiteral(PropertyLiteral),
}

impl RevertSemantics {
    /// Descriptive human-readable summary suitable for the `Revert` (`↺`) button tooltip.
    pub fn description(&self) -> String {
        match self {
            Self::RemoveFluentModifier { method } => format!("Remove .{method}(...) modifier"),
            Self::OmitCallArgument { .. } => "Omit argument to restore parameter default".into(),
            Self::RemoveRecordKey { key, .. } => format!("Remove `{key}` override"),
            Self::WriteDefaultLiteral(_) => "Reset to default value".into(),
        }
    }
}

/// Orthogonal override & revert semantics for Unity-style 2px accent bars and `↺` buttons (§7.2).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum OverrideState {
    /// Property is absent in source and taking its implicit/default behavior.
    DefaultImplicit,
    /// Property is explicitly authored in source and can be reverted via `revert`.
    ExplicitOverride {
        revert: RevertSemantics,
    },
    /// Property is a required slot that cannot be omitted (optionally resettable to a seed/default literal).
    RequiredValue {
        reset_default: Option<PropertyLiteral>,
    },
    /// Multi-selection targets disagree on override status.
    Mixed {
        can_revert_any: bool,
    },
}

impl OverrideState {
    pub const fn show_override_accent(&self) -> bool {
        matches!(
            self,
            Self::ExplicitOverride { .. } | Self::Mixed { can_revert_any: true }
        )
    }

    pub fn revert_semantics(&self) -> Option<&RevertSemantics> {
        match self {
            Self::ExplicitOverride { revert } => Some(revert),
            _ => None,
        }
    }
}

/// Per-snapshot interaction permissions and preview capabilities (§7.2–7.3, §8).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PropertyCapabilities {
    pub can_write: bool,
    pub can_revert: bool,
    pub allow_driver: bool,
    pub expression_modes: Vec<ExpressionMode>,
    pub preview: PreviewCapability,
    /// Mask of channels that may be written by literal/color/vector edits (`Driven` channels are cleared).
    pub writable_channels: ChannelMask,
    pub read_only_reason: Option<String>,
}

impl Default for PropertyCapabilities {
    fn default() -> Self {
        Self {
            can_write: true,
            can_revert: false,
            allow_driver: false,
            expression_modes: Vec::new(),
            preview: PreviewCapability::None,
            writable_channels: ChannelMask::ALL,
            read_only_reason: None,
        }
    }
}

/// Property-scoped diagnostic badge payload attached to a [`PropertySnapshot`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PropertyDiagnostic {
    pub severity: DiagnosticSeverity,
    pub code: Option<String>,
    pub message: String,
    pub span: Option<Span>,
}

/// Complete orthogonal read snapshot returned to Layer-3 Drawers and `PropertyRowShell` (§7.2).
#[derive(Clone, Debug, PartialEq)]
pub struct PropertySnapshot {
    pub value: ReadValue,
    pub presence: Presence,
    pub override_state: OverrideState,
    pub capabilities: PropertyCapabilities,
    pub diagnostics: Vec<PropertyDiagnostic>,
    pub anchor: Option<EditAnchor>,
}

impl PropertySnapshot {
    pub const fn is_overridden(&self) -> bool {
        self.override_state.show_override_accent()
    }

    /// Projects up to 4 locked channel expression labels for `PetalsColorPanelProps::locked_channels`.
    pub fn locked_rgba_channels(&self) -> [Option<String>; 4] {
        let mut locks = [None, None, None, None];
        if let ReadValue::Composite { channels } = &self.value {
            for (idx, ch) in channels.iter().take(4).enumerate() {
                if let ChannelRead::Driven { expr_source, .. } = ch {
                    locks[idx] = Some(expr_source.clone());
                }
            }
        }
        locks
    }

    /// Projects this snapshot into a 3-valued [`ConditionValue`] for [`hiraku_schema::eval_condition`].
    pub fn to_condition_value(&self) -> ConditionValue {
        match &self.value {
            ReadValue::Literal { value, .. } => ConditionValue::Known(value.clone()),
            ReadValue::Omitted { effective_default } => ConditionValue::Unset {
                effective_default: effective_default.clone(),
            },
            ReadValue::Composite { channels } => {
                if channels.iter().any(ChannelRead::is_driven) {
                    return ConditionValue::DynamicOrUnknown {
                        is_set: Some(self.presence == Presence::Explicit),
                    };
                }
                if channels
                    .iter()
                    .any(|ch| matches!(ch, ChannelRead::Mixed | ChannelRead::Invalid { .. }))
                {
                    return ConditionValue::DynamicOrUnknown {
                        is_set: (self.presence != Presence::Mixed)
                            .then_some(self.presence == Presence::Explicit),
                    };
                }
                let mut nums = Vec::with_capacity(channels.len());
                for ch in channels {
                    let Some(n) = ch.effective_number() else {
                        return ConditionValue::Unset {
                            effective_default: None,
                        };
                    };
                    nums.push(n);
                }
                if self.presence == Presence::Absent {
                    ConditionValue::Unset {
                        effective_default: Some(PropertyLiteral::Vector(nums)),
                    }
                } else {
                    ConditionValue::Known(PropertyLiteral::Vector(nums))
                }
            }
            ReadValue::Driven { .. } => ConditionValue::DynamicOrUnknown { is_set: Some(true) },
            ReadValue::Mixed => ConditionValue::DynamicOrUnknown { is_set: None },
            ReadValue::Invalid { .. } => ConditionValue::DynamicOrUnknown {
                is_set: (self.presence != Presence::Mixed)
                    .then_some(self.presence == Presence::Explicit),
            },
        }
    }
}

/// Snapshot of a single repeatable `.pose(...)` or list entry carrying a session-stable item ID.
#[derive(Clone, Debug, PartialEq)]
pub struct OrderedListItemSnapshot {
    pub occurrence: usize,
    pub item_id: StableItemId,
    pub address: PropertyAddress,
    pub snapshot: PropertySnapshot,
}

/// Masked per-channel edit payload for `Color` and `VecN` composite writes (§7.3 P0).
///
/// Even if a UI caller passes `ChannelMask::RGBA`, [`super::HksSourceBackend`] intersects
/// `changed_mask` with the target call's actual writable literal channel mask so `Driven` channels
/// (`fadeAlpha`, `calcAlpha()`, `r`, `b`, `a`) are never overwritten.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChannelEdit {
    pub changed_mask: ChannelMask,
    pub values: Vec<NumericLiteral>,
}

impl ChannelEdit {
    pub fn new(changed_mask: ChannelMask, values: Vec<NumericLiteral>) -> Self {
        Self {
            changed_mask,
            values,
        }
    }

    /// Builds a [`ChannelEdit`] directly from `PetalsColorPanel`'s normalized `rgba: [f32; 4]` and
    /// `changed_mask: u8`, encoding channels according to `encoding`.
    pub fn from_rgba_f32(rgba: [f32; 4], changed_mask: u8, encoding: ColorEncoding) -> Self {
        let values = rgba
            .into_iter()
            .map(|v| match encoding {
                ColorEncoding::Byte255 | ColorEncoding::HexString => {
                    let byte = (f64::from(v) * 255.0).round().clamp(0.0, 255.0) as i64;
                    NumericLiteral::Int(byte)
                }
                ColorEncoding::Float01 => NumericLiteral::Float(f64::from(v)),
            })
            .collect();
        Self {
            changed_mask: ChannelMask::from_bits(changed_mask),
            values,
        }
    }

    pub fn rgba_bytes(rgba: [i64; 4], changed_mask: ChannelMask) -> Self {
        Self {
            changed_mask,
            values: rgba.into_iter().map(NumericLiteral::Int).collect(),
        }
    }

    pub fn single_channel(channel: u8, value: NumericLiteral, channel_count: usize) -> Self {
        let len = channel_count.max(usize::from(channel) + 1);
        let mut values = vec![NumericLiteral::Int(0); len];
        values[usize::from(channel)] = value;
        Self {
            changed_mask: ChannelMask::for_channel(channel),
            values,
        }
    }
}

/// Atomic mutation operation issued by a Layer-3 Drawer against a [`super::PropertySession`] (§2.2.2, §7.3).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum LeafWrite {
    /// Sets a property to a constant literal. On composite projections, `Driven` channels remain
    /// write-protected by the backend's `writable_literal_mask`.
    SetLiteral(PropertyLiteral),
    /// Updates only the channels selected in `ChannelEdit::changed_mask` (intersected with
    /// the backend's writable non-driven channels).
    SetChannels(ChannelEdit),
    /// Binds the whole property (`channel: None`) or one composite channel (`channel: Some(idx)`)
    /// to an HKS runtime/reactive expression.
    SetDriverExpr {
        channel: Option<u8>,
        expr_source: String,
        mode: ExpressionMode,
    },
    /// Unbinds an `fx` driver expression back to a literal value.
    ClearDriver {
        channel: Option<u8>,
        restore_literal: PropertyLiteral,
    },
    /// Switches the active variant of a payload `Enum` or `Union`.
    SelectVariant {
        variant: String,
        payload: Vec<PropertyLiteral>,
    },
    /// Inserts or appends an item in a `List` or `FluentCardinality::OrderedList` (e.g. `.pose(...)`).
    InsertListItem {
        index: Option<usize>,
        value: PropertyLiteral,
    },
    /// Removes an item from a `List` or `OrderedList`, verifying `expected_item_id` when supplied.
    RemoveListItem {
        index: usize,
        expected_item_id: Option<StableItemId>,
    },
    /// Reorders an item within a `List` or `OrderedList`, verifying `expected_item_id` when supplied.
    MoveListItem {
        from: usize,
        to: usize,
        expected_item_id: Option<StableItemId>,
    },
    /// Inserts or updates a dynamic key-value entry in a `ValueDomain::Map`.
    SetMapEntry {
        key: String,
        value: PropertyLiteral,
    },
    /// Deletes a dynamic key-value entry from a `ValueDomain::Map`.
    RemoveMapEntry {
        key: String,
    },
    /// Appends a new `FluentCardinality::Sequential` modifier occurrence (e.g. `.play(...)`) to
    /// the chain instead of modifying an existing occurrence in-place.
    AppendSequentialModifier(Box<LeafWrite>),
}

/// Session-local non-persistent cache remembering pre-`fx` literals and inactive `Enum` / `Union`
/// variant payloads so toggling `Literal <-> fx` or switching variants never loses user drafts (§2.3).
#[derive(Clone, Debug, Default)]
pub struct SessionDraftCache {
    pre_driver_literals: BTreeMap<(PropertyAddress, Option<u8>), PropertyLiteral>,
    variant_payloads: BTreeMap<(PropertyAddress, String), Vec<PropertyLiteral>>,
    raw_spellings: BTreeMap<PropertyAddress, String>,
}

impl SessionDraftCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn remember_pre_driver_literal(
        &mut self,
        address: &PropertyAddress,
        channel: Option<u8>,
        literal: PropertyLiteral,
    ) {
        self.pre_driver_literals
            .insert((address.clone(), channel), literal);
    }

    pub fn pre_driver_literal(
        &self,
        address: &PropertyAddress,
        channel: Option<u8>,
    ) -> Option<&PropertyLiteral> {
        self.pre_driver_literals.get(&(address.clone(), channel))
    }

    pub fn remember_variant_payload(
        &mut self,
        address: &PropertyAddress,
        variant: impl Into<String>,
        payload: Vec<PropertyLiteral>,
    ) {
        self.variant_payloads
            .insert((address.clone(), variant.into()), payload);
    }

    pub fn variant_payload(
        &self,
        address: &PropertyAddress,
        variant: &str,
    ) -> Option<&[PropertyLiteral]> {
        self.variant_payloads
            .get(&(address.clone(), variant.trim_start_matches('.').to_owned()))
            .or_else(|| self.variant_payloads.get(&(address.clone(), variant.to_owned())))
            .map(Vec::as_slice)
    }

    pub fn remember_raw_spelling(&mut self, address: &PropertyAddress, spelling: impl Into<String>) {
        self.raw_spellings.insert(address.clone(), spelling.into());
    }

    pub fn raw_spelling(&self, address: &PropertyAddress) -> Option<&str> {
        self.raw_spellings.get(address).map(String::as_str)
    }

    pub fn clear(&mut self) {
        self.pre_driver_literals.clear();
        self.variant_payloads.clear();
        self.raw_spellings.clear();
    }
}
