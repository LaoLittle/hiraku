//! Owned control-flow IR between arena HIR and executable bytecode.

use crate::{
    BinaryOp, HirBlock, HirExpr, HirExprKind, HirLiteral, HirPlace, HirProgram, HirStmtKind,
    NumberUnit, ResolvedFunction, Span, SymbolId,
};

mod inline;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VirtualRegister(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MirBlockId(pub u32);

#[derive(Clone, Debug, PartialEq)]
pub struct MirProgram {
    pub entry: MirFunction,
    pub functions: Vec<MirFunction>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MirFunction {
    pub signature: crate::FunctionSignature,
    pub context_count: u8,
    pub blocks: Vec<MirBasicBlock>,
    pub regions: Vec<MirFunction>,
    pub parameters: Vec<crate::HirLocalId>,
    pub virtual_register_count: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MirBasicBlock {
    pub instructions: Vec<MirInstruction>,
    pub terminator: MirTerminator,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MirInstruction {
    Panic {
        message: VirtualRegister,
        span: Span,
    },
    Udf(String),
    Constant {
        dst: VirtualRegister,
        value: MirConstant,
    },
    MakeClosure {
        dst: VirtualRegister,
        region: u32,
    },
    LoadLocal {
        dst: VirtualRegister,
        local: crate::HirLocalId,
    },
    StoreLocal {
        local: crate::HirLocalId,
        src: VirtualRegister,
        initialize: bool,
    },
    LoadGlobal {
        dst: VirtualRegister,
        global: crate::HirGlobalId,
    },
    GlobalInitialized {
        dst: VirtualRegister,
        global: crate::HirGlobalId,
    },
    StoreGlobal {
        global: crate::HirGlobalId,
        src: VirtualRegister,
    },
    GetMember {
        dst: VirtualRegister,
        object: VirtualRegister,
        member: SymbolId,
        safe: bool,
        optional_field: bool,
    },
    TupleIndex {
        dst: VirtualRegister,
        object: VirtualRegister,
        index: u32,
        safe: bool,
    },
    SetMember {
        dst: VirtualRegister,
        object: VirtualRegister,
        member: SymbolId,
        value: VirtualRegister,
    },
    UnaryMinus {
        dst: VirtualRegister,
        value: VirtualRegister,
    },
    Cast {
        dst: VirtualRegister,
        value: VirtualRegister,
        target: crate::ScriptType,
        mode: crate::CastMode,
    },
    AutoOp {
        dst: VirtualRegister,
        op: crate::AutoOp,
        value: Option<VirtualRegister>,
        target: crate::ScriptType,
    },
    ToString {
        dst: VirtualRegister,
        value: VirtualRegister,
    },
    FormatDebug {
        dst: VirtualRegister,
        value: VirtualRegister,
    },
    StructuralEqual {
        dst: VirtualRegister,
        left: VirtualRegister,
        right: VirtualRegister,
    },
    StringContains {
        dst: VirtualRegister,
        left: VirtualRegister,
        right: VirtualRegister,
    },
    StringStartsWith {
        dst: VirtualRegister,
        left: VirtualRegister,
        right: VirtualRegister,
    },
    StringEndsWith {
        dst: VirtualRegister,
        left: VirtualRegister,
        right: VirtualRegister,
    },
    /// `f"{value:spec}"` interpolation with a format specifier.
    FormatValue {
        dst: VirtualRegister,
        value: VirtualRegister,
        spec: crate::format_spec::FormatSpec,
    },
    MakeOptional {
        dst: VirtualRegister,
        value: VirtualRegister,
    },
    Binary {
        dst: VirtualRegister,
        op: BinaryOp,
        left: VirtualRegister,
        right: VirtualRegister,
    },
    MakeTuple {
        dst: VirtualRegister,
        values: Vec<VirtualRegister>,
    },
    MakeList {
        dst: VirtualRegister,
        values: Vec<VirtualRegister>,
    },
    JoinStrings {
        dst: VirtualRegister,
        values: Vec<VirtualRegister>,
    },
    /// Translatable rich text with its `#env` paths read at this point.
    MakeTextTemplate {
        dst: VirtualRegister,
        source: String,
        id: Option<String>,
        captures: Vec<(String, VirtualRegister)>,
    },
    Move {
        dst: VirtualRegister,
        src: VirtualRegister,
    },
    IsVariant {
        dst: VirtualRegister,
        value: VirtualRegister,
        type_name: SymbolId,
        variant: SymbolId,
    },
    VariantField {
        dst: VirtualRegister,
        value: VirtualRegister,
        index: u32,
    },
    MakeVariant {
        dst: VirtualRegister,
        type_name: SymbolId,
        variant: SymbolId,
        values: Vec<VirtualRegister>,
    },
    MakeMap {
        dst: VirtualRegister,
        type_name: Option<SymbolId>,
        fields: Vec<(SymbolId, VirtualRegister)>,
    },
    Call {
        type_bindings: std::collections::BTreeMap<crate::SymbolId, crate::ScriptType>,
        span: Span,
        dst: VirtualRegister,
        function: ResolvedFunction,
        receiver: Option<VirtualRegister>,
        dynamic_callee: Option<VirtualRegister>,
        arguments: Vec<(Option<SymbolId>, VirtualRegister)>,
        argument_types: Vec<crate::runtime::ArgumentType>,
    },
    AssertNonNull {
        span: Span,
        dst: VirtualRegister,
        value: VirtualRegister,
    },
    Statement {
        span: crate::Span,
        value: VirtualRegister,
        string: bool,
        emit_value: bool,
    },
}

impl MirInstruction {
    pub fn defined_register(&self) -> Option<VirtualRegister> {
        match self {
            Self::Constant { dst, .. }
            | Self::MakeClosure { dst, .. }
            | Self::LoadLocal { dst, .. }
            | Self::LoadGlobal { dst, .. }
            | Self::GlobalInitialized { dst, .. }
            | Self::GetMember { dst, .. }
            | Self::TupleIndex { dst, .. }
            | Self::SetMember { dst, .. }
            | Self::UnaryMinus { dst, .. }
            | Self::Cast { dst, .. }
            | Self::AutoOp { dst, .. }
            | Self::ToString { dst, .. }
            | Self::FormatDebug { dst, .. }
            | Self::StructuralEqual { dst, .. }
            | Self::StringContains { dst, .. }
            | Self::StringStartsWith { dst, .. }
            | Self::StringEndsWith { dst, .. }
            | Self::FormatValue { dst, .. }
            | Self::MakeOptional { dst, .. }
            | Self::Binary { dst, .. }
            | Self::MakeTuple { dst, .. }
            | Self::MakeList { dst, .. }
            | Self::JoinStrings { dst, .. }
            | Self::MakeTextTemplate { dst, .. }
            | Self::Move { dst, .. }
            | Self::IsVariant { dst, .. }
            | Self::VariantField { dst, .. }
            | Self::MakeVariant { dst, .. }
            | Self::MakeMap { dst, .. }
            | Self::Call { dst, .. }
            | Self::AssertNonNull { dst, .. } => Some(*dst),
            Self::StoreLocal { .. }
            | Self::StoreGlobal { .. }
            | Self::Statement { .. }
            | Self::Udf(_) => None,
            Self::Panic { .. } => None,
        }
    }

    pub fn used_registers(&self) -> Vec<VirtualRegister> {
        match self {
            Self::Panic { message, .. } => vec![*message],
            Self::Udf(_)
            | Self::Constant { .. }
            | Self::MakeClosure { .. }
            | Self::LoadLocal { .. }
            | Self::LoadGlobal { .. }
            | Self::GlobalInitialized { .. } => Vec::new(),
            Self::Move { src, .. }
            | Self::StoreLocal { src, .. }
            | Self::StoreGlobal { src, .. } => vec![*src],
            Self::GetMember { object, .. } | Self::TupleIndex { object, .. } => vec![*object],
            Self::SetMember { object, value, .. } => vec![*object, *value],
            Self::UnaryMinus { value, .. }
            | Self::Cast { value, .. }
            | Self::ToString { value, .. }
            | Self::FormatDebug { value, .. }
            | Self::FormatValue { value, .. }
            | Self::IsVariant { value, .. }
            | Self::VariantField { value, .. }
            | Self::MakeOptional { value, .. }
            | Self::AssertNonNull { value, .. } => vec![*value],
            Self::AutoOp { value, .. } => value.into_iter().copied().collect(),
            Self::Binary { left, right, .. }
            | Self::StructuralEqual { left, right, .. }
            | Self::StringContains { left, right, .. }
            | Self::StringStartsWith { left, right, .. }
            | Self::StringEndsWith { left, right, .. } => vec![*left, *right],
            Self::MakeVariant { values, .. }
            | Self::MakeTuple { values, .. }
            | Self::MakeList { values, .. }
            | Self::JoinStrings { values, .. } => values.clone(),
            Self::MakeMap { fields, .. } => fields.iter().map(|(_, value)| *value).collect(),
            Self::MakeTextTemplate { captures, .. } => {
                captures.iter().map(|(_, value)| *value).collect()
            }
            Self::Call {
                receiver,
                dynamic_callee,
                arguments,
                ..
            } => receiver
                .iter()
                .copied()
                .chain(dynamic_callee.iter().copied())
                .chain(arguments.iter().map(|(_, value)| *value))
                .collect(),
            Self::Statement { value, .. } => vec![*value],
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum MirConstant {
    Int(i64),
    UInt(u64),
    Duration(crate::ScriptDuration),
    Uninitialized,
    Null,
    Ellipsis,
    Bool(bool),
    Number(f64),
    String(String),
    Module(String),
    Symbol(SymbolId),
    Selector(SymbolId),
    Function(ResolvedFunction),
    Unit,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MirTerminator {
    Jump(MirBlockId),
    Branch {
        condition: VirtualRegister,
        then_block: MirBlockId,
        else_block: MirBlockId,
    },
    Return(Option<VirtualRegister>),
    Halt,
    Unset,
}

impl MirTerminator {
    pub fn successors(&self) -> Vec<MirBlockId> {
        match self {
            Self::Jump(target) => vec![*target],
            Self::Branch {
                then_block,
                else_block,
                ..
            } => vec![*then_block, *else_block],
            Self::Return(_) | Self::Halt | Self::Unset => Vec::new(),
        }
    }

    pub fn used_registers(&self) -> Vec<VirtualRegister> {
        match self {
            Self::Branch { condition, .. } => vec![*condition],
            Self::Return(Some(value)) => vec![*value],
            _ => Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MirLoweringError {
    pub message: String,
    pub span: Span,
}

pub fn lower_hir_to_mir(hir: &HirProgram<'_>) -> Result<MirProgram, Vec<MirLoweringError>> {
    let mut errors = Vec::new();
    let entry = MirBuilder::lower(
        hir.entry,
        false,
        TailMode::Discard,
        Vec::new(),
        &hir.types,
        &hir.symbols,
        &mut errors,
    );
    let functions = hir
        .functions
        .iter()
        .map(|function| {
            let mut lowered = MirBuilder::lower(
                function.body,
                true,
                TailMode::expression(!matches!(
                    hir.types.get(function.result),
                    Some(crate::ScriptType::Unit | crate::ScriptType::Never)
                )),
                function.parameters.to_vec(),
                &hir.types,
                &hir.symbols,
                &mut errors,
            );
            let mut parameters = function
                .parameters
                .iter()
                .map(|local| {
                    hir.types
                        .get(hir.locals[local.0 as usize].ty)
                        .expect("parameter type is interned")
                        .clone()
                })
                .collect::<Vec<_>>();
            let receiver = if function.parameters.first().is_some_and(|local| {
                hir.symbols.resolve(hir.locals[local.0 as usize].name) == Some("self")
            }) {
                Some(parameters.remove(0))
            } else {
                None
            };
            lowered.context_count = function.context_count;
            lowered.signature = crate::FunctionSignature {
                receiver,
                parameters,
                variadic: None,
                result: hir
                    .types
                    .get(function.result)
                    .expect("return type is interned")
                    .clone(),
                auto_bounds: function
                    .auto_bounds
                    .iter()
                    .map(|(param, proto)| (*param, (*proto).to_owned()))
                    .collect(),
            };
            lowered
        })
        .collect();
    if errors.is_empty() {
        let mut program = MirProgram { entry, functions };
        inline::run(&mut program, hir);
        Ok(program)
    } else {
        Err(errors)
    }
}

/// Returning a value and emitting a statement hook are independent decisions.
/// Untyped block closures retain statement hooks, even for their tail value.
#[derive(Clone, Copy)]
enum TailMode {
    Discard,
    Expression,
    Statement,
}

impl TailMode {
    fn expression(returns_value: bool) -> Self {
        if returns_value {
            Self::Expression
        } else {
            Self::Discard
        }
    }
}

struct MirBuilder<'types> {
    types: &'types crate::TypeTable,
    symbols: &'types crate::SymbolManifest,
    blocks: Vec<MirBasicBlock>,
    regions: Vec<MirFunction>,
    current: MirBlockId,
    next_register: u32,
    loop_stack: Vec<(MirBlockId, MirBlockId)>,
}

impl<'types> MirBuilder<'types> {
    fn lower(
        block: &HirBlock<'_>,
        function: bool,
        tail: TailMode,
        parameters: Vec<crate::HirLocalId>,
        types: &'types crate::TypeTable,
        symbols: &'types crate::SymbolManifest,
        errors: &mut Vec<MirLoweringError>,
    ) -> MirFunction {
        let mut builder = Self {
            types,
            symbols,
            blocks: vec![MirBasicBlock {
                instructions: Vec::new(),
                terminator: MirTerminator::Unset,
            }],
            regions: Vec::new(),
            current: MirBlockId(0),
            next_register: 0,
            loop_stack: Vec::new(),
        };
        let result = if matches!(tail, TailMode::Expression)
            && let Some((last, preceding)) = block.statements.split_last()
            && let HirStmtKind::Expr(expression) = last.kind
        {
            for statement in preceding {
                builder.lower_statement(statement, errors);
            }
            if matches!(builder.current_block().terminator, MirTerminator::Unset) {
                builder.lower_expression(expression, errors)
            } else {
                None
            }
        } else {
            // A Unit callable still evaluates/commits its statements, but the
            // last statement's value is not its return value.
            let value = builder.lower_block(block, errors);
            if matches!(tail, TailMode::Discard) {
                None
            } else {
                value
            }
        };
        if matches!(builder.current_block().terminator, MirTerminator::Unset) {
            builder.current_block_mut().terminator = if function {
                MirTerminator::Return(result)
            } else {
                MirTerminator::Halt
            };
        }
        MirFunction {
            signature: crate::FunctionSignature {
                receiver: None,
                parameters: vec![crate::ScriptType::Any; parameters.len()],
                variadic: None,
                result: crate::ScriptType::Any,
                auto_bounds: Vec::new(),
            },
            context_count: 0,
            blocks: builder.blocks,
            regions: builder.regions,
            parameters,
            virtual_register_count: builder.next_register,
        }
    }

    fn closure_signature(&self, expression: &HirExpr<'_>) -> (crate::FunctionSignature, u8) {
        let (receiver, parameters, result, context_count) = match self.types.get(expression.ty) {
            Some(crate::ScriptType::Callable {
                contexts,
                receiver,
                parameters,
                result,
            }) => {
                let mut full_parameters = Vec::with_capacity(contexts.len() + parameters.len());
                full_parameters.extend(contexts.iter().cloned());
                full_parameters.extend(parameters.iter().cloned());
                (
                    receiver.as_deref().cloned(),
                    full_parameters,
                    result.as_ref().clone(),
                    contexts.len().min(u8::MAX as usize) as u8,
                )
            }
            // Native trailing blocks currently have an erased Function type,
            // but always have zero parameters.
            Some(crate::ScriptType::Function) => (None, Vec::new(), crate::ScriptType::Any, 0),
            _ => unreachable!("typed HIR closures must have a callable or binding type"),
        };
        (
            crate::FunctionSignature {
                receiver,
                parameters,
                variadic: None,
                result,
                auto_bounds: Vec::new(),
            },
            context_count,
        )
    }

    fn lower_block(
        &mut self,
        block: &HirBlock<'_>,
        errors: &mut Vec<MirLoweringError>,
    ) -> Option<VirtualRegister> {
        let mut result = None;
        for statement in block.statements {
            result = self.lower_statement(statement, errors);
        }
        result
    }

    fn lower_statement(
        &mut self,
        statement: &crate::HirStmt<'_>,
        errors: &mut Vec<MirLoweringError>,
    ) -> Option<VirtualRegister> {
        if !matches!(self.current_block().terminator, MirTerminator::Unset) {
            return None;
        }
        match statement.kind {
            HirStmtKind::Let {
                local,
                value,
                commit,
            } => {
                let value = self.lower_expression(value, errors)?;
                self.push(MirInstruction::StoreLocal {
                    local,
                    src: value,
                    initialize: true,
                });
                if let Some(commit) = commit {
                    self.lower_expression(commit, errors)?;
                }
                self.push(MirInstruction::Statement {
                    span: statement.span,
                    value,
                    string: false,
                    emit_value: false,
                });
                Some(value)
            }
            HirStmtKind::Global {
                global,
                value,
                commit,
            } => {
                // A declaration initializes session state; it is not an
                // assignment. Guard the entire initializer, including calls
                // and their side effects, when the host supplies existing state.
                let initialized = self.register();
                self.push(MirInstruction::GlobalInitialized {
                    dst: initialized,
                    global,
                });
                let initialize = self.new_block();
                let join = self.new_block();
                self.current_block_mut().terminator = MirTerminator::Branch {
                    condition: initialized,
                    then_block: join,
                    else_block: initialize,
                };
                self.current = initialize;
                let value = match value {
                    Some(value) => self.lower_expression(value, errors),
                    None => Some(self.constant(MirConstant::Uninitialized)),
                };
                if let Some(value) = value {
                    self.push(MirInstruction::StoreGlobal { global, src: value });
                    if let Some(commit) = commit {
                        let _ = self.lower_expression(commit, errors);
                    }
                    if matches!(self.current_block().terminator, MirTerminator::Unset) {
                        self.push(MirInstruction::Statement {
                            span: statement.span,
                            value,
                            string: false,
                            emit_value: false,
                        });
                    }
                }
                self.jump_if_unset(join);
                self.current = join;
                None
            }
            HirStmtKind::Assign { target, value } => {
                let value = self.lower_expression(value, errors)?;
                self.store_place(target, value);
                self.push(MirInstruction::Statement {
                    span: statement.span,
                    value,
                    string: false,
                    emit_value: false,
                });
                Some(value)
            }
            HirStmtKind::Expr(expression) => {
                let value = self.lower_expression(expression, errors)?;
                self.push(MirInstruction::Statement {
                    span: statement.span,
                    value,
                    string: matches!(
                        expression.kind,
                        HirExprKind::Literal(HirLiteral::String(_))
                            | HirExprKind::JoinStrings(_)
                            | HirExprKind::TextTemplate { .. }
                    ),
                    emit_value: true,
                });
                Some(value)
            }
            HirStmtKind::Return(value) => {
                let value = match value {
                    Some(expr) => Some(self.lower_expression(expr, errors)?),
                    None => None,
                };
                if matches!(self.current_block().terminator, MirTerminator::Unset) {
                    self.current_block_mut().terminator = MirTerminator::Return(value);
                }
                None
            }
            HirStmtKind::If {
                condition,
                then_block,
                else_block,
            } => {
                self.lower_if(condition, then_block, else_block, None, errors);
                None
            }
            HirStmtKind::While { condition, body } => {
                let condition_id = self.new_block();
                self.jump_if_unset(condition_id);
                self.current = condition_id;
                let condition = self.lower_expression(condition, errors)?;
                let body_id = self.new_block();
                let exit_id = self.new_block();
                self.current_block_mut().terminator = MirTerminator::Branch {
                    condition,
                    then_block: body_id,
                    else_block: exit_id,
                };
                self.current = body_id;
                self.loop_stack.push((condition_id, exit_id));
                self.lower_block(body, errors);
                self.loop_stack.pop();
                self.jump_if_unset(condition_id);
                self.current = exit_id;
                None
            }
            HirStmtKind::Break => {
                if let Some(&(_, exit_id)) = self.loop_stack.last() {
                    self.current_block_mut().terminator = MirTerminator::Jump(exit_id);
                } else {
                    errors.push(MirLoweringError {
                        message: "`break` can only be used inside a `while` loop".to_string(),
                        span: statement.span,
                    });
                }
                None
            }
            HirStmtKind::Continue => {
                if let Some(&(condition_id, _)) = self.loop_stack.last() {
                    self.current_block_mut().terminator = MirTerminator::Jump(condition_id);
                } else {
                    errors.push(MirLoweringError {
                        message: "`continue` can only be used inside a `while` loop".to_string(),
                        span: statement.span,
                    });
                }
                None
            }
        }
    }

    fn lower_if(
        &mut self,
        condition: &HirExpr<'_>,
        then_block: &HirBlock<'_>,
        else_block: Option<&HirBlock<'_>>,
        dst: Option<VirtualRegister>,
        errors: &mut Vec<MirLoweringError>,
    ) {
        if matches!(condition.kind, HirExprKind::Literal(HirLiteral::Bool(true)))
            && else_block.is_some_and(|block| {
                matches!(
                    block.statements,
                    [crate::HirStmt {
                        kind: HirStmtKind::Expr(HirExpr {
                            kind: HirExprKind::GuardNever(_),
                            ..
                        }),
                        ..
                    }]
                )
            })
        {
            self.lower_branch(then_block, dst, errors);
            return;
        }
        let Some(condition) = self.lower_expression(condition, errors) else {
            return;
        };
        let then_id = self.new_block();
        let else_id = self.new_block();
        let join = self.new_block();
        self.current_block_mut().terminator = MirTerminator::Branch {
            condition,
            then_block: then_id,
            else_block: else_id,
        };
        self.current = then_id;
        self.lower_branch(then_block, dst, errors);
        self.jump_if_unset(join);
        self.current = else_id;
        if let Some(block) = else_block {
            self.lower_branch(block, dst, errors);
        }
        self.jump_if_unset(join);
        self.current = join;
    }

    /// Only consumed tails bypass the statement event. A return, break or
    /// continue already terminated this path and must not write the join value.
    fn lower_branch(
        &mut self,
        block: &HirBlock<'_>,
        dst: Option<VirtualRegister>,
        errors: &mut Vec<MirLoweringError>,
    ) {
        if let Some(dst) = dst
            && let Some((last, preceding)) = block.statements.split_last()
            && let HirStmtKind::Expr(value) = last.kind
        {
            for statement in preceding {
                self.lower_statement(statement, errors);
            }
            if matches!(self.current_block().terminator, MirTerminator::Unset)
                && let Some(src) = self.lower_expression(value, errors)
                && matches!(self.current_block().terminator, MirTerminator::Unset)
            {
                self.push(MirInstruction::Move { dst, src });
            }
        } else {
            self.lower_block(block, errors);
        }
    }

    fn lower_expression(
        &mut self,
        expression: &HirExpr<'_>,
        errors: &mut Vec<MirLoweringError>,
    ) -> Option<VirtualRegister> {
        if !matches!(self.current_block().terminator, MirTerminator::Unset) {
            return None;
        }
        match expression.kind {
            HirExprKind::If { condition, then_block, else_block } => {
                let dst = self.constant(MirConstant::Unit);
                self.lower_if(condition, then_block, Some(else_block), Some(dst), errors);
                matches!(self.current_block().terminator, MirTerminator::Unset).then_some(dst)
            }
            HirExprKind::When {
                value,
                type_name,
                arms,
            } => {
                let subject = self.lower_expression(value, errors)?;
                let dst = self.constant(MirConstant::Unit);
                let join = self.new_block();
                for arm in arms {
                    let selected = self.new_block();
                    let next = self.new_block();
                    let test = self.register();
                    self.push(MirInstruction::IsVariant {
                        dst: test,
                        value: subject,
                        type_name,
                        variant: arm.variant,
                    });
                    self.current_block_mut().terminator = MirTerminator::Branch {
                        condition: test,
                        then_block: selected,
                        else_block: next,
                    };
                    self.current = selected;
                    for (index, local) in arm.bindings.iter().enumerate() {
                        let field = self.register();
                        self.push(MirInstruction::VariantField {
                            dst: field,
                            value: subject,
                            index: index as u32,
                        });
                        self.push(MirInstruction::StoreLocal {
                            local: *local,
                            src: field,
                            initialize: true,
                        });
                    }
                    self.lower_branch(arm.body, Some(dst), errors);
                    self.jump_if_unset(join);
                    self.current = next;
                }
                self.push(MirInstruction::Udf(
                    "enum value did not match an exhaustive when".into(),
                ));
                self.jump_if_unset(join);
                self.current = join;
                Some(dst)
            }
            HirExprKind::Intrinsic {
                operation,
                argument,
            } => {
                let value = self.lower_expression(argument, errors)?;
                match operation {
                    crate::intrinsics::Intrinsic::Negate => {
                        let dst = self.register();
                        self.push(MirInstruction::UnaryMinus { dst, value });
                        Some(dst)
                    }
                    crate::intrinsics::Intrinsic::Not => {
                        let dst = self.register();
                        let right = self.constant(MirConstant::Bool(false));
                        self.push(MirInstruction::Binary {
                            dst,
                            left: value,
                            op: crate::BinaryOp::Equal,
                            right,
                        });
                        Some(dst)
                    }
                    crate::intrinsics::Intrinsic::FormatValue(spec) => {
                        let dst = self.register();
                        self.push(MirInstruction::FormatValue { dst, value, spec });
                        Some(dst)
                    }
                    crate::intrinsics::Intrinsic::ValueToString => {
                        let dst = self.register();
                        self.push(MirInstruction::ToString { dst, value });
                        Some(dst)
                    }
                    crate::intrinsics::Intrinsic::FormatDebug => {
                        let dst = self.register();
                        self.push(MirInstruction::FormatDebug { dst, value });
                        Some(dst)
                    }
                    crate::intrinsics::Intrinsic::Panic => {
                        self.push(MirInstruction::Panic {
                            message: value,
                            span: expression.span,
                        });
                        Some(self.constant(MirConstant::Unit))
                    }
                    crate::intrinsics::Intrinsic::FloatToInt
                    | crate::intrinsics::Intrinsic::IntToFloat => {
                        let dst = self.register();
                        self.push(MirInstruction::Cast {
                            dst,
                            value,
                            target: match operation {
                                crate::intrinsics::Intrinsic::IntToFloat => {
                                    crate::ScriptType::Float
                                }
                                _ => crate::ScriptType::Int,
                            },
                            mode: crate::CastMode::Forced,
                        });
                        Some(dst)
                    }
                }
            }
            HirExprKind::BinaryIntrinsic {
                operation,
                left,
                right,
            } => {
                let left = self.lower_expression(left, errors)?;
                let right = self.lower_expression(right, errors)?;
                match operation {
                    crate::intrinsics::BinaryIntrinsic::StructuralEqual => {
                        let dst = self.register();
                        self.push(MirInstruction::StructuralEqual { dst, left, right });
                        Some(dst)
                    }
                    crate::intrinsics::BinaryIntrinsic::StringContains => {
                        let dst = self.register();
                        self.push(MirInstruction::StringContains { dst, left, right });
                        Some(dst)
                    }
                    crate::intrinsics::BinaryIntrinsic::StringStartsWith => {
                        let dst = self.register();
                        self.push(MirInstruction::StringStartsWith { dst, left, right });
                        Some(dst)
                    }
                    crate::intrinsics::BinaryIntrinsic::StringEndsWith => {
                        let dst = self.register();
                        self.push(MirInstruction::StringEndsWith { dst, left, right });
                        Some(dst)
                    }
                }
            }
            HirExprKind::GuardNever(value) => {
                let result = self.lower_expression(value, errors);
                self.push(MirInstruction::Udf(
                    "a Never-returning function returned".into(),
                ));
                result
            }
            HirExprKind::Literal(literal) => Some(self.constant(match literal {
                HirLiteral::Int(value) => MirConstant::Int(value),
                HirLiteral::UInt(value) => MirConstant::UInt(value),
                HirLiteral::Duration(value) => MirConstant::Duration(value),
                HirLiteral::Unit => MirConstant::Unit,
                HirLiteral::Null => MirConstant::Null,
                HirLiteral::Ellipsis => MirConstant::Ellipsis,
                HirLiteral::Bool(value) => MirConstant::Bool(value),
                HirLiteral::Number {
                    value,
                    unit: NumberUnit::Scalar,
                } => MirConstant::Number(value),
                HirLiteral::String(value) => MirConstant::String(value.to_string()),
                HirLiteral::Module(value) => MirConstant::Module(value.to_string()),
            })),
            HirExprKind::Local(local) => {
                let dst = self.register();
                self.push(MirInstruction::LoadLocal { dst, local });
                Some(dst)
            }
            HirExprKind::Global(global) => {
                let dst = self.register();
                self.push(MirInstruction::LoadGlobal { dst, global });
                Some(dst)
            }
            HirExprKind::Symbol(symbol) => Some(self.constant(MirConstant::Symbol(symbol))),
            HirExprKind::Selector(selector) => Some(self.constant(MirConstant::Selector(selector))),
            HirExprKind::UnaryMinus(value) => {
                let value = self.lower_expression(value, errors)?;
                let dst = self.register();
                self.push(MirInstruction::UnaryMinus { dst, value });
                Some(dst)
            }
            HirExprKind::Member {
                object,
                member,
                safe,
                optional_field,
            } => {
                let object = self.lower_expression(object, errors)?;
                let dst = self.register();
                self.push(MirInstruction::GetMember {
                    dst,
                    object,
                    member,
                    safe,
                    optional_field,
                });
                Some(dst)
            }
            HirExprKind::TupleIndex {
                object,
                index,
                safe,
            } => {
                let object = self.lower_expression(object, errors)?;
                let dst = self.register();
                self.push(MirInstruction::TupleIndex {
                    dst,
                    object,
                    index,
                    safe,
                });
                Some(dst)
            }
            HirExprKind::NonNull(value) => {
                let value = self.lower_expression(value, errors)?;
                let dst = self.register();
                self.push(MirInstruction::AssertNonNull {
                    span: expression.span,
                    dst,
                    value,
                });
                Some(dst)
            }
            HirExprKind::Cast {
                value,
                target,
                mode,
            } => {
                let value = self.lower_expression(value, errors)?;
                let dst = self.register();
                self.push(MirInstruction::Cast {
                    dst,
                    value,
                    target: target.clone(),
                    mode,
                });
                Some(dst)
            }
            HirExprKind::AutoOp { op, value, target } => {
                let value = match value {
                    Some(value) => Some(self.lower_expression(value, errors)?),
                    None => None,
                };
                let dst = self.register();
                self.push(MirInstruction::AutoOp {
                    dst,
                    op,
                    value,
                    target: target.clone(),
                });
                Some(dst)
            }
            HirExprKind::OptionalSome(value) => {
                let value = self.lower_expression(value, errors)?;
                let dst = self.register();
                self.push(MirInstruction::MakeOptional { dst, value });
                Some(dst)
            }
            HirExprKind::Call {
                type_bindings,
                callee,
                arguments,
                function,
            } => {
                let mut argument_types = Vec::new();
                if let HirExprKind::Member { object, .. } = callee.kind
                    && matches!(
                        function,
                        ResolvedFunction::Builtin(_) | ResolvedFunction::External(_)
                    )
                {
                    argument_types.push(crate::runtime::ArgumentType {
                        ty: self
                            .types
                            .get(object.ty)
                            .expect("receiver type exists")
                            .clone(),
                        numeric_literal: false,
                    });
                }
                argument_types.extend(arguments.iter().map(|argument| {
                    crate::runtime::ArgumentType {
                        ty: self
                            .types
                            .get(argument.value.ty)
                            .expect("argument type exists")
                            .clone(),
                        numeric_literal: match argument.value.kind {
                            HirExprKind::Literal(
                                HirLiteral::Number { .. }
                                | HirLiteral::Int(_)
                                | HirLiteral::UInt(_),
                            ) => true,
                            HirExprKind::UnaryMinus(value) => matches!(
                                value.kind,
                                HirExprKind::Literal(
                                    HirLiteral::Number { .. }
                                        | HirLiteral::Int(_)
                                        | HirLiteral::UInt(_)
                                )
                            ),
                            _ => false,
                        },
                    }
                }));
                let dynamic_callee = if matches!(function, ResolvedFunction::Dynamic) {
                    Some(self.lower_expression(callee, errors)?)
                } else {
                    None
                };
                let receiver = match callee.kind {
                    HirExprKind::Member { object, .. }
                        if matches!(
                            function,
                            ResolvedFunction::Builtin(_) | ResolvedFunction::External(_)
                        ) =>
                    {
                        Some(self.lower_expression(object, errors)?)
                    }
                    _ => None,
                };
                let arguments = arguments
                    .iter()
                    .map(|argument| {
                        self.lower_expression(argument.value, errors)
                            .map(|value| (argument.label, value))
                    })
                    .collect::<Option<Vec<_>>>()?;
                let dst = self.register();
                self.push(MirInstruction::Call {
                    type_bindings: type_bindings
                        .iter()
                        .map(|(name, ty)| {
                            (
                                *name,
                                self.types.get(*ty).expect("generic type exists").clone(),
                            )
                        })
                        .collect(),
                    span: expression.span,
                    dst,
                    function,
                    receiver,
                    dynamic_callee,
                    arguments,
                    argument_types,
                });
                Some(dst)
            }
            HirExprKind::Tuple(values) | HirExprKind::List(values) => {
                let values = values
                    .iter()
                    .map(|value| self.lower_expression(value, errors))
                    .collect::<Option<Vec<_>>>()?;
                let dst = self.register();
                if matches!(expression.kind, HirExprKind::Tuple(_)) {
                    self.push(MirInstruction::MakeTuple { dst, values });
                } else {
                    self.push(MirInstruction::MakeList { dst, values });
                }
                Some(dst)
            }
            HirExprKind::Variant {
                type_name,
                variant,
                values,
            } => {
                let values = values
                    .iter()
                    .map(|v| self.lower_expression(v, errors))
                    .collect::<Option<Vec<_>>>()?;
                let dst = self.register();
                self.push(MirInstruction::MakeVariant {
                    dst,
                    type_name,
                    variant,
                    values,
                });
                Some(dst)
            }
            HirExprKind::Map { type_name, fields } => {
                let mut fields = fields
                    .iter()
                    .map(|(name, value)| {
                        self.lower_expression(value, errors)
                            .map(|value| (*name, value))
                    })
                    .collect::<Option<Vec<_>>>()?;
                if let Some(crate::ScriptType::Struct { field_order, .. }) =
                    self.types.get(expression.ty)
                    && !field_order.is_empty()
                {
                    let mut ordered = Vec::with_capacity(fields.len());
                    for declared in field_order {
                        if let Some(position) = fields.iter().position(|(sym, _)| {
                            self.symbols.resolve(*sym) == Some(declared.as_str())
                        }) {
                            ordered.push(fields.remove(position));
                        }
                    }
                    ordered.extend(fields);
                    fields = ordered;
                }
                let dst = self.register();
                self.push(MirInstruction::MakeMap {
                    dst,
                    type_name,
                    fields,
                });
                Some(dst)
            }
            HirExprKind::JoinStrings(pieces) => {
                let values = pieces.iter()
                    .map(|piece| self.lower_expression(piece, errors))
                    .collect::<Option<Vec<_>>>()?;
                let dst = self.register();
                self.push(MirInstruction::JoinStrings { dst, values });
                Some(dst)
            }
            HirExprKind::TextTemplate {
                source,
                id,
                captures,
            } => {
                let captures = captures
                    .iter()
                    .map(|(path, value)| {
                        self.lower_expression(value, errors)
                            .map(|value| ((*path).to_owned(), value))
                    })
                    .collect::<Option<Vec<_>>>()?;
                let dst = self.register();
                self.push(MirInstruction::MakeTextTemplate {
                    dst,
                    source: source.to_owned(),
                    id: id.map(str::to_owned),
                    captures,
                });
                Some(dst)
            }
            HirExprKind::Binary { left, op, right } => {
                let left = self.lower_expression(left, errors)?;
                if matches!(op, BinaryOp::And | BinaryOp::Or) {
                    let dst = self.constant(MirConstant::Bool(op == BinaryOp::Or));
                    let evaluate_right = self.new_block();
                    let join = self.new_block();
                    self.current_block_mut().terminator = MirTerminator::Branch {
                        condition: left,
                        then_block: if op == BinaryOp::And {
                            evaluate_right
                        } else {
                            join
                        },
                        else_block: if op == BinaryOp::And {
                            join
                        } else {
                            evaluate_right
                        },
                    };
                    self.current = evaluate_right;
                    if let Some(right) = self.lower_expression(right, errors) {
                        let truth = self.constant(MirConstant::Bool(true));
                        self.push(MirInstruction::Binary {
                            dst,
                            op: BinaryOp::Equal,
                            left: right,
                            right: truth,
                        });
                        self.jump_if_unset(join);
                    }
                    self.current = join;
                    return Some(dst);
                }
                let right = self.lower_expression(right, errors)?;
                let dst = self.register();
                self.push(MirInstruction::Binary {
                    dst,
                    op,
                    left,
                    right,
                });
                Some(dst)
            }
            HirExprKind::Block(block) => {
                let (signature, context_count) = self.closure_signature(expression);
                let tail = if matches!(
                    signature.result,
                    crate::ScriptType::Unit | crate::ScriptType::Never
                ) {
                    TailMode::Discard
                } else {
                    TailMode::Statement
                };
                let mut region = Self::lower(
                    block,
                    true,
                    tail,
                    Vec::new(),
                    self.types,
                    self.symbols,
                    errors,
                );
                region.signature = signature;
                region.context_count = context_count;
                let region_id = self.regions.len() as u32;
                self.regions.push(region);
                let dst = self.register();
                self.push(MirInstruction::MakeClosure {
                    dst,
                    region: region_id,
                });
                Some(dst)
            }
            HirExprKind::Lambda {
                parameters,
                body,
                return_value,
            } => {
                let mut region = Self::lower(
                    body,
                    true,
                    TailMode::expression(return_value),
                    parameters.to_vec(),
                    self.types,
                    self.symbols,
                    errors,
                );
                let (signature, context_count) = self.closure_signature(expression);
                region.signature = signature;
                region.context_count = context_count;
                let region_id = self.regions.len() as u32;
                self.regions.push(region);
                let dst = self.register();
                self.push(MirInstruction::MakeClosure {
                    dst,
                    region: region_id,
                });
                Some(dst)
            }
            HirExprKind::Function(function) => {
                Some(self.constant(MirConstant::Function(ResolvedFunction::User(function))))
            }
            HirExprKind::Builtin(builtin) => {
                Some(self.constant(MirConstant::Function(ResolvedFunction::Builtin(builtin))))
            }
            HirExprKind::Unresolved(symbol) => {
                Some(self.constant(MirConstant::Function(ResolvedFunction::External(symbol))))
            }
        }
    }

    fn load_place(&mut self, place: &HirPlace<'_>) -> VirtualRegister {
        match *place {
            HirPlace::Local(local) => {
                let dst = self.register();
                self.push(MirInstruction::LoadLocal { dst, local });
                dst
            }
            HirPlace::Global(global) => {
                let dst = self.register();
                self.push(MirInstruction::LoadGlobal { dst, global });
                dst
            }
            HirPlace::Member { object, member } => {
                let object = self.load_place(object);
                let dst = self.register();
                self.push(MirInstruction::GetMember {
                    dst,
                    object,
                    member,
                    safe: false,
                    optional_field: false,
                });
                dst
            }
        }
    }

    fn store_place(&mut self, place: &HirPlace<'_>, value: VirtualRegister) {
        match *place {
            HirPlace::Local(local) => self.push(MirInstruction::StoreLocal {
                local,
                src: value,
                initialize: false,
            }),
            HirPlace::Global(global) => {
                self.push(MirInstruction::StoreGlobal { global, src: value })
            }
            HirPlace::Member { object, member } => {
                let object_value = self.load_place(object);
                let updated = self.register();
                self.push(MirInstruction::SetMember {
                    dst: updated,
                    object: object_value,
                    member,
                    value,
                });
                self.store_place(object, updated);
            }
        }
    }

    fn constant(&mut self, value: MirConstant) -> VirtualRegister {
        let dst = self.register();
        self.push(MirInstruction::Constant { dst, value });
        dst
    }

    fn register(&mut self) -> VirtualRegister {
        let register = VirtualRegister(self.next_register);
        self.next_register += 1;
        register
    }

    fn push(&mut self, instruction: MirInstruction) {
        self.current_block_mut().instructions.push(instruction);
    }

    fn new_block(&mut self) -> MirBlockId {
        let id = MirBlockId(self.blocks.len() as u32);
        self.blocks.push(MirBasicBlock {
            instructions: Vec::new(),
            terminator: MirTerminator::Unset,
        });
        id
    }

    fn current_block(&self) -> &MirBasicBlock {
        &self.blocks[self.current.0 as usize]
    }

    fn current_block_mut(&mut self) -> &mut MirBasicBlock {
        &mut self.blocks[self.current.0 as usize]
    }

    fn jump_if_unset(&mut self, target: MirBlockId) {
        if matches!(self.current_block().terminator, MirTerminator::Unset) {
            self.current_block_mut().terminator = MirTerminator::Jump(target);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{HirArena, lower_to_hir, parse_program};

    use super::*;

    #[test]
    fn lowers_if_and_while_into_a_control_flow_graph() {
        let syntax =
            parse_program("var a = 0\nwhile a < 2 { if a == 1 { a += 1 } else { a += 1 } }")
                .expect("source parses");
        let arena = HirArena::new();
        let hir = lower_to_hir(&arena, &syntax, None).expect("HIR lowers");
        let mir = lower_hir_to_mir(&hir).expect("MIR lowers");
        assert!(mir.entry.blocks.len() >= 7);
        assert!(
            mir.entry
                .blocks
                .iter()
                .any(|block| matches!(block.terminator, MirTerminator::Branch { .. }))
        );
    }

    #[test]
    fn recursive_places_become_get_set_member_instructions() {
        let syntax =
            parse_program("let player = .{ stats: .{ health: 1 } }\nplayer.stats.health = 2")
                .expect("source parses");
        let arena = HirArena::new();
        let hir = lower_to_hir(&arena, &syntax, None).expect("HIR lowers");
        let mir = lower_hir_to_mir(&hir).expect("MIR lowers");
        let instructions = &mir.entry.blocks[0].instructions;
        assert_eq!(
            instructions
                .iter()
                .filter(|instruction| matches!(instruction, MirInstruction::SetMember { .. }))
                .count(),
            2
        );
    }
}
