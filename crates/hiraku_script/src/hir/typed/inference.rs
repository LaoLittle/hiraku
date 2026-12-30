//! Declaration-granularity inference. Provisional HIR lives only in this private
//! arena; the caller arena receives exactly one final lowering.
use super::*;
use std::collections::VecDeque;

impl<'hir, 'manifest> Lowerer<'hir, 'manifest> {
    pub(super) fn enter_lowering(&mut self, span: Span) -> bool {
        if !self.charge_work(span) {
            return false;
        }
        if self.lower_depth >= crate::limits::MAX_SYNTAX_DEPTH {
            self.error("compiler lowering nesting budget exceeded", span);
            return false;
        }
        self.lower_depth += 1;
        true
    }

    /// No provisional arena reference survives a unit: only declarations,
    /// constraints, IDs and owned types cross this lifetime boundary.
    fn with_arena<'next>(self, arena: &'next HirArena) -> Lowerer<'next, 'manifest> {
        debug_assert!(self.lowered_functions.is_empty());
        Lowerer {
            arena,
            manifest: self.manifest,
            native_enum_schemas: self.native_enum_schemas,
            symbols: self.symbols,
            types: self.types,
            locals: self.locals,
            globals: self.globals,
            functions: self.functions,
            external_functions: self.external_functions,
            external_call_specs: self.external_call_specs,
            external_receiver_functions: self.external_receiver_functions,
            external_statics: self.external_statics,
            external_types: self.external_types,
            external_nominal_origins: self.external_nominal_origins,
            source_origin: self.source_origin,
            external_globals: self.external_globals,
            warnings: self.warnings,
            external_must_use: self.external_must_use,
            external_statement_hooks: self.external_statement_hooks,
            external_type_parameters: self.external_type_parameters,
            lowered_functions: Vec::new(),
            scopes: self.scopes,
            global_names: self.global_names,
            function_names: self.function_names,
            methods: self.methods,
            protocol_methods: self.protocol_methods,
            external_methods: self.external_methods,
            external_protocol_methods: self.external_protocol_methods,
            ambiguous_external_methods: self.ambiguous_external_methods,
            protocol_associated_types: self.protocol_associated_types,
            witness_locals: self.witness_locals,
            context_scope: self.context_scope,
            current_auto_bounds: self.current_auto_bounds,
            direct_callee: self.direct_callee,
            static_methods: self.static_methods,
            aliases: self.aliases,
            enums: self.enums,
            invalid_type_declarations: self.invalid_type_declarations,
            struct_constructions: self.struct_constructions,
            struct_constructions_by_name: self.struct_constructions_by_name,
            type_parameters: self.type_parameters,
            type_expansions: self.type_expansions,
            type_indirection_depth: self.type_indirection_depth,
            current_function: self.current_function,
            return_context: self.return_context,
            loop_depth: self.loop_depth,
            implicit_receiver: self.implicit_receiver,
            refinements: self.refinements,
            closure_depth: self.closure_depth,
            closure_mutated_locals: self.closure_mutated_locals,
            entry_closure_mutated_names: self.entry_closure_mutated_names,
            function_closure_mutated_names: self.function_closure_mutated_names,
            errors: self.errors,
            numeric_hints: self.numeric_hints,
            inferred_numeric: self.inferred_numeric,
            immutable_any_types: self.immutable_any_types,
            numeric_dependencies: self.numeric_dependencies,
            float_requirements: self.float_requirements,
            inferred_globals: self.inferred_globals,
            inferred_functions: self.inferred_functions,
            type_work: self.type_work,
            type_depth: self.type_depth,
            inference_entry: self.inference_entry,
            lower_depth: self.lower_depth,
            entry_bindings: self.entry_bindings,
            entry_slots: self.entry_slots,
            require_text_ids: self.require_text_ids,
            texts: self.texts,
            text_specs: self.text_specs,
            text_ids: self.text_ids,
        }
    }

    pub(super) fn solve_inference(&mut self, source: &Program) -> Result<(), Vec<LoweringError>> {
        let scratch = HirArena::new();
        let mut analysis =
            Lowerer::new(&scratch, source, self.manifest, Some(self.symbols.clone()));
        analysis.external_functions = self.external_functions.clone();
        analysis.external_call_specs = self.external_call_specs.clone();
        analysis.external_receiver_functions = self.external_receiver_functions.clone();
        analysis.external_statics = self.external_statics.clone();
        analysis.external_types = self.external_types.clone();
        analysis.external_nominal_origins = self.external_nominal_origins.clone();
        analysis.external_globals = self.external_globals.clone();
        analysis.external_statement_hooks = self.external_statement_hooks.clone();
        analysis.external_type_parameters = self.external_type_parameters.clone();
        analysis.protocol_associated_types = self.protocol_associated_types.clone();
        analysis.declare_types(source);
        analysis.declare_globals(source);
        analysis.declare_functions(source);
        analysis.declare_external_methods();
        analysis.prepare_entry_closure_mutations(source);
        if !analysis.errors.is_empty() {
            return Err(analysis.errors);
        }

        let mut units = source
            .statements
            .iter()
            .enumerate()
            .filter(|(_, s)| matches!(s, Stmt::Function { .. }))
            .collect::<Vec<_>>();
        let function_count = units.len();
        units.extend(source.statements.iter().enumerate().filter(|(_, s)| {
            !matches!(
                s,
                Stmt::Enum { .. }
                    | Stmt::TypeAlias { .. }
                    | Stmt::Struct { .. }
                    | Stmt::Function { .. }
            )
        }));
        // Entry bindings have stable provisional IDs. Prefix lookup preserves
        // lexical order without copying every preceding scope for each unit.
        for &(position, statement) in &units[function_count..] {
            match statement {
                Stmt::Let {
                    name,
                    mutable,
                    span,
                    ..
                } => {
                    let local = analysis.declare_local(name, ScriptType::Any, *mutable, *span);
                    let symbol = analysis.symbol(name);
                    analysis.entry_slots.insert(span.start, local);
                    analysis
                        .entry_bindings
                        .entry(symbol)
                        .or_default()
                        .push((position, local));
                }
                Stmt::LetTuple {
                    mutable, pattern, ..
                } => {
                    pattern.for_each_binding(|name, pat_mut, pat_span| {
                        let local = analysis.declare_local(
                            name,
                            ScriptType::Any,
                            *mutable || pat_mut,
                            pat_span,
                        );
                        let symbol = analysis.symbol(name);
                        analysis.entry_slots.insert(pat_span.start, local);
                        analysis
                            .entry_bindings
                            .entry(symbol)
                            .or_default()
                            .push((position, local));
                    });
                }
                _ => {}
            }
        }
        let entry_local_count = analysis.locals.len();
        // One unit per function or entry statement; only its consumers are
        // re-enqueued when a constraint changes.
        let mut dependents = BTreeMap::<crate::symbol::SymbolName, BTreeSet<usize>>::new();
        for (unit, &(_, statement)) in units.iter().enumerate() {
            let mut names = SymbolInterner::new();
            super::super::intern_statement(statement, &mut names);
            for name in names.manifest().symbols() {
                dependents
                    .entry(crate::symbol::SymbolName(name.clone()))
                    .or_default()
                    .insert(unit);
            }
        }
        let mut pending = (0..units.len()).collect::<VecDeque<_>>();
        let mut queued = vec![true; units.len()];
        let mut binding_owners = BTreeMap::new();
        let mut numeric_edges = BTreeMap::<usize, BTreeSet<usize>>::new();
        let mut state = analysis;
        while let Some(unit) = pending.pop_front() {
            let unit_arena = HirArena::new();
            let mut analysis = state.with_arena(&unit_arena);
            queued[unit] = false;
            analysis.errors.clear();
            analysis.locals.truncate(entry_local_count);
            analysis.lowered_functions.clear();
            analysis.scopes.clear();
            analysis.scopes.push(BTreeMap::new());
            analysis
                .inferred_numeric
                .retain(|id| (id.0 as usize) < entry_local_count);
            analysis
                .immutable_any_types
                .retain(|id, _| (id.0 as usize) < entry_local_count);
            analysis.numeric_dependencies.clear();
            analysis.float_requirements.clear();
            analysis.refinements.clear();
            analysis.closure_depth = 0;
            analysis.closure_mutated_locals.clear();
            analysis.function_closure_mutated_names.clear();
            analysis.return_context.clear();
            let mut changed = Vec::new();
            let (position, statement) = units[unit];
            if unit >= function_count {
                analysis.current_function = None;
                analysis.inference_entry = Some(position);
                let previous_global = if let Stmt::Global {
                    name,
                    type_annotation: None,
                    value: Some(_),
                    ..
                } = statement
                {
                    let symbol = analysis.symbol(name);
                    analysis.global_names.get(&symbol).copied().map(|id| {
                        // Declaration-only slots may be inferred by a lazy
                        // getter. Only an initializer can recompute their type;
                        // resetting a bare declaration makes getter and slot
                        // units alternate between the inferred type and Any.
                        let previous = analysis.globals[id.0 as usize].ty;
                        analysis.globals[id.0 as usize].ty = analysis.any_type();
                        (id, previous)
                    })
                } else {
                    None
                };
                let mut previous_locals = Vec::new();
                match statement {
                    Stmt::Let { span, .. } => {
                        if let Some(id) = analysis.entry_slots.get(&span.start).copied() {
                            analysis.immutable_any_types.remove(&id);
                            previous_locals.push((id, analysis.locals[id.0 as usize].ty));
                        }
                    }
                    Stmt::LetTuple { pattern, .. } => {
                        pattern.for_each_binding(|_, _, pat_span| {
                            if let Some(id) = analysis.entry_slots.get(&pat_span.start).copied() {
                                analysis.immutable_any_types.remove(&id);
                                previous_locals.push((id, analysis.locals[id.0 as usize].ty));
                            }
                        });
                    }
                    _ => {}
                }
                analysis.lower_statement_for_inference(statement);
                if let Some((id, previous)) = previous_global {
                    let global = &analysis.globals[id.0 as usize];
                    if global.ty != previous {
                        changed.push(analysis.symbols.resolve(global.name).unwrap().to_owned());
                    }
                }
                for (id, previous) in previous_locals {
                    let local = &analysis.locals[id.0 as usize];
                    if local.ty != previous {
                        changed.push(analysis.symbols.resolve(local.name).unwrap().to_owned());
                    }
                }
            } else {
                analysis.inference_entry = Some(position);
                let Stmt::Function { name, .. } = statement else {
                    unreachable!()
                };
                let symbol = analysis.symbol(name);
                let id = analysis.function_names[&symbol];
                let previous = analysis.functions[id.0 as usize].result.clone();
                analysis.lower_function(statement);
                let result = &analysis.functions[id.0 as usize].result;
                check_type(result, &mut analysis.type_work, statement_span(statement))?;
                if result != &previous {
                    changed.push(name.clone());
                }
            }
            if analysis.type_work >= crate::limits::MAX_TYPE_WORK {
                return Err(vec![work_error(Span { start: 0, end: 0 })]);
            }
            // Provisional diagnostics are intentionally discarded: the final
            // single lowering reports them against converged constraints.
            let mut hints = analysis
                .float_requirements
                .iter()
                .copied()
                .collect::<Vec<_>>();
            for (&binding, dependencies) in &analysis.numeric_dependencies {
                binding_owners.insert(binding, unit);
                numeric_edges
                    .entry(binding)
                    .or_default()
                    .extend(dependencies);
                if analysis.numeric_hints.contains(&binding) {
                    hints.extend(dependencies);
                }
            }
            while let Some(binding) = hints.pop() {
                if !analysis.numeric_hints.insert(binding) {
                    continue;
                }
                if let Some(&owner) = binding_owners.get(&binding) {
                    enqueue(owner, &mut queued, &mut pending);
                }
                if let Some(dependencies) = numeric_edges.get(&binding) {
                    hints.extend(dependencies);
                }
            }
            for name in changed {
                // Member syntax records the member spelling; generated methods
                // retain their qualified declaration spelling.
                for key in std::iter::once(name.as_str())
                    .chain(name.rsplit_once("::").map(|(_, member)| member))
                {
                    if let Some(units) = dependents.get(key) {
                        for &consumer in units {
                            enqueue(consumer, &mut queued, &mut pending);
                        }
                    }
                }
            }
            state = analysis.with_arena(&scratch);
        }
        let mut analysis = state;
        for statement in &source.statements {
            if let Stmt::Global {
                name,
                type_annotation: None,
                ..
            } = statement
            {
                let symbol = analysis.symbol(name);
                if let Some(id) = analysis.global_names.get(&symbol) {
                    let ty = analysis
                        .types
                        .get(analysis.globals[id.0 as usize].ty)
                        .unwrap();
                    if *ty != ScriptType::Any && !is_untyped_none(ty) {
                        self.inferred_globals.insert(name.clone(), ty.clone());
                    }
                }
            }
        }
        for function in &analysis.functions {
            self.inferred_functions.insert(
                analysis.symbols.resolve(function.name).unwrap().to_owned(),
                function.result.clone(),
            );
        }
        self.numeric_hints = analysis.numeric_hints;
        self.symbols = analysis.symbols;
        self.type_work = analysis.type_work;
        Ok(())
    }

    pub(super) fn declare_external_methods(&mut self) {
        let receiver_functions = self.external_receiver_functions.clone();
        for &name in receiver_functions.iter() {
            if self.function_names.contains_key(&name) {
                continue;
            }
            let Some(signature) = self.external_functions.get(&name) else {
                continue;
            };
            let Some((_, member)) = self
                .symbols
                .resolve(name)
                .and_then(|name| name.split_once("::"))
            else {
                continue;
            };
            let member = member.to_owned();
            let Some(receiver) = signature.parameters.first() else {
                continue;
            };
            let owner = self.types.intern(receiver.clone());
            let raw_protocol_method = member
                .strip_prefix("protocol#")
                .and_then(|rest| rest.split_once('#'))
                .map(|(_, raw)| raw.to_owned());
            let member = self.symbol(&member);
            if self
                .external_methods
                .insert((owner, member), name)
                .is_some()
            {
                self.ambiguous_external_methods.insert((owner, member));
            }
            if let Some(raw_method) = raw_protocol_method {
                let raw_sym = self.symbol(&raw_method);
                let list = self
                    .external_protocol_methods
                    .entry((owner, raw_sym))
                    .or_default();
                if !list.contains(&name) {
                    list.push(name);
                }
            }
        }
    }

    pub(super) fn charge_work(&mut self, span: Span) -> bool {
        if self.type_work >= crate::limits::MAX_TYPE_WORK {
            if self
                .errors
                .last()
                .is_none_or(|e| e.message != "compiler type/inference work budget exceeded")
            {
                self.errors.push(work_error(span));
            }
            false
        } else {
            self.type_work += 1;
            true
        }
    }

    pub(super) fn substituted_type(
        &mut self,
        ty: &ScriptType,
        substitutions: &BTreeMap<SymbolId, ScriptType>,
        span: Span,
    ) -> ScriptType {
        if let Err(errors) = check_type_with(ty, Some(substitutions), &mut self.type_work, span) {
            self.errors.extend(errors);
            return ScriptType::Never;
        }
        substitute_admitted_type(ty, substitutions)
    }
}

fn enqueue(unit: usize, queued: &mut [bool], pending: &mut VecDeque<usize>) {
    if !queued[unit] {
        queued[unit] = true;
        pending.push_back(unit);
    }
}
fn statement_span(statement: &Stmt) -> Span {
    crate::cst::statement_span(statement)
}
fn work_error(span: Span) -> LoweringError {
    LoweringError {
        message: "compiler type/inference work budget exceeded".into(),
        span,
    }
}

pub(super) fn check_type(
    ty: &ScriptType,
    work: &mut usize,
    span: Span,
) -> Result<(), Vec<LoweringError>> {
    check_type_with(ty, None, work, span).map(|_| ())
}

pub(super) fn check_type_with<'a>(
    ty: &'a ScriptType,
    substitutions: Option<&'a BTreeMap<SymbolId, ScriptType>>,
    work: &mut usize,
    span: Span,
) -> Result<TypeAdmission, Vec<LoweringError>> {
    let mut pending = vec![(ty, 0usize, true)];
    let mut text_bytes = 0usize;
    let mut resident_bytes = 0usize;
    let initial_work = *work;
    let mut nodes = 0usize;
    while let Some((ty, depth, replace)) = pending.pop() {
        if depth > crate::limits::MAX_SYNTAX_DEPTH || *work >= crate::limits::MAX_TYPE_WORK {
            return Err(vec![work_error(span)]);
        }
        *work += 1;
        if replace
            && let ScriptType::TypeParameter(name) = ty
            && let Some(replacement) = substitutions.and_then(|types| types.get(name))
        {
            pending.push((replacement, depth, false));
            continue;
        }
        nodes += 1;
        let entries = match ty {
            ScriptType::Enum { variants, .. } => variants.len(),
            ScriptType::Struct { fields, .. }
            | ScriptType::Record(fields)
            | ScriptType::PartialRecord(fields) => fields.len(),
            _ => 0,
        };
        if entries
            > crate::limits::MAX_TYPE_WORK
                .saturating_sub(*work)
                .saturating_sub(pending.len())
        {
            return Err(vec![work_error(span)]);
        }
        let (children, bytes, overhead) = match ty {
            ScriptType::Callable {
                contexts,
                receiver,
                parameters,
                ..
            } => (
                contexts
                    .len()
                    .saturating_add(parameters.len())
                    .saturating_add(1)
                    .saturating_add(usize::from(receiver.is_some())),
                0,
                0,
            ),
            ScriptType::TupleOf(types) | ScriptType::Union(types) => (types.len(), 0, 0),
            ScriptType::Optional(_) | ScriptType::List(_) => (1, 0, 0),
            ScriptType::Enum {
                arguments,
                variants,
                ..
            } => (
                variants.values().fold(arguments.len(), |count, fields| {
                    count.saturating_add(fields.len())
                }),
                variants
                    .keys()
                    .fold(0usize, |bytes, key| bytes.saturating_add(key.len())),
                variants.len(),
            ),
            ScriptType::Struct {
                arguments, fields, ..
            } => (
                arguments.len().saturating_add(fields.len()),
                fields
                    .keys()
                    .fold(0usize, |bytes, key| bytes.saturating_add(key.len())),
                0,
            ),
            ScriptType::Record(fields) | ScriptType::PartialRecord(fields) => (
                fields.len(),
                fields
                    .keys()
                    .fold(0usize, |bytes, key| bytes.saturating_add(key.len())),
                0,
            ),
            ScriptType::Map(_, _) => (2, 0, 0),
            _ => (0, 0, 0),
        };
        nodes += overhead;
        text_bytes = text_bytes.saturating_add(bytes);
        let map_bytes = match ty {
            ScriptType::Enum { variants, .. } => {
                super::type_map_bytes::<Vec<ScriptType>>(variants.len())
            }
            ScriptType::Struct { fields, .. }
            | ScriptType::Record(fields)
            | ScriptType::PartialRecord(fields) => {
                super::type_map_bytes::<ScriptType>(fields.len())
            }
            _ => Some(0),
        }
        .ok_or_else(|| vec![work_error(span)])?;
        resident_bytes = resident_bytes
            .checked_add(std::mem::size_of::<ScriptType>())
            .and_then(|total| total.checked_add(bytes))
            .and_then(|total| total.checked_add(map_bytes))
            .ok_or_else(|| vec![work_error(span)])?;
        if resident_bytes > crate::limits::MAX_VALUE_BYTES {
            return Err(vec![work_error(span)]);
        }
        let cost = overhead.saturating_add(bytes);
        if text_bytes > crate::limits::MAX_SOURCE_BYTES
            || children.saturating_add(cost)
                > crate::limits::MAX_TYPE_WORK
                    .saturating_sub(*work)
                    .saturating_sub(pending.len())
        {
            return Err(vec![work_error(span)]);
        }
        let scheduled_bytes = pending
            .len()
            .checked_add(children)
            .and_then(|nodes| nodes.checked_mul(std::mem::size_of::<ScriptType>()))
            .and_then(|bytes| bytes.checked_add(resident_bytes));
        if scheduled_bytes.is_none_or(|bytes| bytes > crate::limits::MAX_VALUE_BYTES) {
            return Err(vec![work_error(span)]);
        }
        *work += cost;
        let next = depth + 1;
        match ty {
            ScriptType::Callable {
                contexts,
                receiver,
                parameters,
                result,
            } => {
                pending.extend(contexts.iter().map(|ty| (ty, next, replace)));
                if let Some(receiver) = receiver {
                    pending.push((receiver, next, replace));
                }
                pending.extend(parameters.iter().map(|ty| (ty, next, replace)));
                pending.push((result, next, replace));
            }
            ScriptType::TupleOf(types) | ScriptType::Union(types) => {
                pending.extend(types.iter().map(|ty| (ty, next, replace)))
            }
            ScriptType::Optional(ty) | ScriptType::List(ty) => {
                pending.push((ty, next, replace))
            }
            ScriptType::Enum {
                arguments,
                variants,
                ..
            } => {
                pending.extend(arguments.iter().map(|ty| (ty, next, replace)));
                for fields in variants.values() {
                    pending.extend(fields.iter().map(|ty| (ty, next, replace)));
                }
            }
            ScriptType::Struct {
                arguments, fields, ..
            } => {
                pending.extend(arguments.iter().map(|ty| (ty, next, replace)));
                pending.extend(fields.values().map(|ty| (ty, next, replace)));
            }
            ScriptType::Record(fields) | ScriptType::PartialRecord(fields) => {
                pending.extend(fields.values().map(|ty| (ty, next, replace)))
            }
            ScriptType::Map(key, value) => {
                pending.push((key, next, replace));
                pending.push((value, next, replace));
            }
            _ => {}
        }
    }
    Ok(TypeAdmission {
        work: *work - initial_work,
        bytes: resident_bytes,
        nodes,
    })
}
