use std::{cell::RefCell, collections::BTreeMap, fmt};

use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor},
    ser::{SerializeStructVariant, SerializeTupleVariant},
};

use super::{ScriptType, SymbolId};
use crate::limits::{MAX_SYNTAX_DEPTH, MAX_TYPE_WORK, MAX_VALUE_BYTES};

struct Budget {
    remaining: usize,
    depth: usize,
    remaining_bytes: usize,
}

thread_local! {
    static BUDGET: RefCell<Option<Budget>> = const { RefCell::new(None) };
}

// A table keeps this scope alive across its roots. Standalone types create their
// own scope, and every error or unwind restores the previous empty state.
struct BudgetScope(bool);

impl BudgetScope {
    fn enter() -> Self {
        Self(BUDGET.with_borrow_mut(|slot| {
            if slot.is_some() {
                false
            } else {
                *slot = Some(Budget {
                    remaining: MAX_TYPE_WORK,
                    depth: 0,
                    remaining_bytes: MAX_VALUE_BYTES,
                });
                true
            }
        }))
    }
}

impl Drop for BudgetScope {
    fn drop(&mut self) {
        if self.0 {
            BUDGET.with_borrow_mut(|slot| *slot = None);
        }
    }
}

fn charge_budget(cost: usize) -> Result<(), &'static str> {
    BUDGET.with_borrow_mut(|slot| {
        let budget = slot.as_mut().expect("type deserialization scope");
        if cost > budget.remaining {
            return Err("compiler type work budget exceeded");
        }
        budget.remaining -= cost;
        Ok(())
    })
}

fn charge<E: de::Error>(cost: usize) -> Result<(), E> {
    charge_budget(cost).map_err(E::custom)
}

fn charge_bytes(cost: usize) -> Result<(), &'static str> {
    BUDGET.with_borrow_mut(|slot| {
        let budget = slot.as_mut().expect("type serde scope");
        if cost > budget.remaining_bytes {
            return Err("compiler type byte budget exceeded");
        }
        budget.remaining_bytes -= cost;
        Ok(())
    })
}

fn check_bytes<E: de::Error>(cost: usize) -> Result<(), E> {
    BUDGET.with_borrow(|slot| {
        if cost > slot.as_ref().expect("type serde scope").remaining_bytes {
            Err(E::custom("compiler type byte budget exceeded"))
        } else {
            Ok(())
        }
    })
}

fn check_hint<E: de::Error>(hint: Option<usize>) -> Result<(), E> {
    BUDGET.with_borrow(|slot| {
        if hint
            .is_some_and(|hint| hint > slot.as_ref().expect("type deserialization scope").remaining)
        {
            Err(E::custom("compiler type work budget exceeded"))
        } else {
            Ok(())
        }
    })
}

struct TypeScope {
    _budget: BudgetScope,
}

impl TypeScope {
    fn enter() -> Result<Self, &'static str> {
        let budget = BudgetScope::enter();
        BUDGET.with_borrow_mut(|slot| {
            let state = slot.as_mut().expect("type deserialization scope");
            // The root has no logical edge; each enclosing ScriptType adds one.
            if state.depth > MAX_SYNTAX_DEPTH {
                return Err("compiler type nesting budget exceeded");
            }
            if state.remaining == 0 {
                return Err("compiler type work budget exceeded");
            }
            if state.remaining_bytes < std::mem::size_of::<ScriptType>() {
                return Err("compiler type byte budget exceeded");
            }
            state.remaining_bytes -= std::mem::size_of::<ScriptType>();
            state.depth += 1;
            state.remaining -= 1;
            Ok(())
        })?;
        Ok(Self { _budget: budget })
    }
}

impl Drop for TypeScope {
    fn drop(&mut self) {
        BUDGET.with_borrow_mut(|slot| {
            slot.as_mut().expect("type deserialization scope").depth -= 1;
        });
    }
}

impl<'de> Deserialize<'de> for ScriptType {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let _scope = TypeScope::enter().map_err(<D::Error as de::Error>::custom)?;
        let _semantic_scope = crate::limits::semantic_value_scope();
        deserializer.deserialize_enum("ScriptType", TYPE_VARIANTS, TypeVisitor)
    }
}

impl Serialize for ScriptType {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let _scope = TypeScope::enter().map_err(<S::Error as serde::ser::Error>::custom)?;
        prepare_serialization(self).map_err(<S::Error as serde::ser::Error>::custom)?;
        let _semantic_scope = crate::limits::semantic_value_scope();
        match self {
            Self::Never => serialize_unit(serializer, 0, "Never"),
            Self::Any => serialize_unit(serializer, 1, "Any"),
            Self::Unit => serialize_unit(serializer, 2, "Unit"),
            Self::Ellipsis => serialize_unit(serializer, 3, "Ellipsis"),
            Self::Bool => serialize_unit(serializer, 4, "Bool"),
            Self::Int => serialize_unit(serializer, 5, "Int"),
            Self::UInt => serialize_unit(serializer, 6, "UInt"),
            Self::Float => serialize_unit(serializer, 7, "Float"),
            Self::Duration => serialize_unit(serializer, 9, "Duration"),
            Self::String => serialize_unit(serializer, 10, "String"),
            Self::TextTemplate => serialize_unit(serializer, 11, "TextTemplate"),
            Self::Symbol => serialize_unit(serializer, 12, "Symbol"),
            Self::Selector => serialize_unit(serializer, 13, "Selector"),
            Self::Module => serialize_unit(serializer, 30, "Module"),
            Self::Function => serialize_unit(serializer, 14, "Function"),
            Self::Callable {
                contexts,
                receiver,
                parameters,
                result,
            } => serialize_callable(serializer, contexts, receiver.as_deref(), parameters, result),
            Self::TupleOf(value) => serialize_tuple_of(serializer, value),
            Self::Task => serialize_unit(serializer, 18, "Task"),
            Self::TypeParameter(value) => serialize_type_parameter(serializer, value),
            Self::Named(value) => serialize_named(serializer, value),
            Self::Enum {
                name,
                arguments,
                variants,
            } => serialize_enum(serializer, name, arguments, variants),
            Self::Struct {
                name,
                arguments,
                fields,
                field_order,
            } => serialize_struct(serializer, name, arguments, fields, field_order),
            Self::Union(value) => serialize_union(serializer, value),
            Self::Optional(value) => serialize_optional(serializer, value),
            Self::Tuple => serialize_unit(serializer, 25, "Tuple"),
            Self::List(value) => serialize_list(serializer, value),
            Self::Record(value) => serialize_record(serializer, value),
            Self::PartialRecord(value) => serialize_partial_record(serializer, value),
            Self::Map(key, value) => serialize_map(serializer, key, value),
        }
    }
}

// Finish key iteration and budget arithmetic before entering recursive serializers.
#[inline(never)]
fn prepare_serialization(value: &ScriptType) -> Result<(), &'static str> {
    // Charge only this node's copied keys; children enter their own guard.
    // No recursive whole-type admission is repeated at each child.
    let entries = match value {
        ScriptType::Enum { variants, .. } => variants.len(),
        ScriptType::Struct { fields, .. }
        | ScriptType::Record(fields)
        | ScriptType::PartialRecord(fields) => fields.len(),
        _ => 0,
    };
    let remaining = BUDGET.with_borrow(|slot| slot.as_ref().expect("type serde scope").remaining);
    if entries > remaining {
        return Err("compiler type work budget exceeded");
    }
    let key_bytes = match value {
        ScriptType::Enum { variants, .. } => key_bytes(variants.keys()),
        ScriptType::Struct { fields, .. }
        | ScriptType::Record(fields)
        | ScriptType::PartialRecord(fields) => key_bytes(fields.keys()),
        _ => Some(0),
    }
    .ok_or("compiler type work budget exceeded")?;
    let cost = key_bytes.saturating_add(if matches!(value, ScriptType::Enum { .. }) {
        entries
    } else {
        0
    });
    charge_budget(cost)?;
    let map_bytes = match value {
        ScriptType::Enum { variants, .. } => {
            crate::hir::type_map_bytes::<Vec<ScriptType>>(variants.len())
        }
        ScriptType::Struct { fields, .. }
        | ScriptType::Record(fields)
        | ScriptType::PartialRecord(fields) => {
            crate::hir::type_map_bytes::<ScriptType>(fields.len())
        }
        _ => Some(0),
    }
    .and_then(|bytes| bytes.checked_add(key_bytes))
    .ok_or("compiler type byte budget exceeded")?;
    charge_bytes(map_bytes)
}

// Keep each variant's serializer state in its own frame: a remote Serialize
// derive reserves space for every variant along the whole recursive type path.
#[inline(never)]
fn serialize_unit<S: Serializer>(
    serializer: S,
    index: u32,
    name: &'static str,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_unit_variant("ScriptType", index, name)
}

macro_rules! newtype_serializers {
    ($($function:ident($ty:ty) => $index:literal, $variant:literal;)*) => {
        $(
            #[inline(never)]
            fn $function<S: Serializer>(
                serializer: S,
                value: &$ty,
            ) -> Result<S::Ok, S::Error> {
                serializer.serialize_newtype_variant("ScriptType", $index, $variant, value)
            }
        )*
    };
}

newtype_serializers! {
    serialize_tuple_of(Vec<ScriptType>) => 16, "TupleOf";
    serialize_type_parameter(SymbolId) => 19, "TypeParameter";
    serialize_named(SymbolId) => 20, "Named";
    serialize_union(Vec<ScriptType>) => 23, "Union";
    serialize_optional(Box<ScriptType>) => 24, "Optional";
    serialize_list(Box<ScriptType>) => 26, "List";
    serialize_record(BTreeMap<String, ScriptType>) => 27, "Record";
    serialize_partial_record(BTreeMap<String, ScriptType>) => 28, "PartialRecord";
}

#[inline(never)]
fn serialize_callable<S: Serializer>(
    serializer: S,
    contexts: &Vec<ScriptType>,
    receiver: Option<&ScriptType>,
    parameters: &Vec<ScriptType>,
    result: &ScriptType,
) -> Result<S::Ok, S::Error> {
    if serializer.is_human_readable() {
        let field_count = 2 + usize::from(!contexts.is_empty()) + usize::from(receiver.is_some());
        let mut variant =
            serializer.serialize_struct_variant("ScriptType", 15, "Callable", field_count)?;
        if !contexts.is_empty() {
            variant.serialize_field("contexts", contexts)?;
        }
        if let Some(receiver) = receiver {
            variant.serialize_field("receiver", receiver)?;
        }
        variant.serialize_field("parameters", parameters)?;
        variant.serialize_field("result", result)?;
        variant.end()
    } else {
        let mut variant = serializer.serialize_struct_variant("ScriptType", 15, "Callable", 4)?;
        variant.serialize_field("contexts", contexts)?;
        variant.serialize_field("receiver", &receiver)?;
        variant.serialize_field("parameters", parameters)?;
        variant.serialize_field("result", result)?;
        variant.end()
    }
}

#[inline(never)]
fn serialize_enum<S: Serializer>(
    serializer: S,
    name: &SymbolId,
    arguments: &Vec<ScriptType>,
    variants: &BTreeMap<String, Vec<ScriptType>>,
) -> Result<S::Ok, S::Error> {
    let mut variant = serializer.serialize_struct_variant("ScriptType", 21, "Enum", 3)?;
    variant.serialize_field("name", name)?;
    variant.serialize_field("arguments", arguments)?;
    variant.serialize_field("variants", variants)?;
    variant.end()
}

struct OrderedStructFields<'a> {
    fields: &'a BTreeMap<String, ScriptType>,
    field_order: &'a [String],
}

impl Serialize for OrderedStructFields<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap as _;
        let ordered = ScriptType::ordered_struct_fields(self.fields, self.field_order);
        let mut map = serializer.serialize_map(Some(ordered.len()))?;
        for (name, ty) in ordered {
            map.serialize_entry(name, ty)?;
        }
        map.end()
    }
}

#[inline(never)]
fn serialize_struct<S: Serializer>(
    serializer: S,
    name: &SymbolId,
    arguments: &Vec<ScriptType>,
    fields: &BTreeMap<String, ScriptType>,
    field_order: &[String],
) -> Result<S::Ok, S::Error> {
    let mut variant = serializer.serialize_struct_variant("ScriptType", 22, "Struct", 3)?;
    variant.serialize_field("name", name)?;
    variant.serialize_field("arguments", arguments)?;
    variant.serialize_field(
        "fields",
        &OrderedStructFields {
            fields,
            field_order,
        },
    )?;
    variant.end()
}

#[inline(never)]
fn serialize_map<S: Serializer>(
    serializer: S,
    key: &ScriptType,
    value: &ScriptType,
) -> Result<S::Ok, S::Error> {
    let mut variant = serializer.serialize_tuple_variant("ScriptType", 29, "Map", 2)?;
    variant.serialize_field(key)?;
    variant.serialize_field(value)?;
    variant.end()
}

fn key_bytes<'a>(mut keys: impl Iterator<Item = &'a String>) -> Option<usize> {
    keys.try_fold(0usize, |cost, key| cost.checked_add(key.len()))
}

// Decode the tag separately so recursive payloads never retain the combined
// frame of a derive-generated visitor for every ScriptType variant.
#[derive(Deserialize)]
#[serde(variant_identifier)]
enum WireType {
    Never,
    Any,
    Unit,
    Ellipsis,
    Bool,
    Int,
    UInt,
    Float,
    Percent,
    Duration,
    String,
    TextTemplate,
    Symbol,
    Selector,
    Function,
    Callable,
    TupleOf,
    Binding,
    Task,
    TypeParameter,
    Named,
    Enum,
    Struct,
    Union,
    Optional,
    Tuple,
    List,
    Record,
    PartialRecord,
    Map,
    Module,
}

const TYPE_VARIANTS: &[&str] = &[
    "Never",
    "Any",
    "Unit",
    "Ellipsis",
    "Bool",
    "Int",
    "UInt",
    "Float",
    "Percent",
    "Duration",
    "String",
    "TextTemplate",
    "Symbol",
    "Selector",
    "Function",
    "Callable",
    "TupleOf",
    "Binding",
    "Task",
    "TypeParameter",
    "Named",
    "Enum",
    "Struct",
    "Union",
    "Optional",
    "Tuple",
    "List",
    "Record",
    "PartialRecord",
    "Map",
    "Module",
];

struct TypeVisitor;

impl<'de> Visitor<'de> for TypeVisitor {
    type Value = ScriptType;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("enum ScriptType")
    }

    fn visit_enum<A: de::EnumAccess<'de>>(self, access: A) -> Result<Self::Value, A::Error> {
        let (tag, variant) = access.variant::<WireType>()?;
        let decode: fn(A::Variant) -> Result<ScriptType, A::Error> = match tag {
            WireType::Never => deserialize_never,
            WireType::Any => deserialize_any,
            WireType::Unit => deserialize_unit,
            WireType::Ellipsis => deserialize_ellipsis,
            WireType::Bool => deserialize_bool,
            WireType::Int => deserialize_int,
            WireType::UInt => deserialize_uint,
            WireType::Float => deserialize_float,
            WireType::Percent => |_| Err(de::Error::custom("Percent type was removed")),
            WireType::Duration => deserialize_duration,
            WireType::String => deserialize_string,
            WireType::TextTemplate => deserialize_text_template,
            WireType::Symbol => deserialize_symbol,
            WireType::Selector => deserialize_selector,
            WireType::Function => deserialize_function,
            WireType::Callable => deserialize_callable,
            WireType::TupleOf => deserialize_tuple_of,
            WireType::Binding => |_| Err(de::Error::custom("Binding type was removed")),
            WireType::Task => deserialize_task,
            WireType::TypeParameter => deserialize_type_parameter,
            WireType::Named => deserialize_named,
            WireType::Enum => deserialize_enum,
            WireType::Struct => deserialize_struct,
            WireType::Union => deserialize_union,
            WireType::Optional => deserialize_optional,
            WireType::Tuple => deserialize_tuple,
            WireType::List => deserialize_list,
            WireType::Record => deserialize_record,
            WireType::PartialRecord => deserialize_partial_record,
            WireType::Map => deserialize_map,
            WireType::Module => deserialize_module,
        };
        decode(variant)
    }
}

macro_rules! unit_deserializers {
    ($($function:ident => $variant:ident;)*) => {
        $(
            #[inline(never)]
            fn $function<'de, A: de::VariantAccess<'de>>(
                access: A,
            ) -> Result<ScriptType, A::Error> {
                access.unit_variant()?;
                Ok(ScriptType::$variant)
            }
        )*
    };
}

unit_deserializers! {
    deserialize_never => Never;
    deserialize_any => Any;
    deserialize_unit => Unit;
    deserialize_ellipsis => Ellipsis;
    deserialize_bool => Bool;
    deserialize_int => Int;
    deserialize_uint => UInt;
    deserialize_float => Float;
    deserialize_duration => Duration;
    deserialize_string => String;
    deserialize_text_template => TextTemplate;
    deserialize_symbol => Symbol;
    deserialize_selector => Selector;
    deserialize_module => Module;
    deserialize_function => Function;
    deserialize_task => Task;
    deserialize_tuple => Tuple;
}

macro_rules! newtype_deserializers {
    ($($function:ident => $variant:ident $(, $seed:expr)?;)*) => {
        $(
            #[inline(never)]
            fn $function<'de, A: de::VariantAccess<'de>>(
                access: A,
            ) -> Result<ScriptType, A::Error> {
                newtype_deserializers!(@read access $(, $seed)?).map(ScriptType::$variant)
            }
        )*
    };
    (@read $access:ident, $seed:expr) => {
        $access.newtype_variant_seed($seed)
    };
    (@read $access:ident) => {
        $access.newtype_variant()
    };
}

newtype_deserializers! {
    deserialize_tuple_of => TupleOf, VectorSeed(TypeSeed);
    deserialize_type_parameter => TypeParameter;
    deserialize_named => Named;
    deserialize_union => Union, VectorSeed(TypeSeed);
    deserialize_optional => Optional;
    deserialize_list => List;
    deserialize_record => Record, MapSeed {
        value: TypeSeed,
        entry_cost: 0,
    };
    deserialize_partial_record => PartialRecord, MapSeed {
        value: TypeSeed,
        entry_cost: 0,
    };
}

// Reuse derive's field/sequence handling for one payload at a time, including
// duplicate and missing fields. The original VariantAccess is forwarded intact;
// the synthetic tag only selects that already-decoded variant in the helper.
struct PayloadAccess<A>(A, &'static str);

impl<'de, A: de::VariantAccess<'de>> de::EnumAccess<'de> for PayloadAccess<A> {
    type Error = A::Error;
    type Variant = A;

    fn variant_seed<V: DeserializeSeed<'de>>(
        self,
        seed: V,
    ) -> Result<(V::Value, Self::Variant), Self::Error> {
        let tag = seed.deserialize(de::value::BorrowedStrDeserializer::<A::Error>::new(self.1))?;
        Ok((tag, self.0))
    }
}

macro_rules! struct_deserializers {
    ($($function:ident => $variant:ident {
        $($(#[$attribute:meta])* $field:ident: $ty:ty),* $(,)?
    })*) => {
        $(
            #[inline(never)]
            fn $function<'de, A: de::VariantAccess<'de>>(
                access: A,
            ) -> Result<ScriptType, A::Error> {
                #[derive(Deserialize)]
                #[serde(rename = "ScriptType")]
                enum Payload {
                    $variant {
                        $($(#[$attribute])* $field: $ty),*
                    },
                }
                let Payload::$variant { $($field),* } = Payload::deserialize(
                    de::value::EnumAccessDeserializer::new(
                        PayloadAccess(access, stringify!($variant)),
                    ),
                )?;
                Ok(ScriptType::$variant { $($field),* })
            }
        )*
    };
}

struct_deserializers! {
    deserialize_callable => Callable {
        #[serde(default, deserialize_with = "deserialize_types")]
        contexts: Vec<ScriptType>,
        #[serde(default)]
        receiver: Option<Box<ScriptType>>,
        #[serde(deserialize_with = "deserialize_types")]
        parameters: Vec<ScriptType>,
        result: Box<ScriptType>,
    }
}

#[inline(never)]
fn deserialize_struct<'de, A: de::VariantAccess<'de>>(
    access: A,
) -> Result<ScriptType, A::Error> {
    #[derive(Deserialize)]
    #[serde(rename = "ScriptType")]
    enum Payload {
        Struct {
            name: SymbolId,
            #[serde(deserialize_with = "deserialize_types")]
            arguments: Vec<ScriptType>,
            #[serde(deserialize_with = "deserialize_ordered_fields")]
            fields: (BTreeMap<String, ScriptType>, Vec<String>),
        },
    }
    let Payload::Struct {
        name,
        arguments,
        fields: (fields, field_order),
    } = Payload::deserialize(de::value::EnumAccessDeserializer::new(PayloadAccess(
        access, "Struct",
    )))?;
    Ok(ScriptType::Struct {
        name,
        arguments,
        fields,
        field_order,
    })
}

#[derive(Deserialize)]
#[serde(field_identifier)]
enum EnumField {
    #[serde(rename = "name")]
    Name,
    #[serde(rename = "arguments")]
    Arguments,
    #[serde(rename = "variants")]
    Variants,
    #[serde(other)]
    Ignore,
}

#[derive(Default)]
struct EnumFields {
    name: Option<SymbolId>,
    arguments: Option<Vec<ScriptType>>,
    variants: Option<BTreeMap<String, Vec<ScriptType>>>,
}

impl EnumFields {
    #[inline(never)]
    fn read_name<'de, A: MapAccess<'de>>(&mut self, access: &mut A) -> Result<(), A::Error> {
        ensure_field_empty::<A::Error>(self.name.is_some(), "name")?;
        self.name = Some(access.next_value()?);
        Ok(())
    }

    #[inline(never)]
    fn read_arguments<'de, A: MapAccess<'de>>(&mut self, access: &mut A) -> Result<(), A::Error> {
        ensure_field_empty::<A::Error>(self.arguments.is_some(), "arguments")?;
        self.arguments = Some(access.next_value_seed(VectorSeed(TypeSeed))?);
        Ok(())
    }

    #[inline(never)]
    fn read_variants<'de, A: MapAccess<'de>>(&mut self, access: &mut A) -> Result<(), A::Error> {
        ensure_field_empty::<A::Error>(self.variants.is_some(), "variants")?;
        self.variants = Some(access.next_value_seed(MapSeed {
            value: VectorSeed(TypeSeed),
            entry_cost: 1,
        })?);
        Ok(())
    }

    #[inline(never)]
    fn ignore<'de, A: MapAccess<'de>>(&mut self, access: &mut A) -> Result<(), A::Error> {
        access.next_value::<de::IgnoredAny>()?;
        Ok(())
    }

    #[inline(never)]
    fn finish<E: de::Error>(self) -> Result<ScriptType, E> {
        Ok(ScriptType::Enum {
            name: self.name.ok_or_else(|| E::missing_field("name"))?,
            arguments: self
                .arguments
                .ok_or_else(|| E::missing_field("arguments"))?,
            variants: self.variants.ok_or_else(|| E::missing_field("variants"))?,
        })
    }
}

#[inline(never)]
fn ensure_field_empty<E: de::Error>(duplicate: bool, name: &'static str) -> Result<(), E> {
    if duplicate {
        Err(E::duplicate_field(name))
    } else {
        Ok(())
    }
}

struct EnumVisitor;

impl<'de> Visitor<'de> for EnumVisitor {
    type Value = ScriptType;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("struct variant ScriptType::Enum")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<ScriptType, A::Error> {
        let mut fields = EnumFields::default();
        while let Some(field) = access.next_key::<EnumField>()? {
            let read: fn(&mut EnumFields, &mut A) -> Result<(), A::Error> = match field {
                EnumField::Name => EnumFields::read_name,
                EnumField::Arguments => EnumFields::read_arguments,
                EnumField::Variants => EnumFields::read_variants,
                EnumField::Ignore => EnumFields::ignore,
            };
            read(&mut fields, &mut access)?;
        }
        fields.finish()
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut access: A) -> Result<ScriptType, A::Error> {
        let mut fields = EnumFields::default();
        read_enum_element(&mut access, &mut fields.name, std::marker::PhantomData, 0)?;
        read_enum_element(&mut access, &mut fields.arguments, VectorSeed(TypeSeed), 1)?;
        read_enum_element(
            &mut access,
            &mut fields.variants,
            MapSeed {
                value: VectorSeed(TypeSeed),
                entry_cost: 1,
            },
            2,
        )?;
        fields.finish()
    }
}

#[inline(never)]
fn read_enum_element<'de, A: SeqAccess<'de>, S: DeserializeSeed<'de>>(
    access: &mut A,
    slot: &mut Option<S::Value>,
    seed: S,
    index: usize,
) -> Result<(), A::Error> {
    *slot = Some(access.next_element_seed(seed)?.ok_or_else(|| {
        <A::Error as de::Error>::invalid_length(
            index,
            &"struct variant ScriptType::Enum with 3 elements",
        )
    })?);
    Ok(())
}

#[inline(never)]
fn deserialize_enum<'de, A: de::VariantAccess<'de>>(access: A) -> Result<ScriptType, A::Error> {
    access.struct_variant(&["name", "arguments", "variants"], EnumVisitor)
}

#[inline(never)]
fn deserialize_map<'de, A: de::VariantAccess<'de>>(access: A) -> Result<ScriptType, A::Error> {
    #[derive(Deserialize)]
    #[serde(rename = "ScriptType")]
    enum Payload {
        Map(Box<ScriptType>, Box<ScriptType>),
    }
    let Payload::Map(key, value) = Payload::deserialize(de::value::EnumAccessDeserializer::new(
        PayloadAccess(access, "Map"),
    ))?;
    Ok(ScriptType::Map(key, value))
}

#[derive(Clone, Copy)]
struct TypeSeed;

impl<'de> DeserializeSeed<'de> for TypeSeed {
    type Value = ScriptType;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        ScriptType::deserialize(deserializer)
    }
}

#[derive(Clone, Copy)]
struct VectorSeed<S>(S);

impl<'de, S: DeserializeSeed<'de> + Copy> DeserializeSeed<'de> for VectorSeed<S> {
    type Value = Vec<S::Value>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        struct VectorVisitor<S>(S);
        impl<'de, S: DeserializeSeed<'de> + Copy> Visitor<'de> for VectorVisitor<S> {
            type Value = Vec<S::Value>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a bounded type sequence")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut access: A) -> Result<Self::Value, A::Error> {
                prepare_vector::<S::Value, A::Error>(access.size_hint())?;
                let mut values = Vec::new();
                while let Some(value) = access.next_element_seed(self.0)? {
                    values.push(value);
                }
                Ok(values)
            }
        }
        deserializer.deserialize_seq(VectorVisitor(self.0))
    }
}

struct BudgetKey(String);

struct BudgetKeySeed {
    map_bytes: usize,
}

impl<'de> DeserializeSeed<'de> for BudgetKeySeed {
    type Value = BudgetKey;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        struct KeyVisitor(usize);
        impl<'de> Visitor<'de> for KeyVisitor {
            type Value = BudgetKey;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a bounded type field name")
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                charge(value.len())?;
                charge_bytes(
                    value
                        .len()
                        .checked_add(self.0)
                        .ok_or_else(|| E::custom("compiler type byte budget exceeded"))?,
                )
                .map_err(E::custom)?;
                Ok(BudgetKey(value.to_owned()))
            }

            fn visit_string<E: de::Error>(self, value: String) -> Result<Self::Value, E> {
                charge(value.len())?;
                charge_bytes(
                    value
                        .len()
                        .checked_add(self.0)
                        .ok_or_else(|| E::custom("compiler type byte budget exceeded"))?,
                )
                .map_err(E::custom)?;
                Ok(BudgetKey(value))
            }
        }
        deserializer.deserialize_string(KeyVisitor(self.map_bytes))
    }
}

struct MapSeed<S> {
    value: S,
    entry_cost: usize,
}

impl<'de, S: DeserializeSeed<'de> + Copy> DeserializeSeed<'de> for MapSeed<S> {
    type Value = BTreeMap<String, S::Value>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        struct MapVisitor<S>(MapSeed<S>);
        impl<'de, S: DeserializeSeed<'de> + Copy> Visitor<'de> for MapVisitor<S> {
            type Value = BTreeMap<String, S::Value>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a bounded type field map")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Self::Value, A::Error> {
                prepare_map::<S::Value, A::Error>(access.size_hint())?;
                let mut fields = BTreeMap::new();
                let mut map_bytes = 0usize;
                loop {
                    let Some(key) = next_map_key::<S::Value, A>(
                        &mut access,
                        fields.len(),
                        &mut map_bytes,
                        self.0.entry_cost,
                    )?
                    else {
                        break;
                    };
                    let value = access.next_value_seed(self.0.value)?;
                    fields.insert(key, value);
                }
                Ok(fields)
            }
        }
        deserializer.deserialize_map(MapVisitor(self))
    }
}

#[inline(never)]
fn prepare_vector<T, E: de::Error>(hint: Option<usize>) -> Result<(), E> {
    check_hint(hint)?;
    if let Some(hint) = hint {
        let bytes = hint
            .checked_mul(std::mem::size_of::<T>())
            .ok_or_else(|| E::custom("compiler type byte budget exceeded"))?;
        check_bytes::<E>(bytes)?;
    }
    Ok(())
}

#[inline(never)]
fn prepare_map<T, E: de::Error>(hint: Option<usize>) -> Result<(), E> {
    check_hint(hint)?;
    if let Some(hint) = hint {
        let bytes = crate::hir::type_map_bytes::<T>(hint)
            .ok_or_else(|| E::custom("compiler type byte budget exceeded"))?;
        check_bytes::<E>(bytes)?;
    }
    Ok(())
}

#[inline(never)]
fn next_map_key<'de, T, A: MapAccess<'de>>(
    access: &mut A,
    len: usize,
    map_bytes: &mut usize,
    entry_cost: usize,
) -> Result<Option<String>, A::Error> {
    let next = len
        .checked_add(1)
        .and_then(crate::hir::type_map_bytes::<T>)
        .ok_or_else(|| <A::Error as de::Error>::custom("compiler type byte budget exceeded"))?;
    let Some(BudgetKey(key)) = access.next_key_seed(BudgetKeySeed {
        map_bytes: next - *map_bytes,
    })?
    else {
        return Ok(None);
    };
    *map_bytes = next;
    charge(entry_cost)?;
    Ok(Some(key))
}

fn deserialize_types<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<ScriptType>, D::Error> {
    VectorSeed(TypeSeed).deserialize(deserializer)
}

#[cfg(test)]
fn deserialize_fields<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, ScriptType>, D::Error> {
    MapSeed {
        value: TypeSeed,
        entry_cost: 0,
    }
    .deserialize(deserializer)
}

fn deserialize_ordered_fields<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<(BTreeMap<String, ScriptType>, Vec<String>), D::Error> {
    struct OrderedFieldsVisitor;
    impl<'de> Visitor<'de> for OrderedFieldsVisitor {
        type Value = (BTreeMap<String, ScriptType>, Vec<String>);

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a map of struct fields")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Self::Value, A::Error> {
            prepare_map::<ScriptType, A::Error>(access.size_hint())?;
            let mut fields = BTreeMap::new();
            let mut order = Vec::new();
            let mut map_bytes = 0usize;
            while let Some(key) =
                next_map_key::<ScriptType, _>(&mut access, fields.len(), &mut map_bytes, 0)?
            {
                let value = access.next_value_seed(TypeSeed)?;
                if fields.insert(key.clone(), value).is_none() {
                    order.push(key);
                }
            }
            Ok((fields, order))
        }
    }
    deserializer.deserialize_map(OrderedFieldsVisitor)
}

pub(super) fn deserialize_table_types<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<ScriptType>, D::Error> {
    let _scope = BudgetScope::enter();
    deserialize_types(deserializer)
}

pub(super) fn serialize_table_types<S: Serializer>(
    types: &[ScriptType],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let _scope = BudgetScope::enter();
    types.serialize(serializer)
}

#[cfg(test)]
mod tests {
    use super::super::{TypeId, TypeTable};
    use super::*;
    use crate::{
        bhson,
        hson::{self, HsonMap, HsonValue},
    };

    fn nested_wire(depth: usize) -> HsonValue {
        let mut value = HsonValue::String("Int".to_owned());
        for _ in 0..depth {
            value = HsonValue::Map(HsonMap::from([("List".to_owned(), value)]));
        }
        value
    }

    #[test]
    fn binary_type_depth_is_bounded_and_recovers() {
        // Build invalid wire within the envelope budget so the type visitor,
        // rather than the untyped wire limit, enforces the logical boundary.
        let _semantic_scope = crate::limits::semantic_value_scope();
        let valid = bhson::encode(&nested_wire(MAX_SYNTAX_DEPTH)).unwrap();
        let typed = bhson::from_slice::<ScriptType>(&valid).unwrap();
        assert_eq!(bhson::to_vec(&typed).unwrap(), valid);
        let too_deep = ScriptType::List(Box::new(typed.clone()));
        assert!(bhson::to_vec(&too_deep).is_err());
        assert!(bhson::to_vec(&ScriptType::Int).is_ok());
        let invalid = bhson::encode(&nested_wire(MAX_SYNTAX_DEPTH + 1)).unwrap();
        assert!(bhson::from_slice::<ScriptType>(&invalid).is_err());
        let table_wire = HsonValue::Map(HsonMap::from([(
            "types".to_owned(),
            HsonValue::Array(vec![nested_wire(MAX_SYNTAX_DEPTH + 1)]),
        )]));
        let table_bytes = bhson::encode(&table_wire).unwrap();
        assert!(bhson::from_slice::<TypeTable>(&table_bytes).is_err());
        assert_eq!(
            hson::from_value::<ScriptType>(HsonValue::String("Int".to_owned())).unwrap(),
            ScriptType::Int
        );
    }

    #[test]
    fn binary_type_table_shares_work_across_roots() {
        let record = || {
            HsonValue::Map(HsonMap::from([(
                "Record".to_owned(),
                HsonValue::Map(HsonMap::from([(
                    "k".repeat(MAX_TYPE_WORK / 2),
                    HsonValue::String("Int".to_owned()),
                )])),
            )]))
        };
        assert!(hson::from_value::<ScriptType>(record()).is_ok());
        let wire = HsonValue::Map(HsonMap::from([(
            "types".to_owned(),
            HsonValue::Array(vec![record(), record()]),
        )]));
        let bytes = bhson::encode(&wire).unwrap();
        assert!(bhson::from_slice::<TypeTable>(&bytes).is_err());
        let stored = hson::from_value::<ScriptType>(record()).unwrap();
        let mut table = TypeTable::default();
        table.intern(stored.clone());
        table.intern(ScriptType::Optional(Box::new(stored)));
        assert!(bhson::to_vec(&table).is_err());
        assert!(bhson::to_vec(&ScriptType::Int).is_ok());
        let valid = HsonValue::Map(HsonMap::from([(
            "types".to_owned(),
            HsonValue::Array(vec![HsonValue::String("Int".to_owned())]),
        )]));
        let mut restored = hson::from_value::<TypeTable>(valid).unwrap();
        assert_eq!(restored.intern(ScriptType::Int), TypeId(0));
    }

    #[test]
    fn oversized_keys_are_rejected_and_recovers() {
        let wire = HsonValue::Map(HsonMap::from([(
            "Record".to_owned(),
            HsonValue::Map(HsonMap::from([(
                "k".repeat(MAX_TYPE_WORK),
                HsonValue::String("Int".to_owned()),
            )])),
        )]));
        assert!(hson::from_value::<ScriptType>(wire).is_err());
        assert!(hson::from_value::<ScriptType>(nested_wire(2)).is_ok());
    }

    #[test]
    fn dishonest_sequence_and_map_hints_are_rejected_before_children() {
        struct HugeSequence;
        impl<'de> SeqAccess<'de> for HugeSequence {
            type Error = de::value::Error;
            fn next_element_seed<T: DeserializeSeed<'de>>(
                &mut self,
                _: T,
            ) -> Result<Option<T::Value>, Self::Error> {
                panic!("oversized sequence must not request a child");
            }
            fn size_hint(&self) -> Option<usize> {
                Some(usize::MAX)
            }
        }
        struct HugeMap;
        impl<'de> MapAccess<'de> for HugeMap {
            type Error = de::value::Error;
            fn next_key_seed<K: DeserializeSeed<'de>>(
                &mut self,
                _: K,
            ) -> Result<Option<K::Value>, Self::Error> {
                panic!("oversized map must not request a key");
            }
            fn next_value_seed<V: DeserializeSeed<'de>>(
                &mut self,
                _: V,
            ) -> Result<V::Value, Self::Error> {
                panic!("oversized map must not request a value");
            }
            fn size_hint(&self) -> Option<usize> {
                Some(usize::MAX)
            }
        }
        let _scope = BudgetScope::enter();
        let sequence = de::value::SeqAccessDeserializer::new(HugeSequence);
        assert!(deserialize_types(sequence).is_err());
        let map = de::value::MapAccessDeserializer::new(HugeMap);
        assert!(deserialize_fields(map).is_err());
        struct OneKey;
        impl<'de> MapAccess<'de> for OneKey {
            type Error = de::value::Error;
            fn next_key_seed<K: DeserializeSeed<'de>>(
                &mut self,
                seed: K,
            ) -> Result<Option<K::Value>, Self::Error> {
                seed.deserialize(de::value::BorrowedStrDeserializer::<Self::Error>::new(
                    "field",
                ))
                .map(Some)
            }
            fn next_value_seed<V: DeserializeSeed<'de>>(
                &mut self,
                _: V,
            ) -> Result<V::Value, Self::Error> {
                panic!("map capacity must be admitted before requesting its child");
            }
        }
        let metadata = crate::hir::type_map_bytes::<ScriptType>(1).unwrap();
        BUDGET.with_borrow_mut(|slot| slot.as_mut().unwrap().remaining_bytes = metadata - 1);
        let map = de::value::MapAccessDeserializer::new(OneKey);
        assert!(deserialize_fields(map).is_err());
        let singleton = ScriptType::Record(BTreeMap::from([("field".to_owned(), ScriptType::Int)]));
        assert_eq!(
            crate::hir::admit_script_type(&singleton).unwrap().bytes,
            2 * std::mem::size_of::<ScriptType>() + "field".len() + metadata,
        );
        assert!(crate::hir::type_map_bytes::<ScriptType>(100).unwrap() < 100 * metadata);
        assert!(bhson::to_vec(&singleton).is_err());
        drop(_scope);
        assert!(bhson::to_vec(&ScriptType::Int).is_ok());
    }

    #[test]
    fn recursive_variants_keep_their_serde_shape() {
        let mut fields = BTreeMap::new();
        fields.insert(
            "field".to_owned(),
            ScriptType::Optional(Box::new(ScriptType::Int)),
        );
        let values = [
            ScriptType::Callable {
                contexts: Vec::new(),
                receiver: None,
                parameters: vec![ScriptType::Bool],
                result: Box::new(ScriptType::String),
            },
            ScriptType::TupleOf(vec![ScriptType::Int]),
            ScriptType::Callable {
                contexts: vec![ScriptType::Named(SymbolId(4))],
                receiver: Some(Box::new(ScriptType::Named(SymbolId(3)))),
                parameters: Vec::new(),
                result: Box::new(ScriptType::Bool),
            },
            ScriptType::Enum {
                name: SymbolId(1),
                arguments: vec![ScriptType::Int],
                variants: BTreeMap::from([("Some".to_owned(), vec![ScriptType::String])]),
            },
            ScriptType::Struct {
                name: SymbolId(2),
                arguments: vec![ScriptType::Bool],
                fields: fields.clone(),
                field_order: vec!["field".to_owned()],
            },
            ScriptType::Union(vec![ScriptType::Int, ScriptType::String]),
            ScriptType::Record(fields.clone()),
            ScriptType::PartialRecord(fields),
            ScriptType::Map(Box::new(ScriptType::String), Box::new(ScriptType::Int)),
        ];
        for value in values {
            let wire = hson::to_value(&value).unwrap();
            assert_eq!(hson::from_value::<ScriptType>(wire).unwrap(), value);
        }
    }
}
