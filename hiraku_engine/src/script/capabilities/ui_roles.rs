//! Nominal built-in UI roles and immediate printer effects.
use super::{StoryHostContext, StoryEffect};
use hiraku_script::{ScriptType, SymbolId, Value};
use hiraku_script::native::{HksNativeType, HksScriptType, NativeError, NativeRegistry};
use serde::{Deserialize, Serialize};

macro_rules! roles {
    ($($variant:ident => $key:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub(crate) enum UiRole { $($variant),+ }

        impl UiRole {
            pub(crate) const ALL: &'static [Self] = &[$(Self::$variant),+];
            pub(crate) const fn as_key(self) -> &'static str {
                match self { $(Self::$variant => $key),+ }
            }
            pub(crate) fn from_key(key: &str) -> Option<Self> {
                match key {
                    $($key => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }
    };
}

roles! {
    Loading => "loading", Title => "title", Settings => "settings",
    Dialogue => "dialogue", Choice => "choice", Menu => "menu",
    History => "history", Book => "book", Save => "save", Load => "load",
    Gallery => "gallery",
}

// BHSON map keys expose strings, not enum deserializers. Keep role keys and
// role values on the same strict, allocation-free string representation.
impl Serialize for UiRole {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_key())
    }
}
impl<'de> Deserialize<'de> for UiRole {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct RoleVisitor;
        impl serde::de::Visitor<'_> for RoleVisitor {
            type Value = UiRole;
            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a built-in UI role")
            }
            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<UiRole, E> {
                UiRole::from_key(value).ok_or_else(|| E::invalid_value(serde::de::Unexpected::Str(value), &self))
            }
        }
        deserializer.deserialize_str(RoleVisitor)
    }
}

/// Strings are source-relative components; named roles have distinct identity.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) enum UiTarget {
    Component(std::sync::Arc<String>),
    Role(UiRole),
}

impl UiTarget {
    pub(crate) fn literal(&self) -> &str {
        match self { Self::Component(path) => path, Self::Role(role) => role.as_key() }
    }

    #[cfg(test)]
    #[allow(dead_code)]
    pub(crate) fn decode(value: &Value, codec: Option<UiRoleCodec>) -> Result<Self, NativeError> {
        Self::decode_with_program(value, codec, None)
    }

    pub(crate) fn decode_with_program(
        value: &Value,
        codec: Option<UiRoleCodec>,
        program: Option<&hiraku_script::LinkedProgram>,
    ) -> Result<Self, NativeError> {
        match value {
            Value::Function { .. } => {
                crate::script::ui_contracts::resolve_ui_function_ref(program, value)
                    .map(|component| Self::Component(std::sync::Arc::new(component)))
            }
            Value::String(path) => Ok(Self::Component(std::sync::Arc::new(path.clone()))),
            value => codec
                .ok_or(NativeError::TypeMismatch("UiRole"))?
                .decode(value)
                .map(Self::Role),
        }
    }

    pub(crate) fn resolve(
        &self, registry: &std::collections::BTreeMap<String, String>, origin: Option<&str>,
    ) -> Result<String, String> {
        match self {
            Self::Component(path) => Ok(crate::script::ui_contracts::component_path(origin.unwrap_or(""), path)),
            Self::Role(role) => registry.get(role.as_key()).cloned()
                .ok_or_else(|| format!("UI role `{}` has no binding", role.as_key())),
        }
    }
}

impl HksScriptType for UiRole {
    fn hks_script_type<C>(registry: &mut NativeRegistry<C>) -> ScriptType {
        UiRoleCodec { type_id: registry.define_type("UiRole") }.script_type()
    }
}

impl HksNativeType for UiRole {
    const HKS_TYPE_NAME: &'static str = "UiRole";

    fn encode_hks_payload(self) -> Value {
        Value::Tuple(vec![Value::Symbol(self.as_key().into())])
    }

    fn decode_hks_payload(value: &Value) -> Result<Self, NativeError> {
        match value {
            Value::Tuple(fields) => match fields.as_slice() {
                [Value::Symbol(key)] => Self::from_key(key).ok_or(NativeError::TypeMismatch("UiRole")),
                _ => Err(NativeError::TypeMismatch("UiRole")),
            },
            _ => Err(NativeError::TypeMismatch("UiRole")),
        }
    }
}

/// Registry-bound codec: SymbolId is local to a manifest, not a global type tag.
#[derive(Clone, Copy, Debug)]
pub(crate) struct UiRoleCodec { type_id: SymbolId }

impl UiRoleCodec {
    pub(crate) fn from_manifest(manifest: &hiraku_script::BuiltinManifest) -> Result<Self, NativeError> {
        manifest.native_enum("UiRole").map(|type_id| Self { type_id })
            .ok_or(NativeError::TypeMismatch("UiRole"))
    }

    pub(crate) fn script_type(self) -> ScriptType {
        ScriptType::Enum {
            name: self.type_id,
            arguments: Vec::new(),
            variants: UiRole::ALL.iter().map(|role| (role.as_key().into(), Vec::new())).collect(),
        }
    }
    pub(crate) fn decode(self, value: &Value) -> Result<UiRole, NativeError> {
        match value {
            Value::Typed { type_id, value } if *type_id == self.type_id =>
                UiRole::decode_hks_payload(value),
            _ => Err(NativeError::TypeMismatch("UiRole")),
        }
    }

    #[cfg(test)]
    pub(crate) fn encode(self, role: UiRole) -> Value {
        role.into_hks_typed(self.type_id)
    }
}

pub(crate) fn register_role<C>(registry: &mut NativeRegistry<C>) -> UiRoleCodec {
    UiRoleCodec { type_id: registry.define_type("UiRole") }
}

const REVEAL_OPERATION: u32 = 186;
#[derive(Clone, Copy, hiraku_script::HksHandle)]
#[hks(name = "PrinterRevealOperation", handle_type = REVEAL_OPERATION)]
struct PrinterRevealOperation(u64);

#[hiraku_script::hks_module(effect = control)]
mod reveal_operation {
    use crate::script::capabilities::ui_roles::{NativeError, PrinterRevealOperation, REVEAL_OPERATION, StoryHostContext};

    #[hks(name = "await", selector = "PrinterRevealOperation", receiver)]
    fn await_reveal(context: &mut StoryHostContext, op: PrinterRevealOperation) -> Result<(), NativeError> {
        context.validate_operation_kind(op.0, REVEAL_OPERATION)?;
        context.await_operation(op.0)
    }

    #[hks(name = "cancel", selector = "PrinterRevealOperation", receiver)]
    fn cancel(context: &mut StoryHostContext, op: PrinterRevealOperation) -> Result<(), NativeError> {
        context.validate_operation_kind(op.0, REVEAL_OPERATION)?;
        context.cancel_operation(op.0)
    }
}

#[hiraku_script::hks_module("printer", effect = effect)]
mod printer_api {
    use crate::script::capabilities::ui_roles::{NativeError, PrinterRevealOperation, REVEAL_OPERATION, StoryEffect, StoryHostContext, Value};

    #[hks(name = "waitForReveal")]
    fn wait_for_reveal(context: &mut StoryHostContext, count: i64) -> Result<PrinterRevealOperation, NativeError> {
        let count = u64::try_from(count)
            .map_err(|_| NativeError::message("printer.waitForReveal requires a nonnegative character count"))?;
        let id = context.submit_operation([StoryEffect::WaitForReveal { count, page_started: false }], Value::Unit)?;
        context.register_operation_kind(id, REVEAL_OPERATION)?;
        Ok(PrinterRevealOperation(id))
    }

    #[hks(name = "show")]
    fn show(context: &mut StoryHostContext) -> Result<(), NativeError> {
        context.push_effect(StoryEffect::ShowPrinter);
        Ok(())
    }

    #[hks(name = "keep")]
    fn keep(context: &mut StoryHostContext) -> Result<(), NativeError> {
        context.dialogue.keep_on_advance = true;
        Ok(())
    }

    #[hks(name = "clear")]
    fn clear(context: &mut StoryHostContext) -> Result<(), NativeError> {
        context.dialogue.speaker = None;
        context.dialogue.buffer = None;
        context.dialogue.keep_on_advance = false;
        context.push_effect(StoryEffect::ClearDialogueText);
        Ok(())
    }
}

pub(crate) fn register(registry: &mut NativeRegistry<StoryHostContext>) {
    register_role(registry);
    printer_api::register_hks(registry).expect("printer effects register once");
    reveal_operation::register_hks(registry).expect("printer reveal operation registers once");
    registry
        .removed_function(
            "printer.readingPage",
            "read progress and voiced state are now tracked automatically by the engine",
        )
        .expect("removed printer.readingPage diagnostic");
    registry
        .removed_function(
            "printer.finishReadingPage",
            "read progress is now committed automatically on dialogue advance",
        )
        .expect("removed printer.finishReadingPage diagnostic");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_round_trip_with_nominal_identity() {
        let mut registry = NativeRegistry::<()>::new();
        let codec = register_role(&mut registry);
        for role in UiRole::ALL {
            assert_eq!(codec.decode(&codec.encode(*role)), Ok(*role));
        }
    }

    #[test]
    fn rejects_other_enums_untyped_values_and_malformed_payloads() {
        let mut registry = NativeRegistry::<()>::new();
        let codec = register_role(&mut registry);
        let other = registry.define_type("OtherRole");
        for value in [
            Value::Typed { type_id: other, value: Box::new(UiRole::Menu.encode_hks_payload()) },
            Value::String("menu".into()),
            UiRole::Menu.encode_hks_payload(),
            Value::Typed { type_id: codec.type_id, value: Box::new(Value::Tuple(vec![Value::Symbol("unknown".into())])) },
            Value::Typed { type_id: codec.type_id, value: Box::new(Value::Tuple(vec![Value::Symbol("menu".into()), Value::Unit])) },
            Value::Typed { type_id: codec.type_id, value: Box::new(Value::Tuple(vec![Value::String("menu".into())])) },
        ] {
            assert!(codec.decode(&value).is_err());
        }
    }

    #[test]
    fn transport_keys_are_exact_and_case_sensitive() {
        let expected = ["loading", "title", "settings", "dialogue", "choice", "menu", "history", "book", "save", "load", "gallery"];
        for (role, key) in UiRole::ALL.iter().zip(expected) {
            assert_eq!(role.as_key(), key);
            assert_eq!(UiRole::from_key(key), Some(*role));
        }
        assert!(UiRole::from_key("Menu").is_none());
        assert!(UiRole::from_key("custom").is_none());
    }

    #[test]
    fn independent_registries_keep_their_own_identity() {
        let mut first = NativeRegistry::<()>::new();
        let first_codec = register_role(&mut first);
        let mut second = NativeRegistry::<bool>::new();
        second.define_type("EarlierType");
        let second_codec = register_role(&mut second);
        assert_eq!(second_codec.decode(&second_codec.encode(UiRole::Dialogue)), Ok(UiRole::Dialogue));
        assert!(second_codec.decode(&first_codec.encode(UiRole::Dialogue)).is_err());
    }
}
