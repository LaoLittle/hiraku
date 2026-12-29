use super::Value;
use crate::{ScriptType, SymbolId};
use serde::{
    Deserialize, Deserializer,
    de::{self, EnumAccess, MapAccess, SeqAccess, VariantAccess, Visitor},
};
use std::fmt;

#[derive(Deserialize)]
#[serde(variant_identifier)]
enum Variant {
    Object,
    Unit,
    Optional,
    Null,
    Uninitialized,
    Ellipsis,
    Bool,
    Int,
    UInt,
    Number,
    Percent,
    Duration,
    String,
    TextTemplate,
    Symbol,
    Selector,
    Function,
    Closure,
    Typed,
    Handle,
    Task,
    Tuple,
    List,
    Map,
    Module,
}

const VARIANTS: &[&str] = &[
    "Object",
    "Unit",
    "Optional",
    "Null",
    "Uninitialized",
    "Ellipsis",
    "Bool",
    "Int",
    "UInt",
    "Number",
    "Percent",
    "Duration",
    "String",
    "TextTemplate",
    "Symbol",
    "Selector",
    "Function",
    "Closure",
    "Typed",
    "Handle",
    "Task",
    "Tuple",
    "List",
    "Map",
    "Module",
];

// Each helper owns only the active variant's decode state. Keep these call
// boundaries even in optimized builds so recursive values never retain the
// combined stack storage of all variant visitors.
#[inline(never)]
pub(super) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Value, D::Error> {
    deserializer.deserialize_enum("Value", VARIANTS, ValueVisitor)
}

struct ValueVisitor;
impl<'de> Visitor<'de> for ValueVisitor {
    type Value = Value;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("enum Value")
    }

    #[inline(never)]
    fn visit_enum<A: EnumAccess<'de>>(self, data: A) -> Result<Value, A::Error> {
        let (kind, variant) = data.variant::<Variant>()?;
        // Select code, not a decoded result: one call site keeps dispatch from
        // reserving separate result/argument slots for every recursive arm.
        let decode: fn(A::Variant) -> Result<Value, A::Error> = match kind {
            Variant::Object => |variant| newtype(variant, Value::Object),
            Variant::Unit => |variant| unit(variant, Value::Unit),
            Variant::Optional => |variant| newtype(variant, Value::Optional),
            Variant::Null => |variant| unit(variant, Value::Null),
            Variant::Uninitialized => |variant| unit(variant, Value::Uninitialized),
            Variant::Ellipsis => |variant| unit(variant, Value::Ellipsis),
            Variant::Bool => |variant| newtype(variant, Value::Bool),
            Variant::Int => |variant| newtype(variant, Value::Int),
            Variant::UInt => |variant| newtype(variant, Value::UInt),
            Variant::Number => |variant| newtype(variant, Value::Number),
            Variant::Percent => |_| Err(de::Error::custom("Percent value was removed")),
            Variant::Duration => |variant| newtype(variant, Value::Duration),
            Variant::String => |variant| newtype(variant, Value::String),
            Variant::TextTemplate => |variant| newtype(variant, Value::TextTemplate),
            Variant::Symbol => |variant| newtype(variant, Value::Symbol),
            Variant::Selector => |variant| newtype(variant, Value::Selector),
            Variant::Function => function,
            Variant::Closure => closure,
            Variant::Typed => typed,
            Variant::Handle => handle,
            Variant::Task => |variant| newtype(variant, Value::Task),
            Variant::Tuple => |variant| newtype(variant, Value::Tuple),
            Variant::List => |variant| newtype(variant, Value::List),
            Variant::Map => |variant| newtype(variant, Value::Map),
            Variant::Module => |variant| newtype(variant, Value::Module),
        };
        decode(variant)
    }
}

#[inline(never)]
fn unit<'de, A: VariantAccess<'de>>(variant: A, value: Value) -> Result<Value, A::Error> {
    variant.unit_variant()?;
    Ok(value)
}

#[inline(never)]
fn newtype<'de, A: VariantAccess<'de>, T: Deserialize<'de>>(
    variant: A,
    constructor: fn(T) -> Value,
) -> Result<Value, A::Error> {
    let value = variant.newtype_variant()?;
    Ok(constructor(value))
}

#[inline(never)]
fn read_field<'de, M: MapAccess<'de>, T: Deserialize<'de>>(
    slot: &mut Option<T>,
    map: &mut M,
    name: &'static str,
) -> Result<(), M::Error> {
    if slot.is_some() {
        return Err(de::Error::duplicate_field(name));
    }
    *slot = Some(map.next_value()?);
    Ok(())
}

macro_rules! missing_sequence_field {
    (default, $index:literal, $expected:expr) => {
        Default::default()
    };
    (required, $index:literal, $expected:expr) => {
        return Err(de::Error::invalid_length($index, &$expected))
    };
}

macro_rules! missing_map_field {
    (default, $field:ident) => {
        Default::default()
    };
    (required, $field:ident) => {
        return Err(de::Error::missing_field(stringify!($field)))
    };
}

// Map and sequence defaults differ for an Option without #[serde(default)]:
// an omitted map key is None, but a missing sequence element is an error.
// Field identifier derives preserve string/byte/numeric identifiers and ignore
// unknown fields exactly as the original struct-variant derive did.
macro_rules! struct_variant {
    ($decode:ident, $variant:ident, $length:literal, {
        $( $key:ident => $field:ident: $ty:ty, $index:literal, $sequence:ident, $map:ident; )*
    }) => {
        #[inline(never)]
        fn $decode<'de, A: VariantAccess<'de>>(variant: A) -> Result<Value, A::Error> {
            #[derive(Deserialize)]
            #[serde(field_identifier, rename_all = "snake_case")]
            enum Field {
                $( $key, )*
                #[serde(other)]
                Ignore,
            }

            struct Fields {
                $( $field: Option<$ty>, )*
            }

            impl Fields {
                // Validation and Value construction happen after all recursive
                // field reads, without retaining their temporaries in visit_map.
                #[inline(never)]
                fn finalize<E: de::Error>(self) -> Result<Value, E> {
                    $(
                        let $field = match self.$field {
                            Some(value) => value,
                            None => missing_map_field!($map, $field),
                        };
                    )*
                    Ok(Value::$variant { $( $field, )* })
                }
            }

            struct StructVisitor;
            impl<'de> Visitor<'de> for StructVisitor {
                type Value = Value;

                fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                    formatter.write_str(concat!("struct variant Value::", stringify!($variant)))
                }

                #[inline(never)]
                fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<Value, S::Error> {
                    $(
                        let $field: $ty = match seq.next_element()? {
                            Some(value) => value,
                            None => missing_sequence_field!($sequence, $index,
                                concat!("struct variant Value::", stringify!($variant),
                                    " with ", stringify!($length), " elements")),
                        };
                    )*
                    Ok(Value::$variant { $( $field, )* })
                }

                #[inline(never)]
                fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Value, M::Error> {
                    let mut fields = Fields { $( $field: None, )* };
                    while let Some(key) = map.next_key::<Field>()? {
                        let read: fn(&mut Fields, &mut M) -> Result<(), M::Error> = match key {
                            $(
                                Field::$key => |fields, map| {
                                    read_field(&mut fields.$field, map, stringify!($field))
                                },
                            )*
                            Field::Ignore => |_, map| map.next_value::<de::IgnoredAny>().map(|_| ()),
                        };
                        read(&mut fields, &mut map)?;
                    }
                    fields.finalize()
                }
            }

            variant.struct_variant(&[ $( stringify!($field), )* ], StructVisitor)
        }
    };
}

struct_variant!(function, Function, 2, {
    Module => module: Option<u32>, 0, default, default;
    Symbol => symbol: SymbolId, 1, required, required;
});

struct_variant!(closure, Closure, 5, {
    TypeBindings => type_bindings: Vec<(SymbolId, ScriptType)>, 0, default, default;
    Objects => objects: Option<Box<crate::ObjectHeap>>, 1, required, default;
    Module => module: Option<u32>, 2, default, default;
    Region => region: u32, 3, required, required;
    Captures => captures: Vec<Value>, 4, required, required;
});

struct_variant!(typed, Typed, 2, {
    TypeId => type_id: SymbolId, 0, required, required;
    Value => value: Box<Value>, 1, required, required;
});

struct_variant!(handle, Handle, 2, {
    TypeId => type_id: u32, 0, required, required;
    Id => id: u64, 1, required, required;
});
