use std::collections::BTreeSet;

use super::{
    HirBlock, HirExpr, HirExprKind, HirFunctionId, HirLocalId, HirPlace, HirProgram, HirStmtKind,
    LoweringError, ResolvedFunction, ScriptType,
};
use crate::{BuiltinManifest, Span, SymbolId, project::FunctionView};

/// Validate ownership after statement commits have acquired their final types.
/// Only inputs of non-Unit commits participate; traditional Unit hooks are reusable.
pub(super) fn validate(
    program: &HirProgram<'_>,
    ephemeral: &[ScriptType],
    commit_handlers: &BTreeSet<HirFunctionId>,
    manifest: Option<&BuiltinManifest>,
    external: &FunctionView,
    external_hooks: &BTreeSet<SymbolId>,
) -> Vec<LoweringError> {
    if ephemeral.is_empty() {
        return Vec::new();
    }
    let mut validator = Validator {
        program,
        ephemeral,
        manifest,
        external,
        errors: Vec::new(),
    };
    if let Some(manifest) = manifest {
        for builtin in manifest.statement_commits() {
            if manifest
                .signature(*builtin)
                .is_some_and(|signature| validator.contains_builder(&signature.result))
            {
                validator.error(
                    "a native commit result cannot contain an ephemeral builder",
                    program.entry.span,
                );
            }
        }
    }
    // Imported concrete factories may return one builder. Imported container
    // results are forbidden even when the callable is not used in this module.
    for symbol in external.keys() {
        let signature = external.get(symbol).expect("visible external signature");
        if validator.contains_builder(&signature.result)
            && (external_hooks.contains(symbol)
                || !validator.is_builder(&signature.result)
                || validator.children_contain_builder(&signature.result))
        {
            validator.error("an external function result cannot contain an ephemeral builder; factories may return only a single builder", program.entry.span);
        }
    }

    // Include unused declarations: a container type must not become a back door
    // merely because no constructor for it appears in this compilation unit.
    for ty in program.types.types() {
        if validator.children_contain_builder(ty) && !matches!(ty, ScriptType::Callable { .. }) {
            validator.error("ephemeral builders cannot be stored in containers, fields, options, bindings, or callable values", program.entry.span);
        }
    }
    for global in program.globals {
        if validator.contains_builder(validator.ty(global.ty)) {
            validator.error(
                "ephemeral builders cannot be stored in globals",
                global.span.unwrap_or(program.entry.span),
            );
        }
    }
    for local in program.locals {
        let ty = validator.ty(local.ty);
        if validator.contains_builder(ty) && !validator.is_builder(ty) {
            validator.error(
                "ephemeral builders cannot be stored in containers, bindings, or callable values",
                local.span,
            );
        }
    }
    for (index, function) in program.functions.iter().enumerate() {
        let result = validator.ty(function.result);
        if validator.contains_builder(result)
            && (commit_handlers.contains(&HirFunctionId(index as u32))
                || !validator.is_builder(result))
        {
            validator.error("a commit result cannot contain an ephemeral builder; ordinary factories may return only a single builder", function.span);
        }
        let mut state = State::default();
        state.owned.extend(function.parameters.iter().copied());
        if validator.block(function.body, &mut state, Some(result), Some(result)) {
            validator.check_unconsumed_locals(&state);
        }
    }
    let mut entry_state = State::default();
    if validator.block(program.entry, &mut entry_state, None, None) {
        validator.check_unconsumed_locals(&entry_state);
    }
    validator.errors
}

#[derive(Clone, Default)]
struct State {
    /// Locals belonging to this callable, not to an enclosing closure.
    owned: BTreeSet<HirLocalId>,
    moved: BTreeSet<HirLocalId>,
}

impl State {
    fn merge(&mut self, other: Self) {
        self.owned.extend(other.owned);
        self.moved.extend(other.moved);
    }
}

#[derive(Clone, Copy)]
enum Usage {
    Move,
    Borrow,
}

struct Validator<'a, 'hir> {
    program: &'a HirProgram<'hir>,
    ephemeral: &'a [ScriptType],
    manifest: Option<&'a BuiltinManifest>,
    external: &'a FunctionView,
    errors: Vec<LoweringError>,
}

impl<'a, 'hir> Validator<'a, 'hir> {
    fn ty(&self, id: super::TypeId) -> &'a ScriptType {
        self.program
            .types
            .get(id)
            .expect("typed HIR has an interned type")
    }

    fn local_type(&self, id: HirLocalId) -> &'a ScriptType {
        self.ty(self.program.locals[id.0 as usize].ty)
    }

    fn is_builder(&self, ty: &ScriptType) -> bool {
        self.ephemeral.contains(ty)
    }

    fn must_consume_message(&self, ty: &ScriptType) -> Option<&'a str> {
        let ScriptType::Named(sym) = ty else {
            return None;
        };
        let name = self.program.symbols.resolve(*sym)?;
        self.manifest?.must_consume_message(name)
    }

    fn check_unconsumed_locals(&mut self, state: &State) {
        for &id in &state.owned {
            if !state.moved.contains(&id)
                && let Some(msg) = self.must_consume_message(self.local_type(id))
            {
                self.error(msg, self.program.locals[id.0 as usize].span);
            }
        }
    }

    fn contains_builder(&self, ty: &ScriptType) -> bool {
        self.is_builder(ty) || self.children_contain_builder(ty)
    }

    fn children_contain_builder(&self, ty: &ScriptType) -> bool {
        match ty {
            ScriptType::Callable {
                contexts,
                receiver,
                parameters,
                result,
            } => {
                contexts.iter().any(|ty| self.contains_builder(ty))
                    || receiver
                        .as_deref()
                        .is_some_and(|ty| self.contains_builder(ty))
                    || parameters.iter().any(|ty| self.contains_builder(ty))
                    || self.contains_builder(result)
            }
            ScriptType::TupleOf(types) | ScriptType::Union(types) => {
                types.iter().any(|ty| self.contains_builder(ty))
            }
            ScriptType::Optional(inner) | ScriptType::List(inner) => {
                self.contains_builder(inner)
            }
            ScriptType::Map(key, value) => {
                self.contains_builder(key) || self.contains_builder(value)
            }
            ScriptType::Record(fields) | ScriptType::PartialRecord(fields) => {
                fields.values().any(|ty| self.contains_builder(ty))
            }
            ScriptType::Struct {
                arguments, fields, ..
            } => {
                arguments.iter().any(|ty| self.contains_builder(ty))
                    || fields.values().any(|ty| self.contains_builder(ty))
            }
            ScriptType::Enum {
                arguments,
                variants,
                ..
            } => {
                arguments.iter().any(|ty| self.contains_builder(ty))
                    || variants
                        .values()
                        .flatten()
                        .any(|ty| self.contains_builder(ty))
            }
            ScriptType::Never
            | ScriptType::Any
            | ScriptType::Unit
            | ScriptType::Ellipsis
            | ScriptType::Bool
            | ScriptType::Int
            | ScriptType::UInt
            | ScriptType::Float
            | ScriptType::Duration
            | ScriptType::String
            | ScriptType::TextTemplate
            | ScriptType::Symbol
            | ScriptType::Selector
            | ScriptType::Module
            | ScriptType::Function
            | ScriptType::Task
            | ScriptType::TypeParameter(_)
            | ScriptType::Named(_)
            | ScriptType::Tuple => false,
        }
    }

    fn error(&mut self, message: &str, span: Span) {
        self.errors.push(LoweringError {
            message: message.into(),
            span,
        });
    }

    /// A builder must cross a statically concrete, single-builder boundary.
    /// In particular, substituting Builder for T does not make an unchecked
    /// generic body safe: that body may copy or erase its T parameter.
    fn boundary(&mut self, expected: Option<&ScriptType>, actual: &ScriptType, span: Span) {
        if self.contains_builder(actual)
            && !(self.is_builder(actual) && expected.is_some_and(|expected| expected == actual))
        {
            self.error("an ephemeral builder requires a concrete builder parameter or return type; it cannot be erased to Any, a type parameter, a container, or a callable", span);
        }
    }

    fn use_local(&mut self, id: HirLocalId, state: &mut State, usage: Usage, span: Span) {
        if !self.is_builder(self.local_type(id)) {
            return;
        }
        if !state.owned.contains(&id) {
            self.error(
                "an ephemeral builder cannot be captured by a closure or binding",
                span,
            );
        } else if state.moved.contains(&id) {
            self.error("ephemeral builder was already consumed; calls, returns, and moves consume their builder inputs", span);
        } else if matches!(usage, Usage::Move) {
            state.moved.insert(id);
        }
    }

    /// The return value records whether a continuing path exists. Returned
    /// branches must not poison ownership on a mutually exclusive live branch.
    fn block(
        &mut self,
        block: &HirBlock<'hir>,
        state: &mut State,
        result: Option<&'a ScriptType>,
        tail: Option<&'a ScriptType>,
    ) -> bool {
        for (index, statement) in block.statements.iter().enumerate() {
            let continues = match statement.kind {
                HirStmtKind::Return(value) => {
                    if let Some(value) = value {
                        self.boundary(result, self.ty(value.ty), value.span);
                        self.expression(value, state, result, Usage::Move);
                    }
                    self.check_unconsumed_locals(state);
                    false
                }
                HirStmtKind::Let {
                    local,
                    value,
                    commit,
                } => {
                    self.boundary(Some(self.local_type(local)), self.ty(value.ty), value.span);
                    let mut continues = self.expression(value, state, result, Usage::Move);
                    state.owned.insert(local);
                    // Unit hooks reference the just-initialized binding. Non-Unit
                    // hooks already wrap `value` and have no separate commit.
                    if continues && let Some(commit) = commit {
                        continues = self.expression(commit, state, result, Usage::Move);
                    }
                    continues
                }
                HirStmtKind::Global {
                    global,
                    value,
                    commit,
                } => {
                    let mut continues = true;
                    if let Some(value) = value {
                        self.boundary(
                            Some(self.ty(self.program.globals[global.0 as usize].ty)),
                            self.ty(value.ty),
                            value.span,
                        );
                        if self.contains_builder(self.ty(value.ty)) {
                            self.error(
                                "ephemeral builders cannot be stored in globals",
                                value.span,
                            );
                        }
                        continues = self.expression(value, state, result, Usage::Move);
                    }
                    if continues && let Some(commit) = commit {
                        continues = self.expression(commit, state, result, Usage::Move);
                    }
                    continues
                }
                HirStmtKind::Assign { target, value } => {
                    self.place(target, state, statement.span);
                    self.boundary(self.place_type(target), self.ty(value.ty), value.span);
                    if matches!(target, HirPlace::Member { .. } | HirPlace::Global(_))
                        && self.contains_builder(self.ty(value.ty))
                    {
                        self.error(
                            "ephemeral builders cannot escape into fields or globals",
                            value.span,
                        );
                    }
                    // A builder can move to a fresh local, but assignment cannot
                    // revive an already-consumed owner or install an alias.
                    if let HirPlace::Local(local) = target
                        && self.is_builder(self.local_type(*local))
                    {
                        self.error("ephemeral builder bindings cannot be reassigned; consume and return a builder in one expression", statement.span);
                    }
                    self.expression(value, state, result, Usage::Move)
                }
                HirStmtKind::Expr(value) => {
                    let is_returned_tail = index + 1 == block.statements.len()
                        && tail.is_some_and(|expected| expected == self.ty(value.ty));
                    if index + 1 == block.statements.len() && tail.is_some() {
                        self.boundary(tail, self.ty(value.ty), value.span);
                    }
                    let continues = self.expression(value, state, result, Usage::Move);
                    if !is_returned_tail
                        && let Some(msg) = self.must_consume_message(self.ty(value.ty))
                    {
                        self.error(msg, value.span);
                    }
                    continues
                }
                HirStmtKind::If {
                    condition,
                    then_block,
                    else_block,
                } => {
                    if !self.expression(condition, state, result, Usage::Move) {
                        return false;
                    }
                    self.branches(then_block, else_block, state, result, None, statement.span)
                }
                HirStmtKind::While { condition, body } => {
                    let incoming = state.clone();
                    if !self.expression(condition, state, result, Usage::Move) {
                        return false;
                    }
                    let mut body_state = state.clone();
                    let body_continues = self.block(body, &mut body_state, result, None);
                    let always_false = matches!(
                        condition.kind,
                        HirExprKind::Literal(super::HirLiteral::Bool(false))
                    );
                    let flow = body.flow(&self.program.types);
                    if (body_continues || flow.continues) && !always_false {
                        if incoming
                            .owned
                            .iter()
                            .any(|id| !incoming.moved.contains(id) && body_state.moved.contains(id))
                        {
                            self.error("a loop may consume an ephemeral builder more than once; create a fresh builder inside each iteration", statement.span);
                        }
                        state.merge(body_state);
                    }
                    !matches!(
                        condition.kind,
                        HirExprKind::Literal(super::HirLiteral::Bool(true))
                    ) || flow.breaks
                }
                HirStmtKind::Break | HirStmtKind::Continue => false,
            };
            if !continues {
                return false;
            }
        }
        true
    }

    fn branches(
        &mut self,
        then_block: &HirBlock<'hir>,
        else_block: Option<&HirBlock<'hir>>,
        state: &mut State,
        result: Option<&'a ScriptType>,
        tail: Option<&'a ScriptType>,
        span: Span,
    ) -> bool {
        let mut then_state = state.clone();
        let then_continues = self.block(then_block, &mut then_state, result, tail);
        let mut else_state = state.clone();
        let else_continues = else_block
            .is_none_or(|block| self.block(block, &mut else_state, result, tail));
        match (then_continues, else_continues) {
            (true, true) => {
                for &id in &state.owned {
                    if !state.moved.contains(&id)
                        && then_state.moved.contains(&id) != else_state.moved.contains(&id)
                        && let Some(msg) = self.must_consume_message(self.local_type(id))
                    {
                        self.error(msg, span);
                    }
                }
                then_state.merge(else_state);
                *state = then_state;
            }
            (true, false) => *state = then_state,
            (false, true) => *state = else_state,
            (false, false) => return false,
        }
        true
    }

    fn place_type(&self, place: &HirPlace<'hir>) -> Option<&'a ScriptType> {
        match place {
            HirPlace::Local(local) => Some(self.local_type(*local)),
            HirPlace::Global(global) => Some(self.ty(self.program.globals[global.0 as usize].ty)),
            HirPlace::Member { object, member } => {
                let name = self.program.symbols.resolve(*member)?;
                match self.place_type(object)? {
                    ScriptType::Record(fields)
                    | ScriptType::PartialRecord(fields)
                    | ScriptType::Struct { fields, .. } => fields.get(name),
                    _ => None,
                }
            }
        }
    }

    fn place(&mut self, place: &HirPlace<'hir>, state: &mut State, span: Span) {
        match place {
            HirPlace::Local(local) => self.use_local(*local, state, Usage::Borrow, span),
            HirPlace::Global(global) => {
                if self.contains_builder(self.ty(self.program.globals[global.0 as usize].ty)) {
                    self.error("ephemeral builders cannot be stored in globals", span);
                }
            }
            HirPlace::Member { object, .. } => self.place(object, state, span),
        }
    }

    fn expected_argument(
        &self,
        function: ResolvedFunction,
        callee: &HirExpr<'hir>,
        index: usize,
    ) -> Option<&'a ScriptType> {
        match function {
            ResolvedFunction::User(id) => self
                .program
                .functions
                .get(id.0 as usize)
                .and_then(|function| function.parameters.get(index))
                .map(|local| self.local_type(*local)),
            ResolvedFunction::Builtin(id) => self.manifest?.signature(id).and_then(|signature| {
                signature
                    .parameters
                    .get(index)
                    .or(signature.variadic.as_ref())
            }),
            ResolvedFunction::External(symbol) => {
                self.external.get(&symbol).and_then(|signature| {
                    signature
                        .parameters
                        .get(index)
                        .or(signature.variadic.as_ref())
                })
            }
            ResolvedFunction::Dynamic => match self.ty(callee.ty) {
                ScriptType::Callable {
                    contexts,
                    receiver,
                    parameters,
                    ..
                } => {
                    let mut idx = index;
                    if let Some(receiver) = receiver {
                        if idx == 0 {
                            return Some(receiver);
                        }
                        idx -= 1;
                    }
                    if idx < contexts.len() {
                        Some(&contexts[idx])
                    } else {
                        parameters.get(idx - contexts.len())
                    }
                }
                _ => None,
            },
        }
    }

    fn declared_result(
        &self,
        function: ResolvedFunction,
        callee: &HirExpr<'hir>,
    ) -> Option<&'a ScriptType> {
        match function {
            ResolvedFunction::User(id) => self
                .program
                .functions
                .get(id.0 as usize)
                .map(|function| self.ty(function.result)),
            ResolvedFunction::Builtin(id) => self
                .manifest?
                .signature(id)
                .map(|signature| &signature.result),
            ResolvedFunction::External(symbol) => self
                .external
                .get(&symbol)
                .map(|signature| &signature.result),
            ResolvedFunction::Dynamic => match self.ty(callee.ty) {
                ScriptType::Callable { result, .. } => Some(result),
                _ => None,
            },
        }
    }

    /// A receiverless selector may share its namespace with a native factory.
    /// That root names the namespace here; it is not a builder-producing
    /// callable passed to the selector. Values and bound methods still cross
    /// the normal receiver boundary.
    fn native_factory_namespace(
        &self,
        builtin: crate::BuiltinId,
        object: &HirExpr<'hir>,
        member: SymbolId,
    ) -> bool {
        let HirExprKind::Builtin(root) = object.kind else {
            return false;
        };
        let Some(manifest) = self.manifest else {
            return false;
        };
        let Some(canonical) = manifest.callable_name(builtin) else {
            return false;
        };
        let Some((owner, name)) = canonical.rsplit_once('.') else {
            return false;
        };
        manifest
            .signature(builtin)
            .is_some_and(|signature| signature.receiver.is_none())
            && self.program.symbols.resolve(member) == Some(name)
            && manifest.resolve(owner) == Some(root)
            && manifest.resolve_selector(owner, name) == Some(builtin)
    }

    fn closure(
        &mut self,
        body: &HirBlock<'hir>,
        parameters: &[HirLocalId],
        ty: &'a ScriptType,
        span: Span,
    ) {
        let result = match ty {
            ScriptType::Callable { result, .. } => {
                Some(result.as_ref())
            }
            // An untyped Function still must not erase a builder tail value.
            _ => Some(&ScriptType::Any),
        };
        if result.is_some_and(|ty| self.contains_builder(ty)) {
            self.error(
                "a closure or binding cannot return an ephemeral builder",
                span,
            );
        }
        let mut state = State::default();
        state.owned.extend(parameters.iter().copied());
        self.block(body, &mut state, result, result);
    }

    fn expression(
        &mut self,
        expression: &HirExpr<'hir>,
        state: &mut State,
        result: Option<&'a ScriptType>,
        usage: Usage,
    ) -> bool {
        let ty = self.ty(expression.ty);
        if self.contains_builder(ty) && !self.is_builder(ty) {
            self.error("ephemeral builders cannot be stored in containers, options, bindings, or callable values", expression.span);
        }
        let continues = match expression.kind {
            HirExprKind::Local(local) => {
                self.use_local(local, state, usage, expression.span);
                true
            }
            HirExprKind::Global(_) => {
                if self.contains_builder(ty) {
                    self.error(
                        "ephemeral builders cannot be stored in globals",
                        expression.span,
                    );
                }
                true
            }
            HirExprKind::Literal(_)
            | HirExprKind::Function(_)
            | HirExprKind::Builtin(_)
            | HirExprKind::Selector(_)
            | HirExprKind::Symbol(_)
            | HirExprKind::Unresolved(_) => true,
            HirExprKind::GuardNever(value) => {
                self.expression(value, state, result, Usage::Move);
                false
            }
            HirExprKind::UnaryMinus(value) | HirExprKind::NonNull(value) => {
                self.expression(value, state, result, usage)
            }
            HirExprKind::OptionalSome(value) => {
                self.no_stored_builder(value);
                self.expression(value, state, result, Usage::Move)
            }
            HirExprKind::Intrinsic { argument, .. } => {
                if self.contains_builder(self.ty(argument.ty)) {
                    self.error(
                        "an ephemeral builder cannot cross an intrinsic or erased Any boundary",
                        argument.span,
                    );
                }
                self.expression(argument, state, result, Usage::Move)
            }
            HirExprKind::BinaryIntrinsic { left, right, .. } => {
                for operand in [left, right] {
                    if self.contains_builder(self.ty(operand.ty)) {
                        self.error(
                            "an ephemeral builder cannot cross an intrinsic or erased Any boundary",
                            operand.span,
                        );
                    }
                }
                self.expression(left, state, result, Usage::Move);
                self.expression(right, state, result, Usage::Move)
            }
            HirExprKind::Member { object, member, .. } => {
                // A projection borrows the owner; a native method call instead
                // consumes its receiver in the Call arm below. Even an Any-typed
                // method reference must not hide a bound builder receiver.
                if self.is_builder(self.ty(object.ty)) {
                    let is_field = self.program.symbols.resolve(member).is_some_and(|name| {
                        match self.ty(object.ty) {
                            ScriptType::Struct { fields, .. }
                            | ScriptType::Record(fields)
                            | ScriptType::PartialRecord(fields) => fields.contains_key(name),
                            _ => false,
                        }
                    });
                    if !is_field {
                        self.error(
                            "an ephemeral builder cannot be captured in a bound callable",
                            expression.span,
                        );
                    }
                }
                self.expression(object, state, result, Usage::Borrow)
            }
            HirExprKind::TupleIndex { object, .. } => {
                self.expression(object, state, result, Usage::Borrow)
            }
            HirExprKind::Cast {
                value,
                target,
                mode,
            } => {
                let source = self.ty(value.ty);
                if mode.is_type_test() {
                    if self.contains_builder(source) || self.contains_builder(target) {
                        self.error(
                            "ephemeral builders cannot be tested with `is`",
                            expression.span,
                        );
                    }
                    self.expression(value, state, result, Usage::Borrow)
                } else {
                    if (self.contains_builder(source) || self.contains_builder(target))
                        && !(self.is_builder(source)
                            && source == target
                            && mode == crate::CastMode::Static)
                    {
                        self.error("ephemeral builders cannot be erased by casts or recovered by dynamic casts", expression.span);
                    }
                    self.expression(value, state, result, usage)
                }
            }
            HirExprKind::AutoOp { value, .. } => {
                if let Some(value) = value {
                    self.expression(value, state, result, usage)
                } else {
                    true
                }
            }
            HirExprKind::Call {
                type_bindings,
                callee,
                arguments,
                function,
            } => {
                if type_bindings
                    .iter()
                    .any(|(_, ty)| self.contains_builder(self.ty(*ty)))
                {
                    self.error(
                        "ephemeral builders cannot be passed through generic type parameters",
                        expression.span,
                    );
                }
                self.boundary(self.declared_result(function, callee), ty, expression.span);
                // Script receivers already occur in `arguments`. Native receivers
                // occur only in the Member callee. Never traverse both shapes.
                if let ResolvedFunction::Builtin(id) = function {
                    if let HirExprKind::Member { object, member, .. } = callee.kind {
                        let expected = self
                            .manifest
                            .and_then(|manifest| manifest.signature(id))
                            .and_then(|signature| signature.receiver.as_ref());
                        if expected.is_some() || !self.native_factory_namespace(id, object, member)
                        {
                            self.boundary(expected, self.ty(object.ty), object.span);
                            if !self.expression(object, state, result, Usage::Move) {
                                return false;
                            }
                        }
                    }
                } else if function == ResolvedFunction::Dynamic {
                    if !self.expression(callee, state, result, Usage::Move) {
                        return false;
                    }
                }
                for (index, argument) in arguments.iter().enumerate() {
                    self.boundary(
                        self.expected_argument(function, callee, index),
                        self.ty(argument.value.ty),
                        argument.span,
                    );
                    if !self.expression(argument.value, state, result, Usage::Move) {
                        return false;
                    }
                }
                true
            }
            HirExprKind::Tuple(values)
            | HirExprKind::List(values)
            | HirExprKind::JoinStrings(values) => {
                for value in values {
                    self.no_stored_builder(value);
                    if !self.expression(value, state, result, Usage::Move) {
                        return false;
                    }
                }
                true
            }
            HirExprKind::Variant { values, .. } => {
                for value in values {
                    self.no_stored_builder(value);
                    if !self.expression(value, state, result, Usage::Move) {
                        return false;
                    }
                }
                true
            }
            HirExprKind::Map { fields, .. } => {
                for (_, value) in fields {
                    self.no_stored_builder(value);
                    if !self.expression(value, state, result, Usage::Move) {
                        return false;
                    }
                }
                true
            }
            HirExprKind::TextTemplate { captures, .. } => {
                for (_, value) in captures {
                    if !self.expression(value, state, result, Usage::Borrow) {
                        return false;
                    }
                }
                true
            }
            HirExprKind::Lambda {
                parameters, body, ..
            } => {
                self.closure(body, parameters, ty, expression.span);
                true
            }
            HirExprKind::Block(body) => {
                self.closure(body, &[], ty, expression.span);
                true
            }
            HirExprKind::If { condition, then_block, else_block } => {
                self.expression(condition, state, result, Usage::Move)
                    && self.branches(then_block, Some(else_block), state, result, Some(ty), expression.span)
            }
            HirExprKind::When { value, arms, .. } => {
                if !self.expression(value, state, result, Usage::Move) {
                    return false;
                }
                let mut continuing: Option<State> = None;
                for arm in arms {
                    let mut branch = state.clone();
                    branch.owned.extend(arm.bindings.iter().copied());
                    if self.block(arm.body, &mut branch, result, Some(ty)) {
                        if let Some(continuing) = &mut continuing {
                            continuing.merge(branch);
                        } else {
                            continuing = Some(branch);
                        }
                    }
                }
                if let Some(continuing) = continuing {
                    *state = continuing;
                    true
                } else {
                    false
                }
            }
            HirExprKind::Binary { left, op, right } => {
                if !self.expression(left, state, result, Usage::Move) {
                    return false;
                }
                if matches!(op, crate::BinaryOp::And | crate::BinaryOp::Or) {
                    let mut branch = state.clone();
                    if self.expression(right, &mut branch, result, Usage::Move) {
                        state.merge(branch);
                    }
                    true
                } else {
                    self.expression(right, state, result, Usage::Move)
                }
            }
        };
        continues && ty != &ScriptType::Never
    }

    fn no_stored_builder(&mut self, expression: &HirExpr<'hir>) {
        if self.contains_builder(self.ty(expression.ty)) {
            self.error("ephemeral builders cannot escape into containers, fields, or options, including erased element types", expression.span);
        }
    }
}

#[cfg(test)]
mod tests {
    const PRELUDE: &str = r#"
        struct Builder { value: Int }
        struct Operation { value: Int }
        @:statementCommit
        fn commit(builder: Builder) -> Operation {
            Operation.{ value: builder.value + builder.value }
        }
        extend Builder { fn time(self) -> Builder { self } }
        fn make() -> Builder { Builder.{ value: 1 } }
    "#;

    fn compile(source: &str) -> Result<crate::Bytecode, Vec<crate::CompileError>> {
        let source = format!("{PRELUDE}\n{source}");
        let syntax = crate::parse_program(&source).expect("lifecycle fixture parses");
        crate::compile_with_manifest(
            &syntax,
            0,
            &crate::BuiltinManifest::new(Vec::<(String, crate::BuiltinId)>::new()),
        )
    }

    fn rejects(source: &str) {
        let errors = compile(source).expect_err("ephemeral builder misuse must fail");
        assert!(
            errors
                .iter()
                .any(|error| error.message.contains("ephemeral builder")),
            "{source}: {errors:?}"
        );
    }

    #[test]
    fn concrete_factories_fluent_helpers_and_returned_branches_work() {
        compile(
            r#"
            fn fluent(builder: Builder) -> Builder { builder.time() }
            fn choose(builder: Builder, first: Bool) -> Builder {
                if first { return builder.time() }
                builder.time()
            }
            enum Choice { first, second }
            fn select(builder: Builder, choice: Choice) -> Builder {
                when choice {
                    .first -> builder.time()
                    .second -> builder.time()
                }
            }
            fn selectReturning(builder: Builder, choice: Choice) -> Builder {
                when choice {
                    .first -> { return builder.time() }
                    .second -> 0
                }
                builder.time()
            }
            let operation: Operation = choose(fluent(make()), true).time()
            let selected: Operation = select(make(), .first)
            let returning: Operation = selectReturning(make(), .second)
        "#,
        )
        .expect("single-owner factories and mutually exclusive paths compile");
    }

    #[test]
    fn consuming_calls_moves_and_loops_reject_reuse() {
        for source in [
            "fn misuse(b: Builder) { b.time(); b.time() }",
            "fn pair(a: Builder, b: Builder) {}\nfn misuse(b: Builder) { pair(b, b) }",
            "fn misuse(b: Builder) { let alias = b; b.time() }",
            "fn misuse(b: Builder, flag: Bool) { if flag { b.time() }; b.time() }",
            "fn misuse(b: Builder, flag: Bool) { while flag { b.time() } }",
            "fn misuse(b: Builder) { var alias = b; alias = b }",
        ] {
            rejects(source);
        }
    }

    #[test]
    fn erased_and_generic_boundaries_cannot_hide_builders() {
        for source in [
            "fn misuse(b: Builder) -> Any { b }",
            "fn erased(value: Any) {}\nfn misuse(b: Builder) { erased(b) }",
            "fn misuse(b: Builder) -> Any { b as Any }",
            "fn misuse(value: Any) -> Builder { value as! Builder }",
            "fn identity<T>(value: T) -> T { value }\nidentity(make())",
            "let factory = make",
        ] {
            rejects(source);
        }
    }

    #[test]
    fn containers_fields_options_and_captures_cannot_escape() {
        for source in [
            "fn misuse(b: Builder) { let values: List<Any> = [b] }",
            "fn misuse(b: Builder) { let values = (b, 1) }",
            "fn misuse(b: Builder) { let fields = .{ hidden: b } }",
            "struct Holder { hidden: Any }\nfn misuse(b: Builder) { Holder.{ hidden: b } }",
            "fn misuse(b: Builder) { let option = .some(b) }",
            "fn misuse(b: Builder) { let closure = { b.value } }",
            "fn misuse(b: Builder) { let closure = { ignored: Int -> b.value } }",
            "fn misuse(b: Builder) { let closure = { make() } }",
        ] {
            rejects(source);
        }
    }

    #[test]
    fn commit_results_and_global_builder_storage_are_rejected() {
        rejects("global var raw: Builder\nfn misuse() { raw.time() }");
        rejects(
            r#"
            struct OtherBuilder { value: Int }
            @:statementCommit fn commitOther(value: OtherBuilder) -> Builder { make() }
        "#,
        );
    }
}

#[cfg(test)]
mod native_tests;
