//! Admission for newly owned project metadata, before cloning or allocating it.
use crate::{
    CompileError, FunctionSignature, ScriptType, Stmt, SymbolId, SymbolManifest, TypeExpr,
    TypeExprKind,
    ast::{EnumVariant, TypeField},
    limits::{MAX_TYPE_WORK, MAX_VALUE_BYTES},
};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    mem::size_of,
    sync::Arc,
};

const ARC_HEADER_BYTES: usize = 2 * size_of::<usize>();

#[derive(Clone)]
pub(crate) struct Budget {
    work: usize,
    bytes: usize,
    declarations: usize,
    functions: usize,
    globals: usize,
    symbol_count: usize,
    symbol_copy_work: Option<usize>,
    master_names_id: Option<usize>,
    master_names_bytes: usize,
    master_lookup_bytes: usize,
    retained_symbols: Option<Arc<HashMap<usize, SymbolManifest>>>,
    ahead_symbol_names: Option<Arc<HashSet<usize>>>,
}

impl Budget {
    pub(crate) fn new() -> Self {
        Self {
            work: 0,
            bytes: 0,
            declarations: 0,
            functions: 0,
            globals: 0,
            symbol_count: 0,
            symbol_copy_work: None,
            master_names_id: None,
            master_names_bytes: 0,
            master_lookup_bytes: 0,
            retained_symbols: None,
            ahead_symbol_names: None,
        }
    }

    /// Charge logical operations and resident bytes independently. Failed
    /// admissions leave the budget intact, including its manifest watermark.
    pub(crate) fn charge(&mut self, work: usize, bytes: usize) -> Result<(), CompileError> {
        let work = self
            .work
            .checked_add(work)
            .filter(|&work| work <= MAX_TYPE_WORK)
            .ok_or_else(work_error)?;
        let bytes = self
            .bytes
            .checked_add(bytes)
            .filter(|&bytes| bytes <= MAX_VALUE_BYTES)
            .ok_or_else(bytes_error)?;
        self.work = work;
        self.bytes = bytes;
        Ok(())
    }

    /// Release a dropped scoped view's reservation. Permanent shared payloads
    /// are never released here, and operations remain charged for the project.
    pub(crate) fn release_bytes(&mut self, bytes: usize) {
        self.bytes = self
            .bytes
            .checked_sub(bytes)
            .expect("released project metadata bytes exceed admitted storage");
    }

    /// Admit one shared declaration and its owning map entry. Source syntax
    /// was already admitted; this walk measures only the raw declaration being
    /// copied, never its expanded types or any function bodies.
    pub(crate) fn declaration(&mut self, declaration: &Stmt) -> Result<(), CompileError> {
        let (name, parameters) = match declaration {
            Stmt::Struct {
                name,
                type_parameters,
                ..
            }
            | Stmt::Enum {
                name,
                type_parameters,
                ..
            }
            | Stmt::TypeAlias {
                name,
                type_parameters,
                ..
            } => (name, type_parameters),
            _ => {
                return Err(CompileError {
                    message: "unexpected project metadata declaration kind".into(),
                    span: None,
                });
            }
        };
        let mut admitted = self.clone();
        admitted.charge(
            1usize.saturating_add(parameters.len()),
            arc_bytes::<Stmt>()
                .saturating_add(map_growth::<String, Arc<Stmt>>(self.declarations)?)
                .saturating_add(name.len().saturating_mul(2))
                .saturating_add(slice_bytes::<String>(parameters.len())),
        )?;
        if let Stmt::Struct { attributes, .. } | Stmt::Enum { attributes, .. } = declaration {
            admitted.admit_attributes(attributes)?;
        }
        for parameter in parameters {
            admitted.charge(0, parameter.len())?;
        }

        // Child storage and work are admitted before extending the borrowed
        // stack. Inline TypeExprs are already included in their owning Stmt,
        // TypeField, or vector element; only boxes/vectors add storage here.
        let mut pending: Vec<&TypeExpr> = Vec::new();
        match declaration {
            Stmt::Struct { ty, .. } | Stmt::TypeAlias { ty, .. } => {
                admitted.charge(1, 0)?;
                pending.push(ty);
            }
            Stmt::Enum { variants, .. } => {
                admitted.charge(variants.len(), slice_bytes::<EnumVariant>(variants.len()))?;
                for variant in variants {
                    admitted.admit_attributes(&variant.attributes)?;
                    admitted.charge(
                        variant.fields.len(),
                        variant
                            .name
                            .len()
                            .saturating_add(slice_bytes::<TypeExpr>(variant.fields.len())),
                    )?;
                    pending.extend(&variant.fields);
                }
            }
            _ => unreachable!("declaration kind was checked before admission"),
        }
        while let Some(ty) = pending.pop() {
            match &ty.kind {
                TypeExprKind::Unit => {}
                TypeExprKind::Named(name) => admitted.charge(0, name.len())?,
                TypeExprKind::Tuple(types) | TypeExprKind::Union(types) => {
                    admitted.charge(types.len(), slice_bytes::<TypeExpr>(types.len()))?;
                    pending.extend(types);
                }
                TypeExprKind::Function {
                    contexts,
                    receiver,
                    parameters,
                    result,
                } => {
                    let children = contexts
                        .len()
                        .saturating_add(parameters.len())
                        .saturating_add(1)
                        .saturating_add(usize::from(receiver.is_some()));
                    admitted.charge(children, slice_bytes::<TypeExpr>(children))?;
                    pending.extend(contexts);
                    if let Some(receiver) = receiver {
                        pending.push(receiver);
                    }
                    pending.extend(parameters);
                    pending.push(result);
                }
                TypeExprKind::Member { object, name } => {
                    admitted.charge(1, size_of::<TypeExpr>().saturating_add(name.len()))?;
                    pending.push(object);
                }
                TypeExprKind::Qualified { owner, protocol } => {
                    admitted.charge(2, slice_bytes::<TypeExpr>(2))?;
                    pending.push(owner);
                    pending.push(protocol);
                }
                TypeExprKind::Applied { name, arguments } => {
                    admitted.charge(
                        arguments.len(),
                        name.len()
                            .saturating_add(slice_bytes::<TypeExpr>(arguments.len())),
                    )?;
                    pending.extend(arguments);
                }
                TypeExprKind::Nullable(inner) | TypeExprKind::List(inner) => {
                    admitted.charge(1, size_of::<TypeExpr>())?;
                    pending.push(inner);
                }
                TypeExprKind::Record(fields) => {
                    admitted.charge(
                        fields.len().saturating_mul(2),
                        slice_bytes::<TypeField>(fields.len()),
                    )?;
                    for field in fields {
                        admitted.admit_attributes(&field.attributes)?;
                        admitted.charge(0, field.name.len())?;
                        if let Some(default) = &field.default {
                            admitted.admit_expr(default)?;
                        }
                    }
                    pending.extend(fields.iter().map(|field| &field.ty));
                }
            }
        }
        admitted.declarations += 1;
        *self = admitted;
        Ok(())
    }

    fn admit_attributes(
        &mut self,
        attributes: &[crate::ast::Attribute],
    ) -> Result<(), CompileError> {
        if attributes.is_empty() {
            return Ok(());
        }
        self.charge(
            attributes.len(),
            slice_bytes::<crate::ast::Attribute>(attributes.len()),
        )?;
        for attribute in attributes {
            self.charge(
                attribute.arguments.len(),
                attribute
                    .name
                    .len()
                    .saturating_add(slice_bytes::<crate::Argument>(attribute.arguments.len())),
            )?;
            for argument in &attribute.arguments {
                if let Some(label) = &argument.label {
                    self.charge(0, label.len())?;
                }
                self.admit_expr(&argument.value)?;
            }
        }
        Ok(())
    }

    fn admit_expr(&mut self, root: &crate::Expr) -> Result<(), CompileError> {
        let mut pending = vec![root];
        while let Some(expr) = pending.pop() {
            self.charge(1, 0)?;
            match &expr.kind {
                crate::ExprKind::Ident(text)
                | crate::ExprKind::Symbol(text)
                | crate::ExprKind::ModuleValue(text) => self.charge(0, text.len())?,
                crate::ExprKind::ModuleRef {
                    name: Some(text), ..
                } => self.charge(0, text.len())?,
                crate::ExprKind::String {
                    value,
                    env,
                    interpolations,
                } => {
                    self.charge(
                        interpolations.len().saturating_add(env.len()),
                        value
                            .len()
                            .saturating_add(slice_bytes::<crate::Expr>(interpolations.len()))
                            .saturating_add(slice_bytes::<crate::ast::EnvReference>(env.len())),
                    )?;
                    pending.extend(interpolations);
                    for r in env {
                        self.charge(0, r.path.len())?;
                        pending.push(&r.value);
                    }
                }
                crate::ExprKind::UnaryMinus(inner)
                | crate::ExprKind::Not(inner)
                | crate::ExprKind::NonNull(inner)
                | crate::ExprKind::TupleIndex { object: inner, .. } => {
                    self.charge(0, size_of::<crate::Expr>())?;
                    pending.push(inner);
                }
                crate::ExprKind::Member { object, name }
                | crate::ExprKind::SafeMember { object, name } => {
                    self.charge(0, size_of::<crate::Expr>().saturating_add(name.len()))?;
                    pending.push(object);
                }
                crate::ExprKind::Elvis {
                    value: left,
                    fallback: right,
                }
                | crate::ExprKind::Binary { left, right, .. } => {
                    self.charge(0, slice_bytes::<crate::Expr>(2))?;
                    pending.push(left);
                    pending.push(right);
                }
                crate::ExprKind::Tuple(items) | crate::ExprKind::List(items) => {
                    self.charge(items.len(), slice_bytes::<crate::Expr>(items.len()))?;
                    pending.extend(items);
                }
                crate::ExprKind::StructLiteral(fields) => {
                    self.charge(fields.len(), slice_bytes::<crate::MapField>(fields.len()))?;
                    for field in fields {
                        self.charge(0, field.name.len())?;
                        pending.push(&field.value);
                    }
                }
                crate::ExprKind::TypedStructLiteral { type_name, fields } => {
                    self.charge(
                        fields.len(),
                        type_name
                            .len()
                            .saturating_add(slice_bytes::<crate::MapField>(fields.len())),
                    )?;
                    for field in fields {
                        self.charge(0, field.name.len())?;
                        pending.push(&field.value);
                    }
                }
                crate::ExprKind::Call {
                    callee, arguments, ..
                } => {
                    self.charge(
                        arguments.len(),
                        size_of::<crate::Expr>()
                            .saturating_add(slice_bytes::<crate::Argument>(arguments.len())),
                    )?;
                    pending.push(callee);
                    for arg in arguments {
                        if let Some(label) = &arg.label {
                            self.charge(0, label.len())?;
                        }
                        pending.push(&arg.value);
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Admit the signature Arc and function-map entry, not the separately
    /// owned type-parameter metadata or any scoped view of this shared value.
    pub(crate) fn signature(&mut self, signature: &FunctionSignature) -> Result<(), CompileError> {
        let inline_types = 1
            + usize::from(signature.receiver.is_some())
            + usize::from(signature.variadic.is_some());
        self.signature_types(
            signature
                .receiver
                .iter()
                .chain(&signature.parameters)
                .chain(signature.variadic.iter())
                .chain(std::iter::once(&signature.result)),
            inline_types,
        )
    }

    pub(crate) fn metadata_type(
        &mut self,
        name: &str,
        ty: &ScriptType,
        entries: usize,
    ) -> Result<(), CompileError> {
        let mut admitted = self.clone();
        admitted.charge(
            1,
            map_growth::<String, ScriptType>(entries)?.saturating_add(name.len()),
        )?;
        admitted.script_type(ty, true)?;
        *self = admitted;
        Ok(())
    }

    pub(crate) fn metadata_function(
        &mut self,
        name: &str,
        signature: &FunctionSignature,
        entries: usize,
    ) -> Result<(), CompileError> {
        let mut admitted = self.clone();
        admitted.charge(
            1,
            map_growth::<String, FunctionSignature>(entries)?.saturating_add(name.len()),
        )?;
        for ty in signature
            .receiver
            .iter()
            .chain(signature.variadic.iter())
            .chain(std::iter::once(&signature.result))
        {
            admitted.script_type(ty, true)?;
        }
        for ty in &signature.parameters {
            admitted.script_type(ty, false)?;
        }
        *self = admitted;
        Ok(())
    }

    /// Admit borrowed inferred types before constructing the owning signature.
    /// `inline_types` counts the result and present receiver/variadic slots;
    /// fixed parameters instead occupy the signature's heap vector.
    pub(crate) fn signature_types<'a>(
        &mut self,
        types: impl IntoIterator<Item = &'a ScriptType>,
        inline_types: usize,
    ) -> Result<(), CompileError> {
        let mut admitted = self.clone();
        admitted.charge(
            1,
            arc_bytes::<FunctionSignature>()
                .saturating_sub(slice_bytes::<ScriptType>(inline_types))
                .saturating_add(map_growth::<SymbolId, Arc<FunctionSignature>>(
                    self.functions,
                )?),
        )?;
        for ty in types {
            admitted.script_type(ty, false)?;
        }
        admitted.functions += 1;
        *self = admitted;
        Ok(())
    }

    /// Admit the global Arc, its owning map entry, and its copied name.
    pub(crate) fn global(&mut self, name: &str, ty: &ScriptType) -> Result<(), CompileError> {
        let mut admitted = self.clone();
        admitted.charge(
            1,
            arc_bytes::<(ScriptType, bool)>()
                .saturating_sub(size_of::<ScriptType>())
                .saturating_add(map_growth::<Arc<str>, Arc<(ScriptType, bool)>>(
                    self.globals,
                )?)
                .saturating_add(arc_str_bytes(name.len())),
        )?;
        admitted.script_type(ty, false)?;
        admitted.globals += 1;
        *self = admitted;
        Ok(())
    }

    /// Admit only appended owning names and actual master storage generations.
    /// Prefixes are trusted; pointer/index copies have their own monotone work
    /// counter, rather than being multiplied by the number of source modules.
    pub(crate) fn symbols(&mut self, manifest: &SymbolManifest) -> Result<(), CompileError> {
        let symbols = manifest.symbols();
        if symbols.len() < self.symbol_count {
            return Err(CompileError {
                message: "project symbol manifest is not append-only".into(),
                span: None,
            });
        }
        let copy_work = manifest.copy_work();
        let copied = match self.symbol_copy_work {
            Some(previous) => copy_work
                .checked_sub(previous)
                .ok_or_else(|| CompileError {
                    message: "project symbol copy work counter is not monotone".into(),
                    span: None,
                })?,
            None => 0,
        };
        let names_id = manifest.names_storage_id();
        let names_bytes = manifest.names_storage_bytes();
        let lookup_bytes = manifest.lookup_storage_bytes();
        let mut admitted = self.clone();
        admitted.release_bytes(self.master_lookup_bytes);
        if self
            .master_names_id
            .is_some_and(|id| !self.retains_names(id))
        {
            admitted.release_bytes(self.master_names_bytes);
        }
        admitted.charge(
            copied,
            lookup_bytes.saturating_add(if self.retains_names(names_id) {
                0
            } else {
                names_bytes
            }),
        )?;
        admitted.master_symbol_names(manifest)?;
        admitted.symbol_count = symbols.len();
        admitted.symbol_copy_work = Some(copy_work);
        admitted.master_names_id = Some(names_id);
        admitted.master_names_bytes = names_bytes;
        admitted.master_lookup_bytes = lookup_bytes;
        *self = admitted;
        Ok(())
    }

    /// Retain an artifact's names root once, without retaining its lookup cache
    /// or advancing the master's append/copy watermarks.
    pub(crate) fn retain_symbols(&mut self, artifact: &SymbolManifest) -> Result<(), CompileError> {
        if artifact.lookup_storage_bytes() != 0 {
            return Err(CompileError {
                message: "retained project symbol manifest still has a lookup cache".into(),
                span: None,
            });
        }
        let names_id = artifact.names_storage_id();
        if self.retains_names(names_id) {
            return Ok(());
        }
        let mut admitted = self.clone();
        let registry_bytes = 4usize
            .saturating_mul(size_of::<(usize, SymbolManifest)>().saturating_add(size_of::<usize>()))
            .saturating_add(if self.retained_symbols.is_none() {
                arc_bytes::<HashMap<usize, SymbolManifest>>()
            } else {
                0
            });
        admitted.charge(
            1,
            registry_bytes.saturating_add(if self.master_names_id == Some(names_id) {
                0
            } else {
                artifact.names_storage_bytes()
            }),
        )?;
        let symbols = artifact.symbols();
        let suffix = &symbols[self.symbol_count.min(symbols.len())..];
        admitted.charge(suffix.len(), 0)?;
        let mut new_identities = Vec::new();
        for name in suffix {
            let identity = Arc::as_ptr(name) as usize;
            if !self.admitted_ahead_name(identity) {
                let registry_bytes = 4 * (size_of::<usize>() + size_of::<usize>());
                let root_bytes = if self.ahead_symbol_names.is_none() && new_identities.is_empty() {
                    arc_bytes::<HashSet<usize>>()
                } else {
                    0
                };
                admitted.charge(
                    0,
                    arc_bytes::<String>()
                        .saturating_add(name.capacity())
                        .saturating_add(registry_bytes)
                        .saturating_add(root_bytes),
                )?;
                new_identities.push(identity);
            }
        }
        *self = admitted;
        // Transactional snapshots share this registry in O(1); after committing
        // the charge, insert directly instead of cloning it with every payload.
        let retained = self
            .retained_symbols
            .get_or_insert_with(|| Arc::new(HashMap::new()));
        Arc::make_mut(retained).insert(names_id, artifact.clone());
        if !new_identities.is_empty() {
            let names = self
                .ahead_symbol_names
                .get_or_insert_with(|| Arc::new(HashSet::new()));
            Arc::make_mut(names).extend(new_identities);
        }
        Ok(())
    }

    fn retains_names(&self, names_id: usize) -> bool {
        self.retained_symbols
            .as_ref()
            .is_some_and(|retained| retained.contains_key(&names_id))
    }

    fn admitted_ahead_name(&self, identity: usize) -> bool {
        self.ahead_symbol_names
            .as_ref()
            .is_some_and(|names| names.contains(&identity))
    }

    fn master_symbol_names(&mut self, manifest: &SymbolManifest) -> Result<(), CompileError> {
        let suffix = &manifest.symbols()[self.symbol_count..];
        self.charge(suffix.len(), 0)?;
        for name in suffix {
            // Retained artifact roots keep cached ahead-of-master allocations
            // alive. Equal symbol IDs in independent body branches can still
            // own different strings, so only pointer identity permits reuse.
            if !self.admitted_ahead_name(Arc::as_ptr(name) as usize) {
                self.charge(0, arc_bytes::<String>().saturating_add(name.capacity()))?;
            }
        }
        Ok(())
    }

    fn script_type(&mut self, ty: &ScriptType, inline: bool) -> Result<(), CompileError> {
        let admission = crate::hir::admit_script_type(ty).map_err(|error| CompileError {
            message: error.to_string(),
            span: None,
        })?;
        self.charge(
            admission.nodes,
            admission
                .bytes
                .saturating_sub(if inline { size_of::<ScriptType>() } else { 0 }),
        )
    }
}

fn slice_bytes<T>(len: usize) -> usize {
    len.saturating_mul(size_of::<T>())
}

fn arc_bytes<T>() -> usize {
    size_of::<T>().saturating_add(ARC_HEADER_BYTES)
}

fn arc_str_bytes(len: usize) -> usize {
    let alignment = std::mem::align_of::<usize>();
    len.saturating_add(ARC_HEADER_BYTES)
        .saturating_add(alignment - 1)
        & !(alignment - 1)
}

/// Match type admission's conservative eleven-slot BTreeMap node model, but
/// charge only growth of the one owning map, not a new map per declaration.
fn map_growth<K, V>(entries: usize) -> Result<usize, CompileError> {
    fn bytes<K, V>(entries: usize) -> Option<usize> {
        if entries == 0 {
            return Some(0);
        }
        entries
            .checked_mul(4)?
            .max(11)
            .checked_mul(size_of::<(K, V)>().checked_add(2 * size_of::<usize>())?)?
            .checked_add(arc_bytes::<BTreeMap<K, V>>())
    }
    let next = entries.checked_add(1).ok_or_else(bytes_error)?;
    bytes::<K, V>(next)
        .and_then(|next| next.checked_sub(bytes::<K, V>(entries)?))
        .ok_or_else(bytes_error)
}

fn work_error() -> CompileError {
    CompileError {
        message: "project metadata work budget exceeded".into(),
        span: None,
    }
}

fn bytes_error() -> CompileError {
    CompileError {
        message: "project metadata byte budget exceeded".into(),
        span: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SymbolInterner, span::Span};

    #[test]
    fn limits_and_overflow_rejections_preserve_admission() {
        let mut budget = Budget::new();
        budget.charge(MAX_TYPE_WORK, MAX_VALUE_BYTES).unwrap();
        assert!(budget.charge(1, 0).is_err());
        assert!(budget.charge(0, 1).is_err());
        assert!(budget.charge(usize::MAX, usize::MAX).is_err());
        assert_eq!(budget.work, MAX_TYPE_WORK);
        assert_eq!(budget.bytes, MAX_VALUE_BYTES);
        budget.charge(0, 0).unwrap();
    }

    #[test]
    fn declaration_counts_syntax_not_utf8_bytes_and_rejects_other_statements() {
        let span = Span { start: 0, end: 0 };
        let declaration = Stmt::TypeAlias {
            exported: true,
            name: "Alias".repeat(128),
            type_parameters: vec!["T".into()],
            ty: TypeExpr {
                kind: TypeExprKind::Record(vec![TypeField {
                    attributes: Vec::new(),
                    name: "field".repeat(128),
                    ty: TypeExpr {
                        kind: TypeExprKind::Named("T".into()),
                        span,
                    },
                    default: None,
                    span,
                }]),
                span,
            },
            span,
        };
        let mut budget = Budget::new();
        budget.declaration(&declaration).unwrap();
        assert_eq!(budget.work, 5);
        assert!(budget.bytes > 3 * 5 * 128);
        let before = (budget.work, budget.bytes);
        assert!(
            budget
                .declaration(&Stmt::Return { value: None, span })
                .is_err()
        );
        assert_eq!((budget.work, budget.bytes), before);
    }

    #[test]
    fn scoped_view_storage_is_reusable_but_work_is_not() {
        let mut budget = Budget::new();
        budget.charge(1, 32).unwrap();
        for _ in 0..128 {
            budget.charge(1, MAX_VALUE_BYTES - 32).unwrap();
            assert!(budget.charge(0, 1).is_err());
            budget.release_bytes(MAX_VALUE_BYTES - 32);
            assert_eq!(budget.bytes, 32);
        }
        assert_eq!(budget.work, 129);
    }

    #[test]
    fn shared_manifest_reuse_and_retained_generations_are_admitted_once() {
        let mut interner = SymbolInterner::new();
        interner.intern("first".repeat(128));
        let first = interner.manifest();
        let mut budget = Budget::new();
        budget.symbols(&first).unwrap();
        let before = (budget.work, budget.bytes);
        for _ in 0..128 {
            budget.symbols(&first.clone()).unwrap();
        }
        assert_eq!((budget.work, budget.bytes), before);

        let mut artifact = first.clone();
        artifact.discard_lookup_cache();
        budget.retain_symbols(&artifact).unwrap();
        let retained = (budget.work, budget.bytes);
        budget.retain_symbols(&artifact.clone()).unwrap();
        assert_eq!((budget.work, budget.bytes), retained);

        let mut branch = SymbolInterner::from_manifest(first.clone()).unwrap();
        branch.intern("second");
        let mut branched_artifact = branch.manifest();
        branched_artifact.discard_lookup_cache();
        budget.retain_symbols(&branched_artifact).unwrap();
        let before_master = (budget.work, budget.bytes);

        interner.intern("second");
        let second = interner.manifest();
        assert!(!Arc::ptr_eq(
            &branched_artifact.symbols()[1],
            &second.symbols()[1]
        ));
        budget.symbols(&second).unwrap();
        assert_eq!(
            budget.work,
            before_master.0 + 1 + second.copy_work() - first.copy_work()
        );
        assert_eq!(
            budget.bytes,
            before_master.1 - first.lookup_storage_bytes()
                + second.names_storage_bytes()
                + second.lookup_storage_bytes()
                + arc_bytes::<String>()
                + "second".len(),
        );
        assert!(budget.retains_names(artifact.names_storage_id()));
        assert!(budget.symbols(&first).is_err());
    }

    #[test]
    fn signature_and_global_use_logical_type_nodes() {
        let ty = ScriptType::Record(BTreeMap::from([("field".repeat(128), ScriptType::Int)]));
        let admission = crate::hir::admit_script_type(&ty).unwrap();
        assert!(admission.work > admission.nodes);
        let signature = FunctionSignature {
            receiver: None,
            parameters: vec![ty.clone()],
            variadic: None,
            result: ScriptType::Unit,
            auto_bounds: Vec::new(),
        };
        let mut budget = Budget::new();
        budget.signature(&signature).unwrap();
        assert_eq!(budget.work, 2 + admission.nodes);
        let before = (budget.work, budget.bytes);
        budget.global(&"global".repeat(128), &ty).unwrap();
        assert_eq!(budget.work, before.0 + 1 + admission.nodes);
        assert!(budget.bytes >= before.1 + admission.bytes + 6 * 128);
    }
}
