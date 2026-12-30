//! Portable type contracts for independently compiled execution domains.
//!
//! This is compiler metadata, not permission to transfer values or heap IDs.
//! The host must supply stable logical module paths when compiling both domains.
use std::collections::BTreeMap;

use crate::{FunctionSignature, ScriptType, SymbolId, SymbolInterner, SymbolManifest};

/// Borrow declaration provenance without copying shared project metadata.
pub trait TypeOriginLookup {
    fn origin(&self, name: &str) -> Option<&str>;
}

impl TypeOriginLookup for BTreeMap<String, String> {
    fn origin(&self, name: &str) -> Option<&str> {
        self.get(name).map(String::as_str)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct NominalOrigin {
    pub module: String,
    pub declaration: String,
}

/// A complete signature whose nominal identities do not depend on native
/// registration order or the source program's symbol numbering.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FunctionContract {
    signature: FunctionSignature,
    symbols: SymbolManifest,
    origins: BTreeMap<String, NominalOrigin>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContractError {
    MissingDeclaration(String),
    DuplicateWireSymbol(String),
    MissingModule(crate::ModuleId),
    MissingFunction {
        module: crate::ModuleId,
        symbol: SymbolId,
    },
    MissingSymbol(SymbolId),
    MissingOrigin(String),
    UnsupportedType(ScriptType),
}

impl std::fmt::Display for ContractError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingDeclaration(name) => write!(f, "missing contract declaration `{name}`"),
            Self::DuplicateWireSymbol(name) => write!(f, "ambiguous wire identity `{name}`"),
            Self::MissingModule(module) => {
                write!(f, "type contract refers to missing module {module:?}")
            }
            Self::MissingFunction { module, symbol } => write!(
                f,
                "type contract refers to missing function {symbol:?} in {module:?}"
            ),
            Self::MissingSymbol(id) => write!(f, "type contract refers to missing symbol {id:?}"),
            Self::MissingOrigin(name) => write!(
                f,
                "type `{name}` has no script declaration provenance; register a shared contract before crossing execution domains"
            ),
            Self::UnsupportedType(ty) => write!(
                f,
                "type contract contains unresolved or host-specific type {ty:?}"
            ),
        }
    }
}

impl std::error::Error for ContractError {}

impl FunctionContract {
    pub fn new(
        signature: &FunctionSignature,
        symbols: &SymbolManifest,
        origins: &dyn TypeOriginLookup,
    ) -> Result<Self, ContractError> {
        let mut canonical = Canonicalizer {
            symbols,
            origins,
            output: SymbolInterner::new(),
            portable_origins: BTreeMap::new(),
        };
        let signature = FunctionSignature {
            receiver: signature
                .receiver
                .as_ref()
                .map(|ty| canonical.ty(ty))
                .transpose()?,
            parameters: signature
                .parameters
                .iter()
                .map(|ty| canonical.ty(ty))
                .collect::<Result<_, _>>()?,
            variadic: signature
                .variadic
                .as_ref()
                .map(|ty| canonical.ty(ty))
                .transpose()?,
            result: canonical.ty(&signature.result)?,
            auto_bounds: signature
                .auto_bounds
                .iter()
                .map(|(param, protocol)| {
                    let name = symbols
                        .resolve(*param)
                        .ok_or(ContractError::MissingSymbol(*param))?;
                    Ok((canonical.output.intern(name), protocol.clone()))
                })
                .collect::<Result<_, ContractError>>()?,
        };
        Ok(Self {
            signature,
            symbols: canonical.output.manifest(),
            origins: canonical.portable_origins,
        })
    }

    pub fn signature(&self) -> &FunctionSignature {
        &self.signature
    }
    pub fn symbols(&self) -> &SymbolManifest {
        &self.symbols
    }
    pub fn nominal_origins(&self) -> &BTreeMap<String, NominalOrigin> {
        &self.origins
    }

    /// Import only type metadata, never executable code or native grants.
    pub fn import(&self, symbols: &mut SymbolInterner) -> FunctionSignature {
        let mut remap =
            |id| symbols.intern(self.symbols.resolve(id).expect("validated contract symbol"));
        FunctionSignature {
            receiver: self
                .signature
                .receiver
                .as_ref()
                .map(|ty| map_type_symbols(ty, &mut remap)),
            parameters: self
                .signature
                .parameters
                .iter()
                .map(|ty| map_type_symbols(ty, &mut remap))
                .collect(),
            variadic: self
                .signature
                .variadic
                .as_ref()
                .map(|ty| map_type_symbols(ty, &mut remap)),
            result: map_type_symbols(&self.signature.result, &mut remap),
            auto_bounds: self
                .signature
                .auto_bounds
                .iter()
                .map(|(param, protocol)| (remap(*param), protocol.clone()))
                .collect(),
        }
    }
}

struct Canonicalizer<'a> {
    symbols: &'a SymbolManifest,
    origins: &'a dyn TypeOriginLookup,
    output: SymbolInterner,
    portable_origins: BTreeMap<String, NominalOrigin>,
}

impl Canonicalizer<'_> {
    fn nominal(&mut self, symbol: SymbolId) -> Result<SymbolId, ContractError> {
        let name = self
            .symbols
            .resolve(symbol)
            .ok_or(ContractError::MissingSymbol(symbol))?;
        let origin = self
            .origins
            .origin(name)
            .ok_or_else(|| ContractError::MissingOrigin(name.into()))?;
        // Length-prefix the path so punctuation in module paths cannot alias a
        // different (module, declaration) pair.
        let prefix = format!("{}:{origin}", origin.len());
        let declaration = name.strip_prefix(&prefix).unwrap_or(name);
        let portable = format!("{prefix}{declaration}");
        self.portable_origins.insert(
            portable.clone(),
            NominalOrigin {
                module: origin.to_owned(),
                declaration: declaration.into(),
            },
        );
        Ok(self.output.intern(portable))
    }

    fn types(&mut self, types: &[ScriptType]) -> Result<Vec<ScriptType>, ContractError> {
        types.iter().map(|ty| self.ty(ty)).collect()
    }

    fn ty(&mut self, ty: &ScriptType) -> Result<ScriptType, ContractError> {
        use ScriptType as T;
        Ok(match ty {
            T::Struct {
                name,
                arguments,
                fields,
                field_order,
            } => T::Struct {
                name: self.nominal(*name)?,
                arguments: self.types(arguments)?,
                fields: fields
                    .iter()
                    .map(|(key, value)| Ok((key.clone(), self.ty(value)?)))
                    .collect::<Result<_, ContractError>>()?,
                field_order: field_order.clone(),
            },
            T::Enum {
                name,
                arguments,
                variants,
            } => T::Enum {
                name: self.nominal(*name)?,
                arguments: self.types(arguments)?,
                variants: variants
                    .iter()
                    .map(|(key, values)| Ok((key.clone(), self.types(values)?)))
                    .collect::<Result<_, ContractError>>()?,
            },
            T::Callable { .. } => return Err(ContractError::UnsupportedType(ty.clone())),
            T::TupleOf(types) => T::TupleOf(self.types(types)?),
            T::Union(types) => T::Union(self.types(types)?),
            T::Optional(inner) => T::Optional(Box::new(self.ty(inner)?)),
            T::List(inner) => T::List(Box::new(self.ty(inner)?)),
            T::Map(key, value) => T::Map(Box::new(self.ty(key)?), Box::new(self.ty(value)?)),
            T::Record(fields) => T::Record(
                fields
                    .iter()
                    .map(|(key, value)| Ok((key.clone(), self.ty(value)?)))
                    .collect::<Result<_, ContractError>>()?,
            ),
            T::PartialRecord(fields) => T::PartialRecord(
                fields
                    .iter()
                    .map(|(key, value)| Ok((key.clone(), self.ty(value)?)))
                    .collect::<Result<_, ContractError>>()?,
            ),
            T::Named(_)
            | T::TypeParameter(_)
            | T::Function
            | T::Task
            | T::Any
            | T::Tuple
            | T::Selector => {
                return Err(ContractError::UnsupportedType(ty.clone()));
            }
            T::Never
            | T::Unit
            | T::Ellipsis
            | T::Bool
            | T::Int
            | T::UInt
            | T::Float
            | T::Duration
            | T::String
            | T::TextTemplate
            | T::Symbol
            | T::Module => ty.clone(),
        })
    }
}

/// Cache once per source module. Nominal wire names are provenance-qualified,
/// while every SymbolId retains its original index; the existing persistence
/// codec can then encode/decode values directly without an extra value remap.
pub fn wire_symbols(
    symbols: &SymbolManifest,
    origins: &dyn TypeOriginLookup,
) -> Result<SymbolManifest, ContractError> {
    let mut wire = SymbolInterner::new();
    for (index, name) in symbols.symbols().iter().enumerate() {
        let portable = origins.origin(name.as_str()).map_or_else(
            || std::borrow::Cow::Borrowed(name.as_str()),
            |origin| {
                let prefix = format!("{}:{origin}", origin.len());
                if name.starts_with(&prefix) {
                    std::borrow::Cow::Borrowed(name.as_str())
                } else {
                    std::borrow::Cow::Owned(format!("{prefix}{name}"))
                }
            },
        );
        // A compiled program may already use an admitted canonical identity.
        // Keep the unused source spelling distinct rather than aliasing IDs.
        let portable =
            if portable.as_ref() != name.as_str() && symbols.find(portable.as_ref()).is_some() {
                std::borrow::Cow::Borrowed(name.as_str())
            } else {
                portable
            };
        let actual = if portable.as_ref() == name.as_str() {
            wire.intern_shared(name)
        } else {
            wire.intern(portable)
        };
        if actual.0 as usize != index {
            return Err(ContractError::DuplicateWireSymbol(
                wire.resolve(actual)
                    .expect("interned wire symbol")
                    .to_owned(),
            ));
        }
    }
    Ok(wire.manifest())
}

/// Remap nominal identities while retaining their complete nested schemas.
pub(crate) fn map_type_symbols(
    ty: &ScriptType,
    map: &mut impl FnMut(SymbolId) -> SymbolId,
) -> ScriptType {
    map_type_symbols_with(ty, &mut |id, _| map(id))
}

/// Distinguishes structural/enum declaration owners from ordinary symbolic
/// references and type variables, which may shadow those declaration names.
pub(crate) fn map_type_symbols_with(
    ty: &ScriptType,
    map: &mut impl FnMut(SymbolId, bool) -> SymbolId,
) -> ScriptType {
    let mut active_structs = BTreeMap::new();
    map_type_symbols_inner(ty, map, &mut active_structs)
}

fn map_type_symbols_inner(
    ty: &ScriptType,
    map: &mut impl FnMut(SymbolId, bool) -> SymbolId,
    active_structs: &mut BTreeMap<SymbolId, SymbolId>,
) -> ScriptType {
    use ScriptType as T;
    match ty {
        T::Named(id) => T::Named(
            active_structs
                .get(id)
                .copied()
                .unwrap_or_else(|| map(*id, false)),
        ),
        T::TypeParameter(id) => T::TypeParameter(map(*id, false)),
        T::Struct {
            name,
            arguments,
            fields,
            field_order,
        } => {
            let mapped_name = map(*name, true);
            let mapped_args = arguments
                .iter()
                .map(|ty| map_type_symbols_inner(ty, map, active_structs))
                .collect();
            let prev = active_structs.insert(*name, mapped_name);
            let mapped_fields = fields
                .iter()
                .map(|(key, ty)| (key.clone(), map_type_symbols_inner(ty, map, active_structs)))
                .collect();
            if let Some(prev) = prev {
                active_structs.insert(*name, prev);
            } else {
                active_structs.remove(name);
            }
            T::Struct {
                name: mapped_name,
                arguments: mapped_args,
                fields: mapped_fields,
                field_order: field_order.clone(),
            }
        }
        T::Enum {
            name,
            arguments,
            variants,
        } => T::Enum {
            name: map(*name, true),
            arguments: arguments
                .iter()
                .map(|ty| map_type_symbols_inner(ty, map, active_structs))
                .collect(),
            variants: variants
                .iter()
                .map(|(key, types)| {
                    (
                        key.clone(),
                        types
                            .iter()
                            .map(|ty| map_type_symbols_inner(ty, map, active_structs))
                            .collect(),
                    )
                })
                .collect(),
        },
        T::Callable {
            contexts,
            receiver,
            parameters,
            result,
        } => T::Callable {
            contexts: contexts
                .iter()
                .map(|ty| map_type_symbols_inner(ty, map, active_structs))
                .collect(),
            receiver: receiver
                .as_deref()
                .map(|ty| Box::new(map_type_symbols_inner(ty, map, active_structs))),
            parameters: parameters
                .iter()
                .map(|ty| map_type_symbols_inner(ty, map, active_structs))
                .collect(),
            result: Box::new(map_type_symbols_inner(result, map, active_structs)),
        },
        T::Record(fields) => T::Record(
            fields
                .iter()
                .map(|(key, ty)| (key.clone(), map_type_symbols_inner(ty, map, active_structs)))
                .collect(),
        ),
        T::PartialRecord(fields) => T::PartialRecord(
            fields
                .iter()
                .map(|(key, ty)| (key.clone(), map_type_symbols_inner(ty, map, active_structs)))
                .collect(),
        ),
        T::TupleOf(types) => T::TupleOf(
            types
                .iter()
                .map(|ty| map_type_symbols_inner(ty, map, active_structs))
                .collect(),
        ),
        T::Union(types) => T::Union(
            types
                .iter()
                .map(|ty| map_type_symbols_inner(ty, map, active_structs))
                .collect(),
        ),
        T::List(inner) => T::List(Box::new(map_type_symbols_inner(inner, map, active_structs))),
        T::Optional(inner) => {
            T::Optional(Box::new(map_type_symbols_inner(inner, map, active_structs)))
        }
        T::Map(key, value) => T::Map(
            Box::new(map_type_symbols_inner(key, map, active_structs)),
            Box::new(map_type_symbols_inner(value, map, active_structs)),
        ),
        _ => ty.clone(),
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn contract(prefix: bool, origin: &str, payload: ScriptType) -> FunctionContract {
        let mut symbols = SymbolInterner::new();
        if prefix {
            symbols.intern("unrelated");
        }
        let name = symbols.intern("Reply");
        let reply = ScriptType::Enum {
            name,
            arguments: vec![payload.clone()],
            variants: BTreeMap::from([
                ("accepted".into(), vec![payload]),
                ("cancelled".into(), vec![]),
            ]),
        };
        let signature = FunctionSignature {
            receiver: Some(reply.clone()),
            parameters: vec![ScriptType::List(Box::new(ScriptType::Optional(Box::new(
                reply.clone(),
            ))))],
            variadic: Some(reply.clone()),
            result: reply,
            auto_bounds: Vec::new(),
        };
        FunctionContract::new(
            &signature,
            &symbols.manifest(),
            &BTreeMap::from([("Reply".into(), origin.into())]),
        )
        .expect("complete nominal contract")
    }

    #[test]
    fn nested_generic_enum_signatures_are_independent_of_symbol_numbering() {
        let left = contract(false, "contracts.hks", ScriptType::String);
        assert_eq!(left, contract(true, "contracts.hks", ScriptType::String));
        assert_ne!(left, contract(false, "other.hks", ScriptType::String));
        assert_ne!(left, contract(false, "contracts.hks", ScriptType::Int));
    }

    #[test]
    fn incomplete_contracts_fail_closed() {
        let mut symbols = SymbolInterner::new();
        let name = symbols.intern("Input");
        let struct_type = ScriptType::Struct {
            name,
            arguments: vec![],
            fields: BTreeMap::new(),
            field_order: vec![],
        };
        let signature = |ty| FunctionSignature {
            receiver: None,
            parameters: vec![ty],
            variadic: None,
            result: ScriptType::Unit,
            auto_bounds: Vec::new(),
        };
        assert!(matches!(
            FunctionContract::new(
                &signature(struct_type.clone()),
                &symbols.manifest(),
                &BTreeMap::new()
            ),
            Err(ContractError::MissingOrigin(_))
        ));
        assert!(matches!(
            FunctionContract::new(
                &signature(struct_type),
                &SymbolManifest::default(),
                &BTreeMap::new()
            ),
            Err(ContractError::MissingSymbol(_))
        ));
        for ty in [
            ScriptType::Named(name),
            ScriptType::TypeParameter(name),
            ScriptType::Function,
            ScriptType::Task,
            ScriptType::Callable {
                contexts: Vec::new(),
                receiver: None,
                parameters: vec![],
                result: Box::new(ScriptType::Unit),
            },
            ScriptType::Any,
            ScriptType::Callable {
                contexts: Vec::new(),
                receiver: None,
                parameters: Vec::new(),
                result: Box::new(ScriptType::Int),
            },
        ] {
            assert!(matches!(
                FunctionContract::new(&signature(ty), &symbols.manifest(), &BTreeMap::new()),
                Err(ContractError::UnsupportedType(_))
            ));
        }
    }
}
