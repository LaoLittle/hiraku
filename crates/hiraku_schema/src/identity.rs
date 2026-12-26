//! Callable identity, formal parameter declarations, and semantic omission contracts (§6.4–6.5).

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{
    domain::{ExpressionMode, ValueDomain},
    literal::PropertyLiteral,
    numeric::SchemaValidationError,
};

/// Authoring and execution domain of a script or configuration schema.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum ScriptDomain {
    #[default]
    Story,
    Ui,
    Data,
}

/// Stable cross-process/plugin callable identifier (§6.5).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct CallableKey {
    pub domain: ScriptDomain,
    /// Optional module / namespace qualifier (e.g. `Some("scene")` for `scene.tintPicture`).
    pub module: Option<String>,
    /// Optional nominal receiver type for methods and fluent modifiers (e.g. `Some("ActorBuilder")`).
    pub receiver_type: Option<String>,
    /// Public callable name exposed to script or configuration (e.g. `"tintPicture"`, `"tint"`, `"bg"`).
    pub public_name: String,
}

impl CallableKey {
    pub fn global(domain: ScriptDomain, public_name: impl Into<String>) -> Self {
        Self {
            domain,
            module: None,
            receiver_type: None,
            public_name: public_name.into(),
        }
    }

    pub fn namespaced(
        domain: ScriptDomain,
        module: impl Into<String>,
        public_name: impl Into<String>,
    ) -> Self {
        Self {
            domain,
            module: Some(module.into()),
            receiver_type: None,
            public_name: public_name.into(),
        }
    }

    pub fn method(
        domain: ScriptDomain,
        receiver_type: impl Into<String>,
        public_name: impl Into<String>,
    ) -> Self {
        Self {
            domain,
            module: None,
            receiver_type: Some(receiver_type.into()),
            public_name: public_name.into(),
        }
    }

    /// Canonical display string combining module, receiver, and public name.
    pub fn qualified_name(&self) -> String {
        match (&self.module, &self.receiver_type) {
            (Some(module), Some(receiver)) => {
                format!("{module}.{receiver}::{}", self.public_name)
            }
            (Some(module), None) => format!("{module}.{}", self.public_name),
            (None, Some(receiver)) => format!("{receiver}::{}", self.public_name),
            (None, None) => self.public_name.clone(),
        }
    }

    pub fn validate(&self) -> Result<(), SchemaValidationError> {
        if self.public_name.trim().is_empty() {
            return Err(SchemaValidationError::new(
                "CallableKey.public_name must not be empty",
            ));
        }
        if let Some(module) = &self.module
            && module.trim().is_empty()
        {
            return Err(SchemaValidationError::new(
                "CallableKey.module must not be empty when present",
            ));
        }
        if let Some(receiver) = &self.receiver_type
            && receiver.trim().is_empty()
        {
            return Err(SchemaValidationError::new(
                "CallableKey.receiver_type must not be empty when present",
            ));
        }
        Ok(())
    }
}

impl fmt::Display for CallableKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{:?}:{}", self.domain, self.qualified_name())
    }
}

/// Stable identifier for one specific overload signature within an invocation (§6.5).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SignatureKey(pub String);

impl SignatureKey {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl From<&str> for SignatureKey {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl From<String> for SignatureKey {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl AsRef<str> for SignatureKey {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for SignatureKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Stable reference to a [`crate::StructSchema`] by canonical schema identifier.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct StructSchemaRef(pub String);

impl StructSchemaRef {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl From<&str> for StructSchemaRef {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl From<String> for StructSchemaRef {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl AsRef<str> for StructSchemaRef {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for StructSchemaRef {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Stable reference to an [`crate::EnumSchema`] by canonical schema identifier.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EnumSchemaRef(pub String);

impl EnumSchemaRef {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl From<&str> for EnumSchemaRef {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl From<String> for EnumSchemaRef {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl AsRef<str> for EnumSchemaRef {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for EnumSchemaRef {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Formal parameter coordinate (0-indexed excluding `self` and host context) (§4.6).
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct ParamId(pub u16);

impl ParamId {
    pub const fn new(index: u16) -> Self {
        Self(index)
    }

    pub const fn index(self) -> usize {
        self.0 as usize
    }

    pub const fn checked_offset(self, delta: u16) -> Option<Self> {
        match self.0.checked_add(delta) {
            Some(next) => Some(Self(next)),
            None => None,
        }
    }
}

/// Three-tier parameter naming decoupling internal identifiers, public call labels, and UI display
/// titles (§6.4).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParamNames {
    /// Underlying Rust or source declaration identifier (e.g. `"fade_in"`).
    pub rust_ident: String,
    /// Public external label accepted in labeled `.hks` call sites (e.g. `"fadeIn"`).
    pub external_label: String,
    /// Human-readable label displayed in the Inspector UI (e.g. `"Fade In"`).
    pub display_label: String,
}

impl ParamNames {
    pub fn new(
        rust_ident: impl Into<String>,
        external_label: impl Into<String>,
        display_label: impl Into<String>,
    ) -> Self {
        Self {
            rust_ident: rust_ident.into(),
            external_label: external_label.into(),
            display_label: display_label.into(),
        }
    }

    pub fn from_external(
        external_label: impl Into<String>,
        display_label: impl Into<String>,
    ) -> Self {
        let external = external_label.into();
        Self {
            rust_ident: external.clone(),
            external_label: external,
            display_label: display_label.into(),
        }
    }

    pub fn validate(&self) -> Result<(), SchemaValidationError> {
        if self.external_label.trim().is_empty() {
            return Err(SchemaValidationError::new(
                "ParamNames.external_label must not be empty",
            ));
        }
        if self.display_label.trim().is_empty() {
            return Err(SchemaValidationError::new(
                "ParamNames.display_label must not be empty",
            ));
        }
        Ok(())
    }
}

/// Semantic call-site omission contract for a formal parameter (§3.4).
///
/// Kept strictly distinct from [`crate::UiMeta::suggested_value`], which only seeds UI insertion.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum ParameterOmission {
    #[default]
    Required,
    /// Compile-time constant default value materialized when omitted at the call site.
    DefaultConst(PropertyLiteral),
    /// Trailing nullable parameter that implicitly binds `null` / `None` when omitted.
    ImplicitNone,
    /// Host/native trailing omission handled by the native implementation.
    NativeOmission,
}

impl ParameterOmission {
    pub const fn is_required(&self) -> bool {
        matches!(self, Self::Required)
    }

    pub const fn is_omittable(&self) -> bool {
        !self.is_required()
    }

    pub fn default_const(&self) -> Option<&PropertyLiteral> {
        match self {
            Self::DefaultConst(literal) => Some(literal),
            _ => None,
        }
    }

    pub fn validate(&self) -> Result<(), SchemaValidationError> {
        if let Self::DefaultConst(literal) = self {
            literal.validate()?;
        }
        Ok(())
    }
}

/// Formal parameter declaration on a callable overload signature (§3.4, §6.5).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ParamDecl {
    pub id: ParamId,
    pub names: ParamNames,
    /// Canonical type spelling in HKS / host signature (e.g. `"Float"`, `"Duration"`, `"String?"`).
    pub type_name: String,
    pub domain: ValueDomain,
    pub omission: ParameterOmission,
    /// Supported expression/driver binding modes (empty when literal-only).
    pub expression_modes: Vec<ExpressionMode>,
    /// True when this parameter represents a trailing callable/block body (e.g. `story.withInput`).
    pub is_trailing_callable: bool,
}

impl ParamDecl {
    pub fn validate(&self) -> Result<(), SchemaValidationError> {
        self.names.validate()?;
        if self.type_name.trim().is_empty() {
            return Err(SchemaValidationError::new(format!(
                "ParamDecl {:?} ({}) must have a non-empty type_name",
                self.id, self.names.external_label
            )));
        }
        self.domain.validate()?;
        self.omission.validate()?;
        if self.is_trailing_callable && self.omission.is_omittable() {
            return Err(SchemaValidationError::new(format!(
                "trailing callable parameter `{}` cannot declare an omittable default",
                self.names.external_label
            )));
        }
        Ok(())
    }
}

/// Syntactic and structural role of a callable or callable parameter (§9.2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CallableRole {
    #[default]
    Ordinary,
    TrailingBody,
    EventHandler,
    ReactiveGetter,
    ContentBuilder,
}
