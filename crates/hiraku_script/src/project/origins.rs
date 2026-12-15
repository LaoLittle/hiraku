use super::{Budget, CompileError, ResolvedSource, visibility};
use crate::{BuiltinManifest, Program, Stmt, contract::TypeOriginLookup};
use std::{collections::BTreeMap, mem::size_of, sync::Arc};

/// Borrowed declaration provenance with module-local names shadowing the shared base.
#[derive(Clone, Debug)]
pub struct TypeOrigins {
    base: Arc<BTreeMap<String, String>>,
    own: BTreeMap<String, String>,
}

impl TypeOrigins {
    pub fn get(&self, name: &str) -> Option<&String> {
        self.own.get(name).or_else(|| self.base.get(name))
    }

    pub(super) fn for_module(
        base: Arc<BTreeMap<String, String>>,
        source: &ResolvedSource<'_>,
        program: &Program,
        budget: &mut Budget,
    ) -> Result<Self, CompileError> {
        let mut own = BTreeMap::new();
        let origin = source.namespace.as_ref().unwrap_or(&source.path);
        for statement in &program.statements {
            budget.charge(1, 0)?;
            if let Some(name) = declared_name(statement) {
                if base.get(name).is_none_or(|shared| shared != origin) {
                    insert(&mut own, name, origin, budget)?;
                }
            }
        }
        Ok(Self { base, own })
    }
}

impl TypeOriginLookup for TypeOrigins {
    fn origin(&self, name: &str) -> Option<&str> {
        self.get(name).map(String::as_str)
    }
}

pub(super) fn shared_base(
    mut owners: BTreeMap<String, String>,
    sources: &[ResolvedSource<'_>],
    programs: &[Program],
    natives: &BuiltinManifest,
    budget: &mut Budget,
) -> Result<Arc<BTreeMap<String, String>>, CompileError> {
    for (source, program) in sources.iter().zip(programs) {
        if let Some(namespace) = &source.namespace {
            for statement in &program.statements {
                budget.charge(1, 0)?;
                if let Some(name) = declared_name(statement) {
                    insert(&mut owners, name, namespace, budget)?;
                }
            }
        }
    }
    for (name, origin) in natives.foreign_origins() {
        insert(&mut owners, name, &origin.module, budget)?;
    }
    budget.charge(
        1,
        2 * size_of::<usize>() + size_of::<BTreeMap<String, String>>(),
    )?;
    Ok(Arc::new(owners))
}

fn declared_name(statement: &Stmt) -> Option<&str> {
    match statement {
        Stmt::Struct { name, .. } | Stmt::Enum { name, .. } | Stmt::TypeAlias { name, .. } => {
            Some(name)
        }
        _ => None,
    }
}

fn insert(
    values: &mut BTreeMap<String, String>,
    name: &str,
    origin: &str,
    budget: &mut Budget,
) -> Result<(), CompileError> {
    if let Some(previous) = values.get_mut(name) {
        budget.charge(1, 0)?;
        if previous != origin {
            budget.charge(1, origin.len())?;
            let released = previous.len();
            *previous = origin.to_owned();
            budget.release_bytes(released);
        }
    } else {
        let bytes = visibility::map_growth::<String, String>(values.len())?
            .checked_add(name.len())
            .and_then(|bytes| bytes.checked_add(origin.len()))
            .ok_or_else(|| CompileError {
                message: "project metadata byte budget exceeded".into(),
                span: None,
            })?;
        budget.charge(1, bytes)?;
        values.insert(name.to_owned(), origin.to_owned());
    }
    Ok(())
}
