use hiraku_script::{
    BuiltinManifest, CompileError, HirArena, HirArgument, HirBlock, HirExpr, HirExprKind as E,
    HirFunction, HirProgram, HirStmt, HirStmtKind as S, NativeEffect, ResolvedFunction, ScriptType, Span,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegionKind {
    Property,
    Conditional,
    Repeated,
}

/// Compilation-owned identity, independent of optional debug tables.
#[derive(Clone, Debug)]
pub struct RegionSite {
    pub id: u32,
    pub kind: RegionKind,
    pub span: Span,
}

#[derive(Clone, Debug, Default)]
pub struct CompositionPlan {
    pub native_calls: BTreeSet<String>,
    /// Includes initial property evaluation, but excludes deferred handler bodies.
    pub composition_native_calls: BTreeSet<String>,
    pub sites: Vec<RegionSite>,
    /// Conservative reads outside extracted property computations.
    pub structural_globals: BTreeSet<String>,
    /// Exact member paths read by structure; whole-object reads remain roots.
    pub structural_paths: BTreeSet<String>,
    /// All reads, including extracted properties and helper functions. Hosts
    /// can use this to schedule updates for time-dependent documents.
    pub read_globals: BTreeSet<String>,
}

/// Lifts host-declared property parameters into ordinary closures.
/// Accepts the legacy Union<T, Binding<T>> schema during host migration.
/// Generated code itself uses callable types, not Binding values.
#[derive(Default)]
pub struct UiCompiler {
    path: String,
    pub plans: BTreeMap<String, CompositionPlan>,
    pub(crate) declared_globals: BTreeMap<String, BTreeSet<String>>,
}

impl hiraku_script::hir::HirPass for UiCompiler {
    fn begin_module(&mut self, path: &str) {
        self.path = path.into();
    }
    fn run<'h>(
        &mut self,
        arena: &'h HirArena,
        program: &mut HirProgram<'h>,
        manifest: &BuiltinManifest,
    ) -> Result<(), Vec<CompileError>> {
        let mut pass = Lower {
            arena,
            program,
            manifest,
            plan: CompositionPlan::default(),
            declared_globals: BTreeSet::new(),
            property_depth: 0,
            handler_depth: 0,
        };
        pass.program.entry = pass.block(pass.program.entry);
        let functions = pass
            .program
            .functions
            .to_vec()
            .into_iter()
            .map(|function| HirFunction {
                body: pass.block(function.body),
                ..function
            })
            .collect::<Vec<_>>();
        pass.program.functions = arena.alloc_slice_copy(&functions);
        self.plans.insert(self.path.clone(), pass.plan);
        self.declared_globals.insert(self.path.clone(), pass.declared_globals);
        Ok(())
    }
}

struct Lower<'a, 'h> {
    arena: &'h HirArena,
    program: &'a mut HirProgram<'h>,
    manifest: &'a BuiltinManifest,
    plan: CompositionPlan,
    declared_globals: BTreeSet<String>,
    property_depth: usize,
    handler_depth: usize,
}

fn is_property(ty: &ScriptType) -> bool {
    matches!(ty, ScriptType::Union(types) if types.iter().any(|ty| matches!(ty, ScriptType::Binding(_))))
}

impl<'h> Lower<'_, 'h> {
    fn global_root(&self, expr: &HirExpr<'h>) -> Option<&str> {
        match expr.kind {
            E::Global(id) => self
                .program
                .symbols
                .resolve(self.program.globals[id.0 as usize].name),
            E::Member { object, .. } => self.global_root(object),
            _ => None,
        }
    }
    fn global_path(&self, expr: &HirExpr<'h>) -> Option<String> {
        match expr.kind {
            E::Global(id) => self
                .program
                .symbols
                .resolve(self.program.globals[id.0 as usize].name)
                .map(str::to_owned),
            E::Member { object, member, .. } => Some(format!(
                "{}.{}",
                self.global_path(object)?,
                self.program.symbols.resolve(member)?
            )),
            _ => None,
        }
    }
    fn site(&mut self, kind: RegionKind, span: Span) {
        self.plan.sites.push(RegionSite {
            id: self.plan.sites.len() as u32,
            kind,
            span,
        });
    }
    fn block(&mut self, block: &HirBlock<'h>) -> &'h HirBlock<'h> {
        let statements = block
            .statements
            .iter()
            .map(|stmt| self.statement(stmt))
            .collect::<Vec<_>>();
        self.arena.alloc(HirBlock {
            statements: self.arena.alloc_slice_copy(&statements),
            span: block.span,
        })
    }
    fn statement(&mut self, stmt: &HirStmt<'h>) -> &'h HirStmt<'h> {
        let kind = match stmt.kind {
            S::Expr(value) => S::Expr(self.expr(value)),
            S::Return(value) => S::Return(value.map(|v| self.expr(v))),
            S::Let {
                local,
                value,
                commit,
            } => S::Let {
                local,
                value: self.expr(value),
                commit: commit.map(|value| self.expr(value)),
            },
            S::Global {
                global,
                value,
                commit,
            } => {
                if let Some(name) = self
                    .program
                    .symbols
                    .resolve(self.program.globals[global.0 as usize].name)
                {
                    self.declared_globals.insert(name.to_owned());
                }
                S::Global {
                    global,
                    value: value.map(|v| self.expr(v)),
                    commit: commit.map(|value| self.expr(value)),
                }
            },
            S::Assign { target, value } => S::Assign {
                target,
                value: self.expr(value),
            },
            S::If {
                condition,
                then_block,
                else_block,
            } => {
                if self.property_depth == 0 {
                    self.site(RegionKind::Conditional, stmt.span);
                }
                S::If {
                    condition: self.expr(condition),
                    then_block: self.block(then_block),
                    else_block: else_block.map(|b| self.block(b)),
                }
            }
            S::While { condition, body } => {
                if self.property_depth == 0 {
                    self.site(RegionKind::Repeated, stmt.span);
                }
                S::While {
                    condition: self.expr(condition),
                    body: self.block(body),
                }
            }
        };
        self.arena.alloc(HirStmt {
            kind,
            span: stmt.span,
        })
    }
    fn expr(&mut self, expr: &HirExpr<'h>) -> &'h HirExpr<'h> {
        self.expr_with_callback(expr, false)
    }
    fn expr_with_callback(
        &mut self,
        expr: &HirExpr<'h>,
        deferred_callback: bool,
    ) -> &'h HirExpr<'h> {
        let explicit_property = matches!(
            self.program.types.get(expr.ty),
            Some(ScriptType::Binding(_))
        );
        let deferred_body =
            deferred_callback && matches!(expr.kind, E::Lambda { .. } | E::Block(_));
        if explicit_property || deferred_body {
            self.property_depth += 1;
        }
        if deferred_body {
            self.handler_depth += 1;
        }
        let kind = match expr.kind {
            E::Variant {
                type_name,
                variant,
                values,
            } => {
                let values = values.iter().map(|v| self.expr(v)).collect::<Vec<_>>();
                E::Variant {
                    type_name,
                    variant,
                    values: self.arena.alloc_slice_copy(&values),
                }
            }
            E::When {
                value,
                type_name,
                arms,
            } => {
                if self.property_depth == 0 {
                    self.site(RegionKind::Conditional, expr.span);
                }
                let value = self.expr(value);
                let arms = arms
                    .iter()
                    .map(|arm| hiraku_script::HirWhenArm {
                        variant: arm.variant,
                        bindings: arm.bindings,
                        body: self.block(arm.body),
                    })
                    .collect::<Vec<_>>();
                E::When {
                    value,
                    type_name,
                    arms: self.arena.alloc_slice_copy(&arms),
                }
            }
            E::Global(id) => {
                let name = self.program.globals[id.0 as usize].name;
                if let Some(name) = self.program.symbols.resolve(name) {
                    self.plan.read_globals.insert(name.into());
                }
                if self.property_depth == 0 {
                    let name = self.program.globals[id.0 as usize].name;
                    if let Some(name) = self.program.symbols.resolve(name) {
                        self.plan.structural_globals.insert(name.into());
                        self.plan.structural_paths.insert(name.into());
                    }
                }
                expr.kind
            }
            E::Call {
                callee,
                arguments,
                function,
                type_bindings,
            } => {
                let callee = self.expr(callee);
                if let ResolvedFunction::Builtin(id) = function
                    && !matches!(callee.kind, E::Builtin(_))
                    && let Some(name) = self.manifest.callable_name(id)
                {
                    self.plan.native_calls.insert(name.to_owned());
                    if self.handler_depth == 0 {
                        self.plan.composition_native_calls.insert(name.to_owned());
                    }
                }
                let signature = match function {
                    ResolvedFunction::Builtin(id) => self.manifest.signature(id).cloned(),
                    _ => None,
                };
                let event = match function {
                    ResolvedFunction::Builtin(id) => {
                        self.manifest.effect(id) == Some(NativeEffect::EventHandler)
                    }
                    _ => false,
                };
                let args = arguments
                    .iter()
                    .enumerate()
                    .map(|(index, arg)| {
                        let ty = self
                            .program
                            .types
                            .get(arg.value.ty)
                            .expect("typed argument");
                        let lift = signature
                            .as_ref()
                            .and_then(|s| s.parameters.get(index))
                            .is_some_and(is_property)
                            && !matches!(
                                ty,
                                ScriptType::Binding(_)
                                    | ScriptType::Callable { .. }
                                    | ScriptType::Function
                            )
                            && !matches!(arg.value.kind, E::Literal(_) | E::TextTemplate { .. });
                        // Only the callable body runs later. Other arguments,
                        // and expressions selecting a handler, run during composition.
                        if lift {
                            self.property_depth += 1;
                        }
                        let mut value = self.expr_with_callback(arg.value, event);
                        if lift {
                            self.property_depth -= 1;
                        }
                        if lift {
                            self.site(RegionKind::Property, arg.span);
                            let statement = self.arena.alloc(HirStmt {
                                kind: S::Expr(value),
                                span: arg.span,
                            });
                            let block = self.arena.alloc(HirBlock {
                                statements: self.arena.alloc_slice_copy(&[statement]),
                                span: arg.span,
                            });
                            let result = self
                                .program
                                .types
                                .get(value.ty)
                                .expect("property result")
                                .clone();
                            let ty = self.program.types.intern(ScriptType::Callable {
                                parameters: vec![],
                                result: Box::new(result),
                            });
                            value = self.arena.alloc(HirExpr {
                                kind: E::Block(block),
                                ty,
                                span: arg.span,
                            });
                        }
                        HirArgument { value, ..*arg }
                    })
                    .collect::<Vec<_>>();
                E::Call {
                    callee,
                    arguments: self.arena.alloc_slice_copy(&args),
                    function,
                    type_bindings,
                }
            }
            E::Member {
                object,
                member,
                safe,
                optional_field,
            } => {
                let path = self.global_path(expr);
                let structural = self.property_depth == 0 && path.is_some();
                if structural {
                    let path = path.as_ref().expect("member path");
                    let root = self.global_root(expr).expect("global root").to_owned();
                    self.plan.structural_globals.insert(root);
                    self.plan.structural_paths.insert(path.clone());
                    self.property_depth += 1;
                }
                let object = self.expr(object);
                if structural {
                    self.property_depth -= 1;
                }
                E::Member {
                    object,
                    member,
                    safe,
                    optional_field,
                }
            }
            E::Intrinsic {
                operation,
                argument,
            } => E::Intrinsic {
                operation,
                argument: self.expr(argument),
            },
            E::GuardNever(v) => E::GuardNever(self.expr(v)),
            E::UnaryMinus(v) => E::UnaryMinus(self.expr(v)),
            E::NonNull(v) => E::NonNull(self.expr(v)),
            E::OptionalSome(v) => E::OptionalSome(self.expr(v)),
            E::Cast {
                value,
                target,
                mode,
            } => E::Cast {
                value: self.expr(value),
                target,
                mode,
            },
            E::Binary { left, op, right } => E::Binary {
                left: self.expr(left),
                op,
                right: self.expr(right),
            },
            E::JoinStrings(values) => {
                let values = values.iter().map(|value| self.expr(value)).collect::<Vec<_>>();
                E::JoinStrings(self.arena.alloc_slice_copy(&values))
            }
            E::TextTemplate { source, id, captures } => {
                let captures = captures
                    .iter()
                    .map(|(path, value)| (*path, self.expr(value)))
                    .collect::<Vec<_>>();
                E::TextTemplate {
                    source,
                    id,
                    captures: self.arena.alloc_slice_copy(&captures),
                }
            }
            E::Tuple(values) | E::List(values) => {
                let values = values.iter().map(|v| self.expr(v)).collect::<Vec<_>>();
                let values = self.arena.alloc_slice_copy(&values);
                if matches!(expr.kind, E::Tuple(_)) {
                    E::Tuple(values)
                } else {
                    E::List(values)
                }
            }
            E::Map { type_name, fields } => {
                let fields = fields
                    .iter()
                    .map(|(name, value)| (*name, self.expr(value)))
                    .collect::<Vec<_>>();
                E::Map {
                    type_name,
                    fields: self.arena.alloc_slice_copy(&fields),
                }
            }
            E::Lambda {
                parameters,
                body,
                return_value,
            } => E::Lambda {
                parameters,
                body: self.block(body),
                return_value,
            },
            E::Block(body) => E::Block(self.block(body)),
            E::Builtin(id) => {
                if let Some(name) = self.manifest.callable_name(id) {
                    self.plan.native_calls.insert(name.to_owned());
                    if self.handler_depth == 0 {
                        self.plan.composition_native_calls.insert(name.to_owned());
                    }
                }
                expr.kind
            }
            E::AutoOp { op, value, target } => E::AutoOp {
                op,
                value: value.map(|v| self.expr(v)),
                target,
            },
            E::Literal(_)
            | E::Local(_)
            | E::Function(_)
            | E::Selector(_)
            | E::Symbol(_)
            | E::Unresolved(_) => expr.kind,
        };
        if explicit_property || deferred_body {
            self.property_depth -= 1;
        }
        if deferred_body {
            self.handler_depth -= 1;
        }
        self.arena.alloc(HirExpr { kind, ..*expr })
    }
}
