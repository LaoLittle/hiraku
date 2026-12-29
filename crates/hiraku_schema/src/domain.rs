//! Orthogonal logical value domains and semantic property subtypes (§6.1–6.2).

use std::fmt;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::{
    containers::{EnumSchema, StructSchema},
    dimension::{DimensionConstraints, DimensionValue},
    identity::{EnumSchemaRef, StructSchemaRef},
    literal::{DurationSyntax, NumericLiteral, PropertyLiteral},
    meta::{EmptyContainerPolicy, UiMeta},
    numeric::{NumericPolicy, SchemaValidationError},
};

/// Numeric component scalar kind for [`ValueDomain::VecN`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ScalarKind {
    Int,
    UInt,
    #[default]
    Float,
}

/// Source-code literal encoding for color values, kept strictly orthogonal to color space (§1.2, §6.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ColorEncoding {
    /// `0..=255` integer channel literals (e.g. `Actor.tint(255, 128, 64, 200)`).
    #[default]
    Byte255,
    /// `0.0..=1.0` (or `> 1.0` in HDR) float channel literals (e.g. `UiNode.surface`, `Stage.setLightColor`).
    Float01,
    /// `"#RRGGBB"` or `"#RRGGBBAA"` hex string literal.
    HexString,
}

/// Expression evaluation and reactive binding mode for `fx` drivers (§6.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ExpressionMode {
    /// Evaluated eagerly at call execution time (e.g. `.at(position)` or `fadeAlpha`).
    #[default]
    Immediate,
    /// Reactive getter closure re-evaluated by UI runtime (e.g. `.at({ position })`).
    ReactiveGetter,
    /// Two-way or reactive state binding handle (`HksBindable<T>`).
    ReactiveBinding,
}

/// Engine-resolved project asset categories for single-row `AssetPath` pickers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AssetKind {
    Texture,
    Character,
    Music,
    Sfx,
    Voice,
    Script,
    Stage,
    Movie,
    Shader,
    Font,
    Model3d,
}

/// Project-wide symbol catalog domains for `CatalogSymbol` pickers.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CatalogDomain {
    CharacterId,
    AudioChannel,
    AudioTarget,
    StageId,
    ClipRegion,
    PostProcessEffect,
    ShaderEffect,
    UiRole,
    UiComponent,
    StoryScene,
    ProfileKey,
    Custom(String),
}

/// Stage sub-element categories queried via [`ScopedCatalogQuery::StageElement`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StageElementKind {
    Anchor,
    Camera,
    Light,
    Prop,
}

/// Parsed segment of a [`RelativePropPath`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RelativePathSegment<'a> {
    Current,
    Parent,
    Named(&'a str),
}

/// Pure-data relative property path used in [`ScopedCatalogQuery`] and [`crate::ConditionExpr`]
/// (e.g. `"../name"`, `"../hdr"`, `"../time"`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RelativePropPath(pub String);

impl RelativePropPath {
    pub fn new(path: impl Into<String>) -> Self {
        Self(path.into())
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    pub fn segments(&self) -> impl Iterator<Item = RelativePathSegment<'_>> {
        self.0.split('/').map(|seg| match seg {
            "." => RelativePathSegment::Current,
            ".." => RelativePathSegment::Parent,
            other => RelativePathSegment::Named(other),
        })
    }

    pub fn validate(&self) -> Result<(), SchemaValidationError> {
        if self.0.trim().is_empty() {
            return Err(SchemaValidationError::new(
                "RelativePropPath must not be empty",
            ));
        }
        if self.0.split('/').any(|segment| segment.trim().is_empty()) {
            return Err(SchemaValidationError::new(format!(
                "RelativePropPath `{}` contains an empty path segment",
                self.0
            )));
        }
        Ok(())
    }
}

impl From<&str> for RelativePropPath {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl From<String> for RelativePropPath {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl fmt::Display for RelativePropPath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Pure-data sibling-dependent catalog query replacing function-pointer `poll` callbacks.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ScopedCatalogQuery {
    CharacterPose {
        actor_source: RelativePropPath,
    },
    CharacterMotion {
        actor_source: RelativePropPath,
    },
    StageElement {
        stage_source: RelativePropPath,
        element_kind: StageElementKind,
    },
}

impl ScopedCatalogQuery {
    pub fn validate(&self) -> Result<(), SchemaValidationError> {
        match self {
            Self::CharacterPose { actor_source } | Self::CharacterMotion { actor_source } => {
                actor_source.validate()
            }
            Self::StageElement { stage_source, .. } => stage_source.validate(),
        }
    }
}

/// Semantic subtype controlling specialized widgets, color-space conversion, single-row asset
/// pickers, and context-sensitive catalog queries (§6.1).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum PropertySubType {
    #[default]
    None,
    /// Normalized `[0.0, 1.0]` factor slider.
    Factor,
    /// Percentage value (`50%` or `0..100%`).
    Percentage,
    /// Angle in degrees (`°`).
    AngleDeg,
    /// Duration value in seconds/milliseconds with explicit source literal syntax.
    DurationSec {
        literal_syntax: DurationSyntax,
    },
    /// Pixel length or offset (`px`).
    Pixel,
    /// Single-axis UI layout dimension (`Dim = Int | Float | Length`: `fit`/`fill`/`px`/`pct`/`vw`/`vh`)
    /// with property-role constraints (e.g. `.position` / `.minSize` disallow `fit`/`fill`).
    Dimension(DimensionConstraints),
    /// Dimensionless multiplier (`×`, e.g. audio gain, text speed).
    Multiplier,
    /// Gamma-encoded sRGB color (`PROP_COLOR_GAMMA`).
    ColorSrgb {
        alpha: bool,
        encoding: ColorEncoding,
    },
    /// Scene-linear color (`PROP_COLOR`), optionally HDR (`> 1.0`).
    ColorLinear {
        alpha: bool,
        hdr: bool,
        encoding: ColorEncoding,
    },
    /// 2D position `(x, y)` vector.
    Vec2Position,
    /// 2D size `(width, height)` vector with aspect-ratio lock capability.
    Vec2Size,
    /// 2D scale `(sx, sy)` vector.
    Vec2Scale,
    /// 4-edge rectangle inset/slice `(left, top, right, bottom)`.
    RectEdges4,
    /// 3D spatial position `(x, y, z)`.
    Vec3Position,
    /// 3D Euler angles `(pitch, yaw, roll)` in degrees.
    Vec3EulerDeg,
    /// Single-row combined asset thumbnail, text ID, and searchable dropdown picker.
    AssetPath(AssetKind),
    /// Single-row project symbol catalog picker.
    CatalogSymbol(CatalogDomain),
    /// Pure-data sibling-dependent dynamic catalog picker.
    ScopedCatalog(ScopedCatalogQuery),
    /// Dialogue or UI text supporting Hiraku markup tags (`#ruby`, etc.).
    MarkupText,
    /// Easing curve selector and preview.
    Easing,
}

impl PropertySubType {
    pub fn validate(&self) -> Result<(), SchemaValidationError> {
        match self {
            Self::CatalogSymbol(CatalogDomain::Custom(domain)) if domain.trim().is_empty() => {
                Err(SchemaValidationError::new(
                    "CatalogDomain::Custom name must not be empty",
                ))
            }
            Self::ScopedCatalog(query) => query.validate(),
            _ => Ok(()),
        }
    }
}

/// One structural branch of an untagged [`ValueDomain::Union`] (e.g. `Point | ActorSlot`) (§6.1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UnionMemberSchema {
    pub member_id: String,
    pub label: String,
    pub schema: PropertySchema,
}

impl UnionMemberSchema {
    pub fn validate(&self) -> Result<(), SchemaValidationError> {
        if self.member_id.trim().is_empty() {
            return Err(SchemaValidationError::new(
                "UnionMemberSchema.member_id must not be empty",
            ));
        }
        if self.label.trim().is_empty() {
            return Err(SchemaValidationError::new(
                "UnionMemberSchema.label must not be empty",
            ));
        }
        self.schema.validate()
    }
}

/// Logical value domain determining storage topology and base fallback drawer (§6.1).
///
/// `Enum`, `Union`, and `Optional` are kept strictly distinct so nominal enum constructors
/// (`.abs(x, y)`), structural type unions (`Point | ActorSlot`), and nullable values (`T?`)
/// retain their exact read/write source contracts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ValueDomain {
    Bool,
    Int,
    Float,
    String,
    /// Single-axis UI layout dimension (`Dim = Int | Float | Length`: `fit`, `fill`, `px`, `pct`, `vw`, `vh`).
    Dimension,
    /// Nominal enum type (unit or payload constructors) referenced by [`EnumSchemaRef`].
    Enum(EnumSchemaRef),
    /// Structural untagged union of two or more distinct member types (e.g. `Point | ActorSlot`).
    Union {
        members: Vec<UnionMemberSchema>,
    },
    /// Nullable / optional type (`T?` / `null`).
    Optional(Box<PropertySchema>),
    /// Fixed-dimension numeric vector (`dim` in `2..=4`).
    VecN {
        dim: u8,
        scalar: ScalarKind,
    },
    /// Logical color value (RGB 3-channel or RGBA 4-channel).
    Color,
    /// Structured record (`struct`, anonymous `.{ ... }` patch, or `.hson` map object).
    Struct(StructSchemaRef),
    /// Homogeneous ordered list.
    List {
        item: Box<PropertySchema>,
        min_len: Option<usize>,
        max_len: Option<usize>,
    },
    /// Dynamic key-value map (e.g. `characterVoiceVolumes`).
    Map {
        key_subtype: PropertySubType,
        value: Box<PropertySchema>,
    },
}

impl ValueDomain {
    pub const fn is_integer_only(&self) -> bool {
        matches!(
            self,
            Self::Int
                | Self::VecN {
                    scalar: ScalarKind::Int | ScalarKind::UInt,
                    ..
                }
        )
    }

    pub fn validate(&self) -> Result<(), SchemaValidationError> {
        match self {
            Self::Bool
            | Self::Int
            | Self::Float
            | Self::String
            | Self::Dimension
            | Self::Color => Ok(()),
            Self::Enum(schema_ref) => {
                if schema_ref.0.trim().is_empty() {
                    return Err(SchemaValidationError::new(
                        "ValueDomain::Enum schema ref must not be empty",
                    ));
                }
                Ok(())
            }
            Self::Struct(schema_ref) => {
                if schema_ref.0.trim().is_empty() {
                    return Err(SchemaValidationError::new(
                        "ValueDomain::Struct schema ref must not be empty",
                    ));
                }
                Ok(())
            }
            Self::Union { members } => {
                if members.len() < 2 {
                    return Err(SchemaValidationError::new(format!(
                        "ValueDomain::Union must declare at least 2 members, got {}",
                        members.len()
                    )));
                }
                for (index, member) in members.iter().enumerate() {
                    member.validate()?;
                    if members[..index]
                        .iter()
                        .any(|prev| prev.member_id == member.member_id)
                    {
                        return Err(SchemaValidationError::new(format!(
                            "duplicate UnionMemberSchema member_id `{}`",
                            member.member_id
                        )));
                    }
                }
                Ok(())
            }
            Self::Optional(inner) => inner.validate(),
            Self::VecN { dim, .. } => {
                if !(2..=4).contains(dim) {
                    return Err(SchemaValidationError::new(format!(
                        "ValueDomain::VecN dim must be in 2..=4, got {dim}"
                    )));
                }
                Ok(())
            }
            Self::List {
                item,
                min_len,
                max_len,
            } => {
                if let (Some(min), Some(max)) = (min_len, max_len)
                    && min > max
                {
                    return Err(SchemaValidationError::new(format!(
                        "ValueDomain::List min_len ({min}) must be <= max_len ({max})"
                    )));
                }
                item.validate()
            }
            Self::Map { key_subtype, value } => {
                key_subtype.validate()?;
                value.validate()
            }
        }
    }
}

/// Complete pure-data property declaration combining logical domain, semantic subtype, numeric
/// policy, container pruning policy, and UI presentation metadata.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PropertySchema {
    pub id: String,
    pub domain: ValueDomain,
    pub subtype: PropertySubType,
    pub numeric: Option<NumericPolicy>,
    pub empty_container_policy: EmptyContainerPolicy,
    pub meta: UiMeta,
}

impl PropertySchema {
    pub fn new(id: impl Into<String>, domain: ValueDomain) -> Self {
        let id = id.into();
        let meta = UiMeta {
            label: id.clone(),
            ..UiMeta::default()
        };
        Self {
            id,
            domain,
            subtype: PropertySubType::None,
            numeric: None,
            empty_container_policy: EmptyContainerPolicy::default(),
            meta,
        }
    }

    /// Creates a first-class [`ValueDomain::Dimension`] property with explicit [`DimensionConstraints`].
    pub fn dimension(id: impl Into<String>, constraints: DimensionConstraints) -> Self {
        let mut prop = Self::new(id, ValueDomain::Dimension);
        prop.subtype = PropertySubType::Dimension(constraints);
        prop
    }

    /// Creates a dimension property for `.size` / `.width` / `.height` (`fit`/`fill`/`px`/`pct`/`vw`/`vh`, `>= 0`).
    pub fn dimension_size(id: impl Into<String>) -> Self {
        Self::dimension(id, DimensionConstraints::size())
    }

    /// Creates a dimension property for `.minSize` / `.maxSize` (`px`/`pct`/`vw`/`vh`, `>= 0`).
    pub fn dimension_bounds(id: impl Into<String>) -> Self {
        Self::dimension(id, DimensionConstraints::bounds())
    }

    /// Creates a dimension property for `.position(x:, y:)` (`px`/`pct`/`vw`/`vh`, negative allowed).
    pub fn dimension_position(id: impl Into<String>) -> Self {
        Self::dimension(id, DimensionConstraints::position())
    }

    /// Validates that `literal` satisfies this property's value constraints (including
    /// [`DimensionConstraints`] for dimension properties, optional unwrapping, and recursive
    /// collection/union validation).
    pub fn validate_literal(&self, literal: &PropertyLiteral) -> Result<(), SchemaValidationError> {
        self.validate_literal_with_context(literal, None, None)
    }

    pub(crate) fn validate_literal_with_context(
        &self,
        literal: &PropertyLiteral,
        structs: Option<&IndexMap<StructSchemaRef, StructSchema>>,
        enums: Option<&IndexMap<EnumSchemaRef, EnumSchema>>,
    ) -> Result<(), SchemaValidationError> {
        literal.validate()?;
        if let ValueDomain::Optional(inner) = &self.domain {
            if matches!(literal, PropertyLiteral::Null) {
                return Ok(());
            }
            return inner.validate_literal_with_context(literal, structs, enums);
        }
        let dim_constraints = match (&self.domain, &self.subtype) {
            (_, PropertySubType::Dimension(constraints)) => Some(*constraints),
            (ValueDomain::Dimension, _) => Some(DimensionConstraints::default()),
            _ => None,
        };
        if let Some(constraints) = dim_constraints {
            let Some(dim) = DimensionValue::from_property_literal(literal) else {
                return Err(SchemaValidationError::new(format!(
                    "PropertySchema `{}` expects a valid Dimension literal",
                    self.id
                )));
            };
            return constraints.validate_value(dim);
        }

        match &self.domain {
            ValueDomain::Bool => {
                if !matches!(literal, PropertyLiteral::Bool(_)) {
                    return Err(SchemaValidationError::new(format!(
                        "PropertySchema `{}` expects a Bool literal",
                        self.id
                    )));
                }
            }
            ValueDomain::Int => {
                if !matches!(
                    literal,
                    PropertyLiteral::Number(NumericLiteral::Int(_) | NumericLiteral::UInt(_))
                ) {
                    return Err(SchemaValidationError::new(format!(
                        "PropertySchema `{}` expects an integer literal",
                        self.id
                    )));
                }
            }
            ValueDomain::Float => {
                if !matches!(literal, PropertyLiteral::Number(_)) {
                    return Err(SchemaValidationError::new(format!(
                        "PropertySchema `{}` expects a numeric literal",
                        self.id
                    )));
                }
            }
            ValueDomain::String => {
                if !matches!(literal, PropertyLiteral::String(_)) {
                    return Err(SchemaValidationError::new(format!(
                        "PropertySchema `{}` expects a String literal",
                        self.id
                    )));
                }
            }
            ValueDomain::Dimension | ValueDomain::Optional(_) => unreachable!(),
            ValueDomain::Enum(enum_ref) => match literal {
                PropertyLiteral::Enum {
                    variant, payload, ..
                } => {
                    if let Some(enum_schema) = enums.and_then(|map| map.get(enum_ref)) {
                        let Some(variant_schema) = enum_schema.variant(variant) else {
                            return Err(SchemaValidationError::new(format!(
                                "PropertySchema `{}` references unknown variant `{variant}` on EnumSchema `{enum_ref}`",
                                self.id
                            )));
                        };
                        if payload.len() != variant_schema.payload.len() {
                            return Err(SchemaValidationError::new(format!(
                                "PropertySchema `{}` variant `{variant}` on EnumSchema `{enum_ref}` expects {} payload item(s), got {}",
                                self.id,
                                variant_schema.payload.len(),
                                payload.len()
                            )));
                        }
                        for (arg, prop) in payload.iter().zip(variant_schema.payload.iter()) {
                            prop.validate_literal_with_context(arg, structs, enums)?;
                        }
                    }
                }
                PropertyLiteral::String(raw) => {
                    if let Some(enum_schema) = enums.and_then(|map| map.get(enum_ref)) {
                        let Some(variant_schema) = enum_schema.variant(raw) else {
                            return Err(SchemaValidationError::new(format!(
                                "PropertySchema `{}` references unknown variant `{raw}` on EnumSchema `{enum_ref}`",
                                self.id
                            )));
                        };
                        if !variant_schema.is_unit() {
                            return Err(SchemaValidationError::new(format!(
                                "PropertySchema `{}` variant `{raw}` on EnumSchema `{enum_ref}` requires payload arguments",
                                self.id
                            )));
                        }
                    }
                }
                _ => {
                    return Err(SchemaValidationError::new(format!(
                        "PropertySchema `{}` expects an Enum literal",
                        self.id
                    )));
                }
            },
            ValueDomain::Union { members } => {
                let mut first_err: Option<SchemaValidationError> = None;
                for member in members {
                    match member
                        .schema
                        .validate_literal_with_context(literal, structs, enums)
                    {
                        Ok(()) => return Ok(()),
                        Err(err) => {
                            if first_err.is_none() {
                                first_err = Some(err);
                            }
                        }
                    }
                }
                let detail = first_err
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "union has no members".to_owned());
                return Err(SchemaValidationError::new(format!(
                    "PropertySchema `{}` literal does not match any union member ({detail})",
                    self.id
                )));
            }
            ValueDomain::VecN { dim, scalar } => {
                let expected_len = *dim as usize;
                let check_num = |num: NumericLiteral| -> bool {
                    match scalar {
                        ScalarKind::Int | ScalarKind::UInt => {
                            matches!(num, NumericLiteral::Int(_) | NumericLiteral::UInt(_))
                        }
                        ScalarKind::Float => true,
                    }
                };
                match literal {
                    PropertyLiteral::Vector(channels) => {
                        if channels.len() != expected_len
                            || !channels.iter().copied().all(check_num)
                        {
                            return Err(SchemaValidationError::new(format!(
                                "PropertySchema `{}` expects a {expected_len}-component VecN literal",
                                self.id
                            )));
                        }
                    }
                    PropertyLiteral::List(items) => {
                        if items.len() != expected_len
                            || !items.iter().all(|item| {
                                matches!(item, PropertyLiteral::Number(num) if check_num(*num))
                            })
                        {
                            return Err(SchemaValidationError::new(format!(
                                "PropertySchema `{}` expects a {expected_len}-component VecN literal",
                                self.id
                            )));
                        }
                    }
                    _ => {
                        return Err(SchemaValidationError::new(format!(
                            "PropertySchema `{}` expects a VecN literal",
                            self.id
                        )));
                    }
                }
            }
            ValueDomain::Color => {
                let valid = match literal {
                    PropertyLiteral::Vector(channels) => matches!(channels.len(), 3 | 4),
                    PropertyLiteral::List(items) => {
                        matches!(items.len(), 3 | 4)
                            && items
                                .iter()
                                .all(|item| matches!(item, PropertyLiteral::Number(_)))
                    }
                    PropertyLiteral::String(_)
                    | PropertyLiteral::Record(_)
                    | PropertyLiteral::Enum { .. } => true,
                    _ => false,
                };
                if !valid {
                    return Err(SchemaValidationError::new(format!(
                        "PropertySchema `{}` expects a Color literal",
                        self.id
                    )));
                }
            }
            ValueDomain::Struct(struct_ref) => {
                let PropertyLiteral::Record(entries) = literal else {
                    return Err(SchemaValidationError::new(format!(
                        "PropertySchema `{}` expects a Record literal for Struct `{struct_ref}`",
                        self.id
                    )));
                };
                if let Some(struct_schema) = structs.and_then(|map| map.get(struct_ref)) {
                    for (field_name, field_value) in entries {
                        if let Some(field) = struct_schema.field(field_name) {
                            field.property.validate_literal_with_context(
                                field_value,
                                structs,
                                enums,
                            )?;
                        }
                    }
                }
            }
            ValueDomain::List {
                item,
                min_len,
                max_len,
            } => {
                let PropertyLiteral::List(items) = literal else {
                    return Err(SchemaValidationError::new(format!(
                        "PropertySchema `{}` expects a List literal",
                        self.id
                    )));
                };
                if let Some(min) = min_len
                    && items.len() < *min
                {
                    return Err(SchemaValidationError::new(format!(
                        "PropertySchema `{}` List literal length {} is below min_len ({min})",
                        self.id,
                        items.len()
                    )));
                }
                if let Some(max) = max_len
                    && items.len() > *max
                {
                    return Err(SchemaValidationError::new(format!(
                        "PropertySchema `{}` List literal length {} exceeds max_len ({max})",
                        self.id,
                        items.len()
                    )));
                }
                for element in items {
                    item.validate_literal_with_context(element, structs, enums)?;
                }
            }
            ValueDomain::Map { value, .. } => {
                let PropertyLiteral::Record(entries) = literal else {
                    return Err(SchemaValidationError::new(format!(
                        "PropertySchema `{}` expects a Record/Map literal",
                        self.id
                    )));
                };
                for entry_value in entries.values() {
                    value.validate_literal_with_context(entry_value, structs, enums)?;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn validate_nested_literals_with_context(
        &self,
        structs: &IndexMap<StructSchemaRef, StructSchema>,
        enums: &IndexMap<EnumSchemaRef, EnumSchema>,
    ) -> Result<(), SchemaValidationError> {
        if let Some(seed) = &self.meta.suggested_value {
            self.validate_literal_with_context(seed, Some(structs), Some(enums))?;
        }
        for pick in &self.meta.quick_picks {
            self.validate_literal_with_context(&pick.value, Some(structs), Some(enums))?;
        }
        match &self.domain {
            ValueDomain::Optional(inner) => {
                inner.validate_nested_literals_with_context(structs, enums)?;
            }
            ValueDomain::List { item, .. } => {
                item.validate_nested_literals_with_context(structs, enums)?;
            }
            ValueDomain::Map { value, .. } => {
                value.validate_nested_literals_with_context(structs, enums)?;
            }
            ValueDomain::Union { members } => {
                for member in members {
                    member
                        .schema
                        .validate_nested_literals_with_context(structs, enums)?;
                }
            }
            ValueDomain::Bool
            | ValueDomain::Int
            | ValueDomain::Float
            | ValueDomain::String
            | ValueDomain::Dimension
            | ValueDomain::Enum(_)
            | ValueDomain::VecN { .. }
            | ValueDomain::Color
            | ValueDomain::Struct(_) => {}
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<(), SchemaValidationError> {
        if self.id.trim().is_empty() {
            return Err(SchemaValidationError::new(
                "PropertySchema.id must not be empty",
            ));
        }
        self.domain.validate()?;
        self.subtype.validate()?;
        if let Some(policy) = &self.numeric {
            policy.validate()?;
            if self.domain.is_integer_only() {
                policy.authoring.validate_for_integer_domain()?;
            }
        }
        self.meta.validate()?;
        if let Some(seed) = &self.meta.suggested_value {
            self.validate_literal(seed)?;
        }
        for pick in &self.meta.quick_picks {
            self.validate_literal(&pick.value)?;
        }
        Ok(())
    }
}
