use std::{
    collections::{BTreeMap, HashMap, hash_map::Entry},
    hash::BuildHasher,
};

use serde::{Deserialize, Serialize};

use crate::SymbolId;

mod type_serde;

/// Compiler-visible HKS type. Runtime values do not carry this structure except
/// for embedding-defined nominal type IDs.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ScriptType {
    Never,
    Any,
    Unit,
    Ellipsis,
    Bool,
    Int,
    UInt,
    Float,
    Duration,
    String,
    TextTemplate,
    Symbol,
    Selector,
    Module,
    Function,
    Callable {
        contexts: Vec<ScriptType>,
        receiver: Option<Box<ScriptType>>,
        parameters: Vec<ScriptType>,
        result: Box<ScriptType>,
    },
    TupleOf(Vec<ScriptType>),
    Task,
    TypeParameter(SymbolId),
    Named(SymbolId),
    Enum {
        name: SymbolId,
        arguments: Vec<ScriptType>,
        variants: BTreeMap<String, Vec<ScriptType>>,
    },
    Struct {
        name: SymbolId,
        arguments: Vec<ScriptType>,
        fields: BTreeMap<String, ScriptType>,
        field_order: Vec<String>,
    },
    Union(Vec<ScriptType>),
    /// `Optional<T>`. The source spelling `T?` is sugar for this type.
    Optional(Box<ScriptType>),
    Tuple,
    List(Box<ScriptType>),
    Record(BTreeMap<String, ScriptType>),
    /// A closed record whose keys may be absent. Present values retain their
    /// declared types; absence is not a nullable value or an inserted map key.
    PartialRecord(BTreeMap<String, ScriptType>),
    Map(Box<ScriptType>, Box<ScriptType>),
}

impl ScriptType {
    /// Yield a struct's fields in declared order, falling back to `fields`
    /// iteration order for any fields not listed in `field_order`.
    pub fn ordered_struct_fields<'a>(
        fields: &'a BTreeMap<String, ScriptType>,
        field_order: &'a [String],
    ) -> Vec<(&'a str, &'a ScriptType)> {
        let mut ordered = Vec::with_capacity(fields.len());
        let mut seen = std::collections::HashSet::with_capacity(fields.len());
        for name in field_order {
            if let Some((key, ty)) = fields.get_key_value(name)
                && seen.insert(key.as_str())
            {
                ordered.push((key.as_str(), ty));
            }
        }
        if ordered.len() < fields.len() {
            for (key, ty) in fields {
                if seen.insert(key.as_str()) {
                    ordered.push((key.as_str(), ty));
                }
            }
        }
        ordered
    }

    pub(crate) fn has_type_parameters(&self) -> bool {
        use ScriptType::*;
        match self {
            TypeParameter(_) => true,
            Optional(t) | List(t) => t.has_type_parameters(),
            Callable {
                contexts,
                receiver,
                parameters,
                result,
            } => {
                contexts.iter().any(Self::has_type_parameters)
                    || receiver
                        .as_deref()
                        .is_some_and(Self::has_type_parameters)
                    || parameters.iter().any(Self::has_type_parameters)
                    || result.has_type_parameters()
            }
            TupleOf(types) | Union(types) => types.iter().any(Self::has_type_parameters),
            Map(k, v) => k.has_type_parameters() || v.has_type_parameters(),
            Record(fields) | PartialRecord(fields) => fields.values().any(Self::has_type_parameters),
            Struct {
                arguments, fields, ..
            } => {
                arguments.iter().any(Self::has_type_parameters)
                    || fields.values().any(Self::has_type_parameters)
            }
            Enum {
                arguments,
                variants,
                ..
            } => {
                arguments.iter().any(Self::has_type_parameters)
                    || variants.values().flatten().any(Self::has_type_parameters)
            }
            _ => false,
        }
    }

    /// Native calls obey the same Any boundary as script calls. A host's
    /// conversion checks are defense in depth, not implicit script casts.
    pub(crate) fn accepts_native_argument(&self, actual: &Self) -> bool {
        self.accepts(actual)
            || matches!(self, Self::Union(types) if types.iter().any(|ty| ty.accepts_native_argument(actual)))
    }

    pub(crate) fn accepts(&self, actual: &Self) -> bool {
        self == &Self::Any
            || actual == &Self::Never
            || self == actual
            || matches!(actual, Self::Union(types) if types.iter().all(|actual| self.accepts(actual)))
            || matches!((self, actual), (Self::Function, Self::Callable { contexts, .. }) if contexts.is_empty())
            || matches!((self, actual), (Self::Tuple, Self::TupleOf(_) | Self::Unit))
            || matches!((self, actual), (Self::Unit, Self::TupleOf(empty)) | (Self::TupleOf(empty), Self::Unit) if empty.is_empty())
            || matches!((self, actual), (Self::TupleOf(expected), Self::TupleOf(actual))
                if expected.len() == actual.len() && expected.iter().zip(actual).all(|(expected, actual)| expected.accepts(actual)))
            || matches!((self, actual), (
                Self::Callable { contexts: expected_contexts, receiver: expected_receiver, parameters: expected, result },
                Self::Callable { contexts: actual_contexts, receiver: actual_receiver, parameters: actual, result: actual_result },
            ) if expected_contexts.len() == actual_contexts.len()
                && expected_contexts.iter().zip(actual_contexts).all(|(expected, actual)| actual.accepts(expected))
                && match (expected_receiver, actual_receiver) {
                    (None, None) => true,
                    (Some(expected), Some(actual)) => actual.accepts(expected),
                    _ => false,
                }
                && expected.len() == actual.len()
                && expected.iter().zip(actual).all(|(expected, actual)| actual.accepts(expected))
                && result.accepts(actual_result))
            || matches!(self, Self::Union(types) if types.iter().any(|expected| expected.accepts(actual)))
            || matches!((self, actual),
                (Self::Optional(expected), Self::Optional(actual)) if expected.accepts(actual))
            || matches!(self, Self::Optional(inner) if inner.accepts(actual))
            || matches!((self, actual),
                (Self::Named(expected), Self::Struct { name: actual, .. })
                | (Self::Struct { name: expected, .. }, Self::Named(actual))
                if expected == actual)
            || matches!((self, actual),
                (
                    Self::Struct {
                        name: expected_name,
                        arguments: expected_args,
                        fields: expected_fields,
                        ..
                    },
                    Self::Struct {
                        name: actual_name,
                        arguments: actual_args,
                        fields: actual_fields,
                        ..
                    },
                ) if expected_name == actual_name
                    && expected_args.len() == actual_args.len()
                    && expected_args
                        .iter()
                        .zip(actual_args)
                        .all(|(e, a)| e.accepts(a) && a.accepts(e))
                    && expected_fields.len() == actual_fields.len()
                    && expected_fields
                        .iter()
                        .all(|(name, expected)| actual_fields.get(name).is_some_and(|actual| expected.accepts(actual))))
            || matches!((self, actual), (Self::List(expected), Self::List(actual)) if expected.accepts(actual))
            || matches!((self, actual), (Self::Record(expected), Self::Record(actual))
                if expected.len() == actual.len()
                    && expected.iter().all(|(name, expected)|
                        actual.get(name).is_some_and(|actual| expected.accepts(actual))))
            || matches!((self, actual),
                (Self::PartialRecord(expected), Self::Record(actual) | Self::PartialRecord(actual))
                    if actual.iter().all(|(name, actual)|
                        expected.get(name).is_some_and(|expected| expected.accepts(actual))))
            || matches!((self, actual),
                (Self::Map(key, value), Self::Record(fields) | Self::PartialRecord(fields))
                    if key.accepts(&Self::String)
                        && fields.values().all(|actual| value.accepts(actual)))
            || matches!((self, actual), (Self::TextTemplate, Self::String))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct TypeId(pub u32);

/// Canonical type storage used by typed HIR nodes.
///
/// The hash index is a derived cache; IDs and serialization follow insertion order.
#[derive(Clone, Debug, Default, Serialize)]
pub struct TypeTable {
    #[serde(serialize_with = "type_serde::serialize_table_types")]
    types: Vec<ScriptType>,
    #[serde(skip)]
    index: HashMap<u64, TypeBucket>,
}

#[derive(Clone, Debug)]
struct TypeBucket {
    first: TypeId,
    // The common, collision-free case does not allocate a separate bucket.
    collisions: Vec<TypeId>,
}

impl PartialEq for TypeTable {
    fn eq(&self, other: &Self) -> bool {
        self.types == other.types
    }
}

impl Eq for TypeTable {}

impl<'de> Deserialize<'de> for TypeTable {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename = "TypeTable")]
        struct StoredTypeTable {
            #[serde(deserialize_with = "type_serde::deserialize_table_types")]
            types: Vec<ScriptType>,
        }

        let stored = StoredTypeTable::deserialize(deserializer)?;
        let mut table = Self {
            types: stored.types,
            index: HashMap::default(),
        };
        for (position, ty) in table.types.iter().enumerate() {
            let id = TypeId(u32::try_from(position).map_err(serde::de::Error::custom)?);
            let hash = table.index.hasher().hash_one(ty);
            match table.index.entry(hash) {
                Entry::Vacant(entry) => {
                    entry.insert(TypeBucket {
                        first: id,
                        collisions: Vec::new(),
                    });
                }
                Entry::Occupied(mut entry) => entry.get_mut().collisions.push(id),
            }
        }
        Ok(table)
    }
}

impl TypeTable {
    pub fn intern(&mut self, ty: ScriptType) -> TypeId {
        let hash = self.index.hasher().hash_one(&ty);
        self.intern_hashed(ty, hash)
    }

    fn intern_hashed(&mut self, ty: ScriptType, hash: u64) -> TypeId {
        let entry = self.index.entry(hash);
        if let Entry::Occupied(bucket) = &entry {
            let bucket = bucket.get();
            for id in std::iter::once(bucket.first).chain(bucket.collisions.iter().copied()) {
                if self.types[id.0 as usize] == ty {
                    return id;
                }
            }
        }
        let id =
            TypeId(u32::try_from(self.types.len()).expect("HIR type table exceeds u32 capacity"));
        self.types.push(ty);
        match entry {
            Entry::Vacant(entry) => {
                entry.insert(TypeBucket {
                    first: id,
                    collisions: Vec::new(),
                });
            }
            Entry::Occupied(mut entry) => entry.get_mut().collisions.push(id),
        }
        id
    }

    pub fn get(&self, id: TypeId) -> Option<&ScriptType> {
        self.types.get(id.0 as usize)
    }

    pub fn types(&self) -> &[ScriptType] {
        &self.types
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structurally_equal_types_share_an_id() {
        let mut types = TypeTable::default();
        let first = types.intern(ScriptType::List(Box::new(ScriptType::String)));
        let second = types.intern(ScriptType::List(Box::new(ScriptType::String)));
        assert_eq!(first, second);
        assert_eq!(types.types().len(), 1);
    }

    #[test]
    fn type_ids_follow_first_appearance() {
        let mut types = TypeTable::default();
        assert_eq!(types.intern(ScriptType::String), TypeId(0));
        assert_eq!(types.intern(ScriptType::Int), TypeId(1));
        assert_eq!(types.intern(ScriptType::String), TypeId(0));
        assert_eq!(types.intern(ScriptType::Bool), TypeId(2));
        assert_eq!(
            types.types(),
            &[ScriptType::String, ScriptType::Int, ScriptType::Bool]
        );
    }

    #[test]
    fn serialization_preserves_the_types_only_shape() {
        use crate::hson::{self, HsonMap, HsonValue};

        let mut types = TypeTable::default();
        types.intern(ScriptType::String);
        types.intern(ScriptType::List(Box::new(ScriptType::Int)));
        types.intern(ScriptType::Bool);
        assert_eq!(
            hson::to_value(&types).unwrap(),
            HsonValue::Map(HsonMap::from([(
                "types".to_owned(),
                HsonValue::Array(vec![
                    HsonValue::String("String".to_owned()),
                    HsonValue::Map(HsonMap::from([(
                        "List".to_owned(),
                        HsonValue::String("Int".to_owned()),
                    )])),
                    HsonValue::String("Bool".to_owned()),
                ]),
            )]))
        );
    }

    #[test]
    fn deserialized_duplicates_keep_the_first_id() {
        use crate::hson::{self, HsonMap, HsonValue};

        let serialized = HsonValue::Map(HsonMap::from([(
            "types".to_owned(),
            HsonValue::Array(vec![
                HsonValue::String("String".to_owned()),
                HsonValue::String("Bool".to_owned()),
                HsonValue::String("String".to_owned()),
            ]),
        )]));
        let mut restored: TypeTable = hson::from_value(serialized.clone()).unwrap();

        assert_eq!(restored.intern(ScriptType::String), TypeId(0));
        assert_eq!(restored.intern(ScriptType::Bool), TypeId(1));
        assert_eq!(hson::to_value(&restored).unwrap(), serialized);
        assert_eq!(restored.intern(ScriptType::Int), TypeId(3));
    }

    #[test]
    fn hash_collisions_compare_structural_equality() {
        let mut types = TypeTable::default();
        let entries = [
            ScriptType::Int,
            ScriptType::UInt,
            ScriptType::List(Box::new(ScriptType::Int)),
            ScriptType::List(Box::new(ScriptType::String)),
        ];
        for (position, ty) in entries.iter().enumerate() {
            assert_eq!(types.intern_hashed(ty.clone(), 7), TypeId(position as u32));
        }
        for (position, ty) in entries.iter().enumerate().rev() {
            assert_eq!(types.intern_hashed(ty.clone(), 7), TypeId(position as u32));
        }
        assert_eq!(types.types(), entries.as_slice());
        assert_eq!(types.index.len(), 1);
        assert_eq!(types.index[&7].collisions.len(), entries.len() - 1);

        let mut normally_hashed = TypeTable::default();
        for ty in entries {
            normally_hashed.intern(ty);
        }
        assert_eq!(types, normally_hashed);
    }
}
