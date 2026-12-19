use crate::icons::Icon;
use hiraku_engine::authoring::{AssetHint, FluentPropertyMeta, ScriptDomain};
use std::collections::{BTreeMap, BTreeSet};

macro_rules! ids {
    ($($name:ident),*) => {$(
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(pub usize);
    )*};
}

ids!(
    OperationId,
    ConstructorId,
    BuilderId,
    MethodId,
    SignatureId,
    TypeId
);

/// HKS spelling, including nullable markers and type arguments.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TypeRef(pub String);

impl TypeRef {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for TypeRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResultContract {
    Unit,
    Never,
    Value(TypeRef),
    UiEffect,
    Builder {
        builder_type: String,
        has_commit: bool,
        has_await: bool,
        has_cancel: bool,
    },
    Operation {
        operation_type: String,
        has_await: bool,
        has_cancel: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecutionContract {
    pub result: ResultContract,
    pub requires_trailing_block: bool,
}

impl ExecutionContract {
    pub fn allows_await(&self) -> bool {
        matches!(
            self.result,
            ResultContract::Builder {
                has_await: true,
                ..
            } | ResultContract::Operation {
                has_await: true,
                ..
            }
        )
    }
    pub fn allows_cancel(&self) -> bool {
        matches!(
            self.result,
            ResultContract::Builder {
                has_cancel: true,
                ..
            } | ResultContract::Operation {
                has_cancel: true,
                ..
            }
        )
    }
    pub fn allows_commit(&self) -> bool {
        matches!(
            self.result,
            ResultContract::Builder {
                has_commit: true,
                ..
            }
        )
    }
    pub fn allows_deferred_handle(&self) -> bool {
        self.allows_await()
    }
    pub fn allows_result_binding(&self) -> bool {
        matches!(
            self.result,
            ResultContract::Value(_)
                | ResultContract::Builder { .. }
                | ResultContract::Operation { .. }
        )
    }
    pub fn is_ui_effect(&self) -> bool {
        matches!(self.result, ResultContract::UiEffect)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum OperationCategory {
    Persistence,
    SaveSlots,
    Dialogue,
    Scene,
    Character,
    Camera,
    Stage,
    Audio,
    Ui,
    StoryFlow,
    Timing,
    System,
}

#[derive(Debug, Clone)]
pub struct PresentationMeta {
    pub title: String,
    pub subtitle: &'static str,
    pub category: OperationCategory,
    pub icon: Icon,
    pub accent_rgb: [u8; 3],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParamValueKind {
    ProfileKey,
    SaveSlot,
    Bool,
    Int,
    Float,
    Duration,
    String,
    Enum(Vec<String>),
    Handle(String),
    Any,
    Custom,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParamSpec {
    pub name: String,
    pub label: String,
    pub kind: ParamValueKind,
    pub ty: TypeRef,
    pub asset_hint: AssetHint,
    pub optional: bool,
    pub nullable: bool,
}

#[derive(Debug, Clone)]
pub struct SignatureSpec {
    pub id: SignatureId,
    pub type_parameters: Vec<String>,
    pub params: Vec<ParamSpec>,
    pub variadic: Option<TypeRef>,
    pub return_type: TypeRef,
}

#[derive(Debug, Clone)]
pub struct OperationSpec {
    pub id: OperationId,
    pub domain: ScriptDomain,
    pub callee: String,
    pub presentation: PresentationMeta,
    pub signature: SignatureSpec,
    pub execution: ExecutionContract,
    pub constructor: Option<ConstructorId>,
}

#[derive(Debug, Clone)]
pub struct ConstructorSpec {
    pub id: ConstructorId,
    pub callee: String,
    pub builder_type: String,
    pub operation: OperationId,
    pub signature: SignatureId,
}

#[derive(Debug, Clone)]
pub struct BuilderSpec {
    pub id: BuilderId,
    pub type_name: String,
    pub methods: Vec<MethodSpec>,
}

#[derive(Debug, Clone)]
pub struct MethodSpec {
    pub id: MethodId,
    pub name: String,
    pub signature: SignatureSpec,
    pub property: FluentPropertyMeta,
    pub is_terminal: bool,
    pub is_statement_commit: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyValidationError {
    Blank,
    InvalidSlotCharacter,
}

pub fn validate_save_slot_key(key: &str) -> Result<&str, KeyValidationError> {
    if key.is_empty() {
        return Err(KeyValidationError::Blank);
    }
    if !key
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err(KeyValidationError::InvalidSlotCharacter);
    }
    Ok(key)
}

pub fn validate_profile_key(key: &str) -> Result<&str, KeyValidationError> {
    (!key.trim().is_empty())
        .then_some(key)
        .ok_or(KeyValidationError::Blank)
}

/// Group full keys by their parent namespace. The empty namespace holds root keys.
pub fn group_profile_keys_by_prefix(
    keys: impl IntoIterator<Item = impl AsRef<str>>,
) -> BTreeMap<String, Vec<String>> {
    let mut groups = BTreeMap::<String, Vec<String>>::new();
    for key in keys
        .into_iter()
        .map(|s| s.as_ref().to_owned())
        .collect::<BTreeSet<_>>()
    {
        let prefix = key.rsplit_once('/').map_or("", |(p, _)| p);
        groups.entry(prefix.to_owned()).or_default().push(key);
    }
    groups
}
