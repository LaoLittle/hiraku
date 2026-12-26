use super::{Budget, CompileError, FunctionSignature, ProjectInterface, SymbolId};
use crate::ScriptType;
use std::{
    collections::{BTreeMap, BTreeSet, btree_map, btree_set},
    iter::Peekable,
    mem::size_of,
    ops::Index,
    sync::Arc,
};

type Functions = BTreeMap<SymbolId, Arc<FunctionSignature>>;
type CallSpecs = BTreeMap<SymbolId, Arc<crate::call_binding::FunctionCallSpec>>;
type Globals = BTreeMap<Arc<str>, Arc<(ScriptType, bool)>>;
type Names = BTreeSet<Arc<str>>;

#[derive(Debug)]
pub(super) struct ModuleVisibility {
    functions: BTreeSet<SymbolId>,
    common_functions: Arc<BTreeSet<SymbolId>>,
    exports: Arc<Names>,
    visible: Arc<Names>,
}

impl ModuleVisibility {
    fn function(&self, symbol: &SymbolId) -> bool {
        self.functions.contains(symbol) || self.common_functions.contains(symbol)
    }
}

#[derive(Debug, Default)]
pub(super) struct FunctionIndex {
    groups: BTreeMap<usize, Arc<[SymbolId]>>,
    common: Arc<BTreeSet<SymbolId>>,
}

impl FunctionIndex {
    pub(super) fn insert(
        &mut self,
        module: usize,
        bare: bool,
        symbols: Vec<SymbolId>,
        budget: &mut Budget,
    ) -> Result<(), CompileError> {
        if symbols.is_empty() {
            return Ok(());
        }
        if bare {
            for symbol in symbols {
                budget.charge(1, map_growth::<SymbolId, ()>(self.common.len())?)?;
                Arc::make_mut(&mut self.common).insert(symbol);
            }
        } else {
            let bytes = symbols
                .len()
                .checked_mul(size_of::<SymbolId>())
                .and_then(|bytes| bytes.checked_add(2 * size_of::<usize>()))
                .ok_or_else(byte_error)?;
            budget.charge(
                symbols.len(),
                bytes
                    .checked_add(map_growth::<usize, Arc<[SymbolId]>>(self.groups.len())?)
                    .ok_or_else(byte_error)?,
            )?;
            self.groups.insert(module, Arc::from(symbols));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct FunctionView {
    values: Option<Arc<Functions>>,
    visibility: Option<Arc<ModuleVisibility>>,
}

impl FunctionView {
    pub(crate) fn get(&self, symbol: &SymbolId) -> Option<&Arc<FunctionSignature>> {
        self.values.as_ref()?.get(symbol).filter(|_| {
            self.visibility
                .as_ref()
                .is_none_or(|visibility| visibility.function(symbol))
        })
    }
    pub(crate) fn contains_key(&self, symbol: &SymbolId) -> bool {
        self.get(symbol).is_some()
    }
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&SymbolId, &Arc<FunctionSignature>)> {
        match (&self.values, &self.visibility) {
            (None, _) => FunctionIter::Empty,
            (Some(values), None) => FunctionIter::All(values.iter()),
            (Some(values), Some(visibility)) => FunctionIter::Visible {
                values,
                own: visibility.functions.iter().peekable(),
                common: visibility.common_functions.iter().peekable(),
            },
        }
    }
    pub(crate) fn keys(&self) -> impl Iterator<Item = &SymbolId> {
        self.iter().map(|(symbol, _)| symbol)
    }
}

enum FunctionIter<'a> {
    Empty,
    All(btree_map::Iter<'a, SymbolId, Arc<FunctionSignature>>),
    Visible {
        values: &'a Functions,
        own: Peekable<btree_set::Iter<'a, SymbolId>>,
        common: Peekable<btree_set::Iter<'a, SymbolId>>,
    },
}

impl<'a> Iterator for FunctionIter<'a> {
    type Item = (&'a SymbolId, &'a Arc<FunctionSignature>);
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Empty => None,
            Self::All(values) => values.next(),
            Self::Visible {
                values,
                own,
                common,
            } => loop {
                let next = match (own.peek(), common.peek()) {
                    (Some(left), Some(right)) => **left.min(right),
                    (Some(next), None) | (None, Some(next)) => **next,
                    (None, None) => return None,
                };
                if own.peek().is_some_and(|symbol| **symbol == next) {
                    own.next();
                }
                if common.peek().is_some_and(|symbol| **symbol == next) {
                    common.next();
                }
                if let Some(value) = values.get_key_value(&next) {
                    return Some(value);
                }
            },
        }
    }
}

impl Index<&SymbolId> for FunctionView {
    type Output = Arc<FunctionSignature>;
    fn index(&self, symbol: &SymbolId) -> &Self::Output {
        self.get(symbol)
            .expect("resolved external function is visible")
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct CallSpecView {
    values: Option<Arc<CallSpecs>>,
    visibility: Option<Arc<ModuleVisibility>>,
}

impl CallSpecView {
    pub(crate) fn get(
        &self,
        symbol: &SymbolId,
    ) -> Option<&Arc<crate::call_binding::FunctionCallSpec>> {
        self.values.as_ref()?.get(symbol).filter(|_| {
            self.visibility
                .as_ref()
                .is_none_or(|visibility| visibility.function(symbol))
        })
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct GlobalView {
    values: Option<Arc<Globals>>,
    unqualified: Option<Arc<Names>>,
    visibility: Option<Arc<ModuleVisibility>>,
}

impl GlobalView {
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&Arc<str>, &Arc<(ScriptType, bool)>)> {
        match (self.values.as_deref(), self.visibility.as_deref()) {
            (None, _) => GlobalIter::Empty,
            (Some(values), None) => GlobalIter::All(values.iter()),
            (Some(values), Some(visibility)) => GlobalIter::Visible {
                values,
                unqualified: self
                    .unqualified
                    .as_ref()
                    .expect("global visibility index")
                    .iter()
                    .peekable(),
                exports: visibility.exports.iter().peekable(),
                visible: visibility.visible.iter().peekable(),
            },
        }
    }
}

enum GlobalIter<'a> {
    Empty,
    All(btree_map::Iter<'a, Arc<str>, Arc<(ScriptType, bool)>>),
    Visible {
        values: &'a Globals,
        unqualified: Peekable<btree_set::Iter<'a, Arc<str>>>,
        exports: Peekable<btree_set::Iter<'a, Arc<str>>>,
        visible: Peekable<btree_set::Iter<'a, Arc<str>>>,
    },
}

impl<'a> Iterator for GlobalIter<'a> {
    type Item = (&'a Arc<str>, &'a Arc<(ScriptType, bool)>);
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Empty => None,
            Self::All(values) => values.next(),
            Self::Visible {
                values,
                unqualified,
                exports,
                visible,
            } => loop {
                let next = [
                    unqualified.peek().copied(),
                    exports.peek().copied(),
                    visible.peek().copied(),
                ]
                .into_iter()
                .flatten()
                .min()?;
                if unqualified
                    .peek()
                    .is_some_and(|name| (*name).as_ref() == next.as_ref())
                {
                    unqualified.next();
                }
                if exports
                    .peek()
                    .is_some_and(|name| (*name).as_ref() == next.as_ref())
                {
                    exports.next();
                }
                if visible
                    .peek()
                    .is_some_and(|name| (*name).as_ref() == next.as_ref())
                {
                    visible.next();
                }
                if let Some(value) = values.get_key_value(next.as_ref()) {
                    return Some(value);
                }
            },
        }
    }
}

pub(super) fn map_bytes<K, V>(entries: usize) -> Result<usize, CompileError> {
    if entries == 0 {
        return Ok(0);
    }
    entries
        .checked_mul(4)
        .map(|slots| slots.max(11))
        .and_then(|slots| {
            size_of::<(K, V)>()
                .checked_add(2 * size_of::<usize>())
                .and_then(|size| slots.checked_mul(size))
        })
        .ok_or_else(byte_error)
}

pub(super) fn map_growth<K, V>(entries: usize) -> Result<usize, CompileError> {
    let next = entries.checked_add(1).ok_or_else(byte_error)?;
    Ok(map_bytes::<K, V>(next)? - map_bytes::<K, V>(entries)?)
}

fn byte_error() -> CompileError {
    CompileError {
        message: "project metadata byte budget exceeded".into(),
        span: None,
    }
}

impl ProjectInterface {
    pub(crate) fn function_view(&self) -> FunctionView {
        FunctionView {
            values: Some(self.functions.clone()),
            visibility: self.visibility.clone(),
        }
    }
    pub(crate) fn call_spec_view(&self) -> CallSpecView {
        CallSpecView {
            values: Some(self.call_specs.clone()),
            visibility: self.visibility.clone(),
        }
    }
    pub(crate) fn global_view(&self) -> GlobalView {
        GlobalView {
            values: Some(self.globals.clone()),
            unqualified: Some(self.unqualified_globals.clone()),
            visibility: self.visibility.clone(),
        }
    }
    pub(crate) fn insert_global(
        &mut self,
        name: Arc<str>,
        value: Arc<(ScriptType, bool)>,
        budget: &mut Budget,
    ) -> Result<Option<Arc<(ScriptType, bool)>>, CompileError> {
        if !name
            .match_indices('.')
            .any(|(dot, _)| self.namespaces.contains_key(&name[..dot]))
            && !self.unqualified_globals.contains(name.as_ref())
        {
            budget.charge(
                1,
                map_growth::<Arc<str>, ()>(self.unqualified_globals.len())?,
            )?;
            Arc::make_mut(&mut self.unqualified_globals).insert(name.clone());
        }
        Ok(Arc::make_mut(&mut self.globals).insert(name, value))
    }

    pub(super) fn for_module(
        &self,
        module: usize,
        dependencies: &[usize],
        index: &FunctionIndex,
        exports: Names,
        visible: Names,
        budget: &mut Budget,
    ) -> Result<(Self, usize), CompileError> {
        let mut bytes = (2 * size_of::<usize>() + size_of::<ModuleVisibility>())
            .checked_add(2 * (2 * size_of::<usize>() + size_of::<Names>()))
            .ok_or_else(byte_error)?;
        budget.charge(1, bytes)?;
        let mut functions = BTreeSet::new();
        for owner in std::iter::once(module).chain(
            dependencies
                .iter()
                .copied()
                .filter(|owner| *owner != module),
        ) {
            budget.charge(1, 0)?;
            if let Some(symbols) = index.groups.get(&owner) {
                for &symbol in symbols.iter() {
                    if functions.contains(&symbol) {
                        continue;
                    }
                    let growth = map_growth::<SymbolId, ()>(functions.len())?;
                    budget.charge(1, growth)?;
                    bytes = bytes.checked_add(growth).ok_or_else(byte_error)?;
                    functions.insert(symbol);
                }
            }
        }
        let mut scoped = self.clone();
        scoped.visibility = Some(Arc::new(ModuleVisibility {
            functions,
            common_functions: index.common.clone(),
            exports: Arc::new(exports),
            visible: Arc::new(visible),
        }));
        Ok((scoped, bytes))
    }
    pub(super) fn own_exports(&self) -> &Names {
        &self.visibility.as_ref().expect("module visibility").exports
    }
}
