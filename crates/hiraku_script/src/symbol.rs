//! Deterministic symbols shared by API manifests, bytecode metadata and snapshots.

use serde::{Deserialize, Serialize};
use std::{
    borrow::{Borrow, Cow},
    collections::HashMap,
    hash::{Hash, Hasher},
    sync::Arc,
};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct SymbolName(pub(crate) Arc<String>);

impl Borrow<str> for SymbolName {
    fn borrow(&self) -> &str {
        self.0.as_str()
    }
}

impl Hash for SymbolName {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.as_str().hash(state);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct SymbolId(pub u32);

#[derive(Clone, Serialize)]
pub struct SymbolManifest {
    symbols: Arc<Vec<Arc<String>>>,
    #[serde(skip)]
    index: Option<Arc<HashMap<SymbolName, SymbolId>>>,
    #[serde(skip)]
    copy_work: usize,
}

impl Default for SymbolManifest {
    fn default() -> Self {
        static EMPTY: std::sync::LazyLock<SymbolManifest> =
            std::sync::LazyLock::new(|| SymbolManifest {
                symbols: Arc::new(Vec::new()),
                index: None,
                copy_work: 0,
            });
        (*EMPTY).clone()
    }
}

impl std::fmt::Debug for SymbolManifest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SymbolManifest")
            .field("symbols", &self.symbols)
            .finish()
    }
}

impl PartialEq for SymbolManifest {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.symbols, &other.symbols) || self.symbols == other.symbols
    }
}
impl Eq for SymbolManifest {}

impl<'de> Deserialize<'de> for SymbolManifest {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename = "SymbolManifest")]
        struct Stored {
            symbols: Arc<Vec<Arc<String>>>,
        }
        let stored = Stored::deserialize(deserializer)?;
        let names_bytes = stored.symbols.iter().try_fold(
            2 * std::mem::size_of::<usize>()
                + std::mem::size_of::<Vec<Arc<String>>>()
                + stored.symbols.capacity() * std::mem::size_of::<Arc<String>>(),
            |bytes, name| {
                bytes
                    .checked_add(2 * std::mem::size_of::<usize>() + std::mem::size_of::<String>())
                    .and_then(|bytes| bytes.checked_add(name.capacity()))
            },
        );
        let cache_bytes = stored
            .symbols
            .len()
            .checked_mul(4)
            .and_then(|slots| {
                slots.checked_mul(
                    std::mem::size_of::<(SymbolName, SymbolId)>() + std::mem::size_of::<usize>(),
                )
            })
            .and_then(|bytes| {
                bytes.checked_add(
                    2 * std::mem::size_of::<usize>()
                        + std::mem::size_of::<HashMap<SymbolName, SymbolId>>(),
                )
            });
        if stored.symbols.len() > crate::limits::MAX_TYPE_WORK
            || names_bytes
                .and_then(|bytes| cache_bytes.and_then(|cache| bytes.checked_add(cache)))
                .is_none_or(|bytes| bytes > crate::limits::MAX_VALUE_BYTES)
        {
            return Err(serde::de::Error::custom(
                "symbol manifest byte/work budget exceeded",
            ));
        }
        let mut index = HashMap::with_capacity(stored.symbols.len());
        for (position, symbol) in stored.symbols.iter().enumerate() {
            let id = SymbolId(u32::try_from(position).map_err(serde::de::Error::custom)?);
            if index.insert(SymbolName(symbol.clone()), id).is_some() {
                return Err(serde::de::Error::custom(SymbolManifestError::Duplicate(
                    symbol.as_str().to_owned(),
                )));
            }
        }
        Ok(Self {
            symbols: stored.symbols,
            index: Some(Arc::new(index)),
            copy_work: 0,
        })
    }
}

impl SymbolManifest {
    pub fn symbols(&self) -> &[Arc<String>] {
        &self.symbols
    }

    pub fn resolve(&self, id: SymbolId) -> Option<&str> {
        self.symbols.get(id.0 as usize).map(|name| name.as_str())
    }

    pub fn find(&self, symbol: &str) -> Option<SymbolId> {
        match &self.index {
            Some(index) => index.get(symbol).copied(),
            None => self
                .symbols
                .iter()
                .position(|name| name.as_str() == symbol)
                .map(|position| SymbolId(position as u32)),
        }
    }

    pub(crate) fn names_storage_id(&self) -> usize {
        Arc::as_ptr(&self.symbols) as usize
    }
    pub(crate) fn names_storage_bytes(&self) -> usize {
        2 * std::mem::size_of::<usize>()
            + std::mem::size_of::<Vec<Arc<String>>>()
            + self.symbols.capacity() * std::mem::size_of::<Arc<String>>()
    }
    pub(crate) fn lookup_storage_bytes(&self) -> usize {
        self.index.as_ref().map_or(0, |index| {
            2 * std::mem::size_of::<usize>()
                + std::mem::size_of::<HashMap<SymbolName, SymbolId>>()
                + index.capacity().saturating_mul(2).saturating_mul(
                    std::mem::size_of::<(SymbolName, SymbolId)>() + std::mem::size_of::<usize>(),
                )
        })
    }
    pub(crate) fn copy_work(&self) -> usize {
        self.copy_work
    }
    pub(crate) fn discard_lookup_cache(&mut self) {
        self.index = None;
    }
}

#[derive(Clone, Debug, Default)]
pub struct SymbolInterner {
    manifest: SymbolManifest,
}

impl SymbolInterner {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn intern<'a>(&mut self, symbol: impl Into<Cow<'a, str>>) -> SymbolId {
        let symbol = symbol.into();
        if let Some(id) = self.get(symbol.as_ref()) {
            return id;
        }
        self.insert_name(Arc::new(symbol.into_owned()))
    }

    pub(crate) fn intern_shared(&mut self, symbol: &Arc<String>) -> SymbolId {
        if let Some(id) = self.get(symbol.as_str()) {
            return id;
        }
        self.insert_name(symbol.clone())
    }

    fn insert_name(&mut self, name: Arc<String>) -> SymbolId {
        let id = SymbolId(
            u32::try_from(self.manifest.symbols.len())
                .expect("symbol manifest exceeds u32 capacity"),
        );
        let index = self
            .manifest
            .index
            .get_or_insert_with(|| Arc::new(HashMap::new()));
        if Arc::get_mut(index).is_none() {
            self.manifest.copy_work += index.len();
        }
        Arc::make_mut(index).insert(SymbolName(name.clone()), id);
        if Arc::get_mut(&mut self.manifest.symbols).is_none() {
            let len = self.manifest.symbols.len();
            let mut names = Vec::with_capacity(len.saturating_mul(2).max(4));
            names.extend(self.manifest.symbols.iter().cloned());
            self.manifest.symbols = Arc::new(names);
            self.manifest.copy_work += len;
        }
        let names = Arc::get_mut(&mut self.manifest.symbols).expect("symbol names root is unique");
        if names.len() == names.capacity() {
            self.manifest.copy_work += names.len();
        }
        names.push(name);
        id
    }

    pub fn get(&self, symbol: &str) -> Option<SymbolId> {
        self.manifest.find(symbol)
    }

    pub fn resolve(&self, id: SymbolId) -> Option<&str> {
        self.manifest.resolve(id)
    }

    pub fn manifest(&self) -> SymbolManifest {
        self.manifest.clone()
    }

    pub fn from_manifest(mut manifest: SymbolManifest) -> Result<Self, SymbolManifestError> {
        if manifest.index.is_none() {
            let mut index = HashMap::with_capacity(manifest.symbols.len());
            for (position, name) in manifest.symbols.iter().enumerate() {
                if index
                    .insert(SymbolName(name.clone()), SymbolId(position as u32))
                    .is_some()
                {
                    return Err(SymbolManifestError::Duplicate(name.as_str().to_owned()));
                }
            }
            manifest.copy_work += manifest.symbols.len();
            manifest.index = Some(Arc::new(index));
        }
        Ok(Self { manifest })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SymbolManifestError {
    Duplicate(String),
}

impl std::fmt::Display for SymbolManifestError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Duplicate(symbol) => write!(formatter, "duplicate manifest symbol `{symbol}`"),
        }
    }
}

impl std::error::Error for SymbolManifestError {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SharedStrings;

    #[test]
    fn shared_pool_order_never_changes_manifest_ids() {
        let first_pool = SharedStrings::with_budget(4096);
        let second_pool = SharedStrings::with_budget(4096);
        first_pool.intern("bob");
        second_pool.intern("alice");
        let mut first = SymbolInterner::new();
        let mut second = SymbolInterner::new();
        for name in ["alice", "bob", "Position", "relative"] {
            assert_eq!(first.intern(name), second.intern(name));
        }
        assert_eq!(first.manifest(), second.manifest());
        assert_ne!(first_pool.intern("alice"), second_pool.intern("alice"));
    }

    #[test]
    fn full_pool_falls_back_without_losing_symbols() {
        let pool = SharedStrings::with_budget(1);
        assert!(pool.intern("alice").is_none());
        let mut symbols = SymbolInterner::new();
        let id = symbols.intern("alice");
        assert_eq!(symbols.get("alice"), Some(id));
        assert_eq!(symbols.intern("alice"), id);
        assert_eq!(symbols.resolve(id), Some("alice"));
        let owned = "owned-fallback".to_owned();
        let allocation = owned.as_ptr();
        let owned_id = symbols.intern(owned);
        assert_eq!(symbols.resolve(owned_id).unwrap().as_ptr(), allocation);
    }

    #[test]
    fn manifest_preserves_ids_across_restore() {
        let mut interner = SymbolInterner::new();
        let position = interner.intern("Position");
        let relative = interner.intern("relative");
        let manifest = interner.manifest();
        let restored =
            SymbolInterner::from_manifest(manifest.clone()).expect("manifest must restore");
        assert_eq!(restored.get("Position"), Some(position));
        assert_eq!(restored.get("relative"), Some(relative));
        assert_eq!(restored.resolve(relative), Some("relative"));
        assert!(Arc::ptr_eq(
            &manifest.symbols()[0],
            &restored.manifest().symbols()[0]
        ));
        let mut shared = SymbolInterner::new();
        let shared_id = shared.intern_shared(&manifest.symbols()[0]);
        assert_eq!(shared.resolve(shared_id), Some("Position"));
        assert!(Arc::ptr_eq(
            &manifest.symbols()[0],
            &shared.manifest().symbols()[0]
        ));
        let mut branch = restored.clone();
        let next = branch.intern("next");
        assert_eq!(next, SymbolId(2));
        assert_eq!(manifest.find("next"), None);
        assert!(Arc::ptr_eq(
            &manifest.symbols()[0],
            &branch.manifest().symbols()[0]
        ));
        let expected = crate::hson::HsonValue::Map(crate::hson::HsonMap::from([(
            "symbols".to_owned(),
            crate::hson::HsonValue::Array(vec![
                crate::hson::HsonValue::String("Position".to_owned()),
                crate::hson::HsonValue::String("relative".to_owned()),
            ]),
        )]));
        assert_eq!(crate::hson::to_value(&manifest).unwrap(), expected);
        let decoded: SymbolManifest = crate::hson::from_value(expected).unwrap();
        let mut malformed = crate::hson::to_value(&manifest).unwrap();
        if let crate::hson::HsonValue::Map(fields) = &mut malformed {
            if let Some(crate::hson::HsonValue::Array(names)) = fields.get_mut("symbols") {
                names.push(names[0].clone());
            }
        }
        assert!(crate::hson::from_value::<SymbolManifest>(malformed).is_err());
        assert_eq!(decoded, manifest);
        let mut detached = manifest.clone();
        detached.discard_lookup_cache();
        assert_eq!(detached.find("relative"), Some(relative));
        assert_eq!(
            SymbolInterner::from_manifest(detached)
                .unwrap()
                .get("Position"),
            Some(position)
        );
    }
}
