//! Formal-parameter `ArgProjection` mapping call signatures onto logical Inspector properties (§4.6 P0).

use serde::{Deserialize, Serialize};

use crate::{
    domain::PropertySchema,
    identity::{ParamDecl, ParamId, StructSchemaRef},
    numeric::{NumericPolicy, SchemaValidationError},
};

/// Maps one logical composite channel (such as `"R"`, `"G"`, `"B"`, `"A"`, `"X"`, or `"Y"`) to a
/// formal [`ParamId`] on a callable overload (§4.6).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChannelProjection {
    pub channel_label: String,
    pub param: ParamId,
    /// Non-semantic UI seed used when materializing an omitted optional trailing channel.
    pub suggested_seed: f64,
    /// Optional per-channel numeric policy when composite channels carry distinct bounds
    /// (e.g. `@:colorSlice` RGB `0..=255` paired with alpha `0..=10`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub numeric: Option<NumericPolicy>,
}

impl ChannelProjection {
    pub fn new(
        channel_label: impl Into<String>,
        param: ParamId,
        suggested_seed: f64,
    ) -> Self {
        Self {
            channel_label: channel_label.into(),
            param,
            suggested_seed,
            numeric: None,
        }
    }

    pub fn with_numeric(mut self, numeric: Option<NumericPolicy>) -> Self {
        self.numeric = numeric;
        self
    }

    pub fn validate(&self) -> Result<(), SchemaValidationError> {
        if self.channel_label.trim().is_empty() {
            return Err(SchemaValidationError::new(
                "ChannelProjection.channel_label must not be empty",
            ));
        }
        if !self.suggested_seed.is_finite() {
            return Err(SchemaValidationError::new(format!(
                "ChannelProjection `{}` suggested_seed must be finite, got {}",
                self.channel_label, self.suggested_seed
            )));
        }
        if let Some(numeric) = &self.numeric {
            numeric.validate()?;
        }
        Ok(())
    }
}

/// Formal-parameter projection decoupling Inspector widgets from positional source argument order (§4.6 P0).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ArgProjection {
    /// 1:1 mapping to a single formal parameter `param`.
    Single {
        param: ParamId,
    },
    /// N:1 composite mapping aggregating multiple formal parameters (e.g. R, G, B, A) into one
    /// logical `Color` or `VecN` property.
    Composite {
        channels: Vec<ChannelProjection>,
    },
    /// Flattens a record/patch parameter (e.g. `story.withInput(.{ ... })`) inline according to `schema`.
    RecordExpand {
        param: ParamId,
        schema: StructSchemaRef,
    },
}

impl ArgProjection {
    pub const fn single(param: ParamId) -> Self {
        Self::Single { param }
    }

    pub fn record_expand(param: ParamId, schema: impl Into<StructSchemaRef>) -> Self {
        Self::RecordExpand {
            param,
            schema: schema.into(),
        }
    }

    /// Convenience constructor expanding a contiguous run of formal parameters starting at
    /// `start_param` into explicit [`ChannelProjection`] mappings (§4.6).
    pub fn composite_slice<I, S>(start_param: ParamId, channels: I) -> Self
    where
        I: IntoIterator<Item = (S, f64)>,
        S: Into<String>,
    {
        let mapped = channels
            .into_iter()
            .enumerate()
            .map(|(offset, (label, suggested_seed))| {
                let delta = u16::try_from(offset).unwrap_or(u16::MAX);
                let param = ParamId(start_param.0.saturating_add(delta));
                ChannelProjection::new(label, param, suggested_seed)
            })
            .collect();
        Self::Composite { channels: mapped }
    }

    /// Returns all formal [`ParamId`]s referenced by this projection in channel/declaration order.
    pub fn referenced_params(&self) -> Vec<ParamId> {
        match self {
            Self::Single { param } | Self::RecordExpand { param, .. } => vec![*param],
            Self::Composite { channels } => channels.iter().map(|ch| ch.param).collect(),
        }
    }

    pub fn covers_param(&self, target: ParamId) -> bool {
        match self {
            Self::Single { param } | Self::RecordExpand { param, .. } => *param == target,
            Self::Composite { channels } => channels.iter().any(|ch| ch.param == target),
        }
    }

    /// Validates this projection against an overload's formal parameter list `params`.
    pub fn validate(&self, params: &[ParamDecl]) -> Result<(), SchemaValidationError> {
        let lookup = |target: ParamId| -> Result<&ParamDecl, SchemaValidationError> {
            let decl = params.iter().find(|decl| decl.id == target).ok_or_else(|| {
                SchemaValidationError::new(format!(
                    "ArgProjection references unknown formal parameter {:?}",
                    target
                ))
            })?;
            if decl.is_trailing_callable {
                return Err(SchemaValidationError::new(format!(
                    "ArgProjection cannot target trailing callable parameter `{}` ({:?})",
                    decl.names.external_label, target
                )));
            }
            Ok(decl)
        };

        match self {
            Self::Single { param } => {
                lookup(*param)?;
                Ok(())
            }
            Self::Composite { channels } => {
                if channels.is_empty() {
                    return Err(SchemaValidationError::new(
                        "ArgProjection::Composite must declare at least one channel",
                    ));
                }
                for (index, channel) in channels.iter().enumerate() {
                    channel.validate()?;
                    lookup(channel.param)?;
                    if channels[..index]
                        .iter()
                        .any(|prev| prev.param == channel.param)
                    {
                        return Err(SchemaValidationError::new(format!(
                            "ArgProjection::Composite maps formal parameter {:?} more than once",
                            channel.param
                        )));
                    }
                }
                Ok(())
            }
            Self::RecordExpand { param, schema } => {
                if schema.0.trim().is_empty() {
                    return Err(SchemaValidationError::new(
                        "ArgProjection::RecordExpand schema ref must not be empty",
                    ));
                }
                lookup(*param)?;
                Ok(())
            }
        }
    }
}

/// Pairs an [`ArgProjection`] with the logical [`PropertySchema`] rendered by the Inspector.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProjectedProperty {
    pub projection: ArgProjection,
    pub property: PropertySchema,
}

impl ProjectedProperty {
    pub fn new(projection: ArgProjection, property: PropertySchema) -> Self {
        Self {
            projection,
            property,
        }
    }

    pub fn validate(&self, params: &[ParamDecl]) -> Result<(), SchemaValidationError> {
        self.projection.validate(params)?;
        self.property.validate()
    }
}
