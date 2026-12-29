//! Typed built-in UI roles (`roles.*` returning `Role<F>`) and immediate printer effects.
use super::{StoryHostContext, StoryEffect};
use hiraku_script::{FunctionSignature, NativeEffect, ScriptType, SymbolId, Value};
use hiraku_script::native::{NativeError, NativeRegistry};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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

/// Resolved UI component functions and named roles have distinct identity.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) enum UiTarget {
    Component(std::sync::Arc<String>),
    Role(UiRole),
}

impl UiTarget {
    pub(crate) fn literal(&self) -> &str {
        match self { Self::Component(path) => path, Self::Role(role) => role.as_key() }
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
            value => codec
                .ok_or(NativeError::TypeMismatch("Role"))?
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

/// Build the `ScriptType::Struct` for `Closer<R>` matching `std/ui_types.hks`.
pub(crate) fn closer_script_type<C>(
    registry: &mut NativeRegistry<C>,
    result_ty: ScriptType,
) -> ScriptType {
    let closer_sym = registry.define_type("Closer");
    let close_fn = ScriptType::Callable {
        contexts: Vec::new(),
        receiver: None,
        parameters: vec![result_ty.clone()],
        result: Box::new(ScriptType::Unit),
    };
    ScriptType::Struct {
        name: closer_sym,
        arguments: vec![result_ty],
        fields: BTreeMap::from([("close".into(), close_fn)]),
        field_order: vec!["close".into()],
    }
}

/// Build the `ScriptType::Struct` for `Modal<P, R>` matching `std/ui_types.hks`.
pub(crate) fn modal_script_type<C>(
    registry: &mut NativeRegistry<C>,
    props_ty: ScriptType,
    result_ty: ScriptType,
) -> ScriptType {
    let modal_sym = registry.define_type("Modal");
    let closer_ty = closer_script_type(registry, result_ty.clone());
    let close_fn = ScriptType::Callable {
        contexts: Vec::new(),
        receiver: None,
        parameters: vec![result_ty.clone()],
        result: Box::new(ScriptType::Unit),
    };
    ScriptType::Struct {
        name: modal_sym,
        arguments: vec![props_ty.clone(), result_ty],
        fields: BTreeMap::from([
            ("props".into(), props_ty),
            ("closer".into(), closer_ty),
            ("close".into(), close_fn),
        ]),
        field_order: vec!["props".into(), "closer".into(), "close".into()],
    }
}

/// Build the `ScriptType::Struct` for `Role<F>` matching `std/ui_types.hks`.
pub(crate) fn role_script_type<C>(
    registry: &mut NativeRegistry<C>,
    component_ty: ScriptType,
) -> ScriptType {
    let role_sym = registry.define_type("Role");
    ScriptType::Struct {
        name: role_sym,
        arguments: vec![component_ty],
        fields: BTreeMap::from([("key".into(), ScriptType::String)]),
        field_order: vec!["key".into()],
    }
}

impl UiRole {
    /// Component function signature `F` enforced by `roles.<key>: Role<F>`.
    pub(crate) fn component_script_type<C>(
        self,
        registry: &mut NativeRegistry<C>,
        ui_node: ScriptType,
    ) -> ScriptType {
        match self {
            Self::Loading => ScriptType::Callable {
                contexts: Vec::new(),
                receiver: None,
                parameters: vec![ScriptType::Float],
                result: Box::new(ui_node),
            },
            Self::Dialogue | Self::Choice => ScriptType::Callable {
                contexts: Vec::new(),
                receiver: None,
                parameters: Vec::new(),
                result: Box::new(ui_node),
            },
            Self::Title
            | Self::Settings
            | Self::Menu
            | Self::History
            | Self::Book
            | Self::Save
            | Self::Load
            | Self::Gallery => {
                let modal = modal_script_type(registry, ScriptType::Unit, ScriptType::Unit);
                ScriptType::Callable {
                    contexts: vec![modal],
                    receiver: None,
                    parameters: Vec::new(),
                    result: Box::new(ui_node),
                }
            }
        }
    }
}

/// Registry-bound codec: SymbolId is local to a manifest, not a global type tag.
#[derive(Clone, Copy, Debug)]
pub(crate) struct UiRoleCodec { type_id: SymbolId }

impl UiRoleCodec {
    pub(crate) fn from_manifest(manifest: &hiraku_script::BuiltinManifest) -> Result<Self, NativeError> {
        manifest
            .symbols()
            .find("Role")
            .map(|type_id| Self { type_id })
            .ok_or(NativeError::TypeMismatch("Role"))
    }

    pub(crate) fn decode(self, value: &Value) -> Result<UiRole, NativeError> {
        match value {
            Value::Typed { type_id, value } if *type_id == self.type_id => match value.as_ref() {
                Value::Map(fields) => match fields.get("key") {
                    Some(Value::String(key)) if fields.len() == 1 => {
                        UiRole::from_key(key).ok_or(NativeError::TypeMismatch("Role"))
                    }
                    _ => Err(NativeError::TypeMismatch("Role")),
                },
                _ => Err(NativeError::TypeMismatch("Role")),
            },
            _ => Err(NativeError::TypeMismatch("Role")),
        }
    }

    pub(crate) fn encode(self, role: UiRole) -> Value {
        Value::Typed {
            type_id: self.type_id,
            value: Box::new(Value::Map(hiraku_script::IndexMap::from([(
                "key".to_string(),
                Value::String(role.as_key().to_string()),
            )]))),
        }
    }
}

/// Register typed `roles.*` native constant getters (`roles.dialogue`, `roles.choice`,
/// `roles.loading`, `roles.settings`, `roles.load`, etc.) on both Story and UI registries.
pub(crate) fn register_roles<C: 'static>(
    registry: &mut NativeRegistry<C>,
    ui_node: ScriptType,
) -> UiRoleCodec {
    let codec = UiRoleCodec {
        type_id: registry.define_type("Role"),
    };
    // Ensure shared dual-VM UI contract types share manifest SymbolIds across all modules.
    let _ = registry.define_type("Outcome");
    let _ = registry.define_type("Closer");
    let _ = registry.define_type("Modal");
    for &role in UiRole::ALL {
        let component_ty = role.component_script_type(registry, ui_node.clone());
        let role_ty = role_script_type(registry, component_ty);
        let getter_name = format!("roles::get#{}", role.as_key());
        let getter = registry
            .register_raw_fn(getter_name, NativeEffect::Pure, move |_: &mut C, _| {
                Ok(codec.encode(role))
            })
            .expect("role getter registers once");
        registry
            .set_signature(
                getter,
                FunctionSignature {
                    receiver: None,
                    parameters: Vec::new(),
                    variadic: None,
                    result: role_ty,
                    auto_bounds: Vec::new(),
                },
            )
            .expect("role getter signature");
    }
    codec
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

    #[hks(name = "waitForReveal", label = "Wait For Text Reveal")]
    fn wait_for_reveal(context: &mut StoryHostContext, #[hks(label = "Count", range(0, 100000, step = 1, soft_min = 0, soft_max = 200))] count: i64) -> Result<PrinterRevealOperation, NativeError> {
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

pub(crate) fn register(registry: &mut NativeRegistry<StoryHostContext>, ui_node: ScriptType) {
    register_roles(registry, ui_node);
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
        let ui_node = ScriptType::Named(registry.define_type("UiNode"));
        let codec = register_roles(&mut registry, ui_node);
        for role in UiRole::ALL {
            assert_eq!(codec.decode(&codec.encode(*role)), Ok(*role));
        }
    }

    #[test]
    fn rejects_other_types_untyped_values_and_malformed_payloads() {
        let mut registry = NativeRegistry::<()>::new();
        let ui_node = ScriptType::Named(registry.define_type("UiNode"));
        let codec = register_roles(&mut registry, ui_node);
        let other = registry.define_type("OtherRole");
        let valid_map = Value::Map(hiraku_script::IndexMap::from([(
            "key".to_string(),
            Value::String("menu".into()),
        )]));
        for value in [
            Value::Typed { type_id: other, value: Box::new(valid_map.clone()) },
            Value::String("menu".into()),
            valid_map,
            Value::Typed {
                type_id: codec.type_id,
                value: Box::new(Value::Map(hiraku_script::IndexMap::from([(
                    "key".to_string(),
                    Value::String("unknown".into()),
                )]))),
            },
            Value::Typed {
                type_id: codec.type_id,
                value: Box::new(Value::Map(hiraku_script::IndexMap::from([
                    ("key".to_string(), Value::String("menu".into())),
                    ("extra".to_string(), Value::Unit),
                ]))),
            },
            Value::Typed {
                type_id: codec.type_id,
                value: Box::new(Value::Tuple(vec![Value::String("menu".into())])),
            },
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
        let ui_node_1 = ScriptType::Named(first.define_type("UiNode"));
        let first_codec = register_roles(&mut first, ui_node_1);
        let mut second = NativeRegistry::<bool>::new();
        second.define_type("EarlierType");
        let ui_node_2 = ScriptType::Named(second.define_type("UiNode"));
        let second_codec = register_roles(&mut second, ui_node_2);
        assert_eq!(second_codec.decode(&second_codec.encode(UiRole::Dialogue)), Ok(UiRole::Dialogue));
        assert!(second_codec.decode(&first_codec.encode(UiRole::Dialogue)).is_err());
    }
}
