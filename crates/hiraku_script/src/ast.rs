//! Syntax tree produced by [`crate::parse`].

use crate::span::Span;

mod budget;
pub(crate) use budget::{admit_program, expression_work};

#[derive(Clone, Debug, PartialEq)]
pub struct Program {
    pub module: Option<ModuleDeclaration>,
    pub statements: Vec<Stmt>,
    pub warnings: Vec<SyntaxWarning>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleDeclaration {
    pub name: String,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyntaxWarning {
    pub message: String,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Attribute {
    pub name: String,
    pub name_span: Span,
    pub arguments: Vec<Argument>,
    /// Typed parameter list for `@:context(name: Type, ...)`.
    pub parameters: Vec<FunctionParameter>,
    pub span: Span,
}

impl Attribute {
    pub fn new(name: impl Into<String>, span: Span) -> Self {
        Self {
            name: name.into(),
            name_span: span,
            arguments: Vec::new(),
            parameters: Vec::new(),
            span,
        }
    }

    pub fn with_arguments(
        name: impl Into<String>,
        name_span: Span,
        arguments: Vec<Argument>,
        span: Span,
    ) -> Self {
        Self {
            name: name.into(),
            name_span,
            arguments,
            parameters: Vec::new(),
            span,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProtocolBound {
    pub parameter: String,
    pub protocol: TypeExpr,
}

/// Compiler-checked structural auto-protocol bound, carrying no runtime witness.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutoProtocolBound {
    pub parameter: String,
    pub protocol: String,
}

/// Built-in runtime operations driven by reified generic type arguments and auto protocols.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum AutoOp {
    Default,
    Serialize,
    Deserialize,
}

/// Explicit normalized evidence parameters, generated from source bounds.
#[derive(Clone, Debug, PartialEq)]
pub struct ProtocolWitness {
    pub parameter: String,
    pub protocol: String,
    pub method: String,
    pub parameters: Vec<TypeExpr>,
    pub result: TypeExpr,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Stmt {
    Return {
        value: Option<Expr>,
        span: Span,
    },
    Property {
        exported: bool,
        name: String,
        ty: TypeExpr,
        instance: bool,
        getter: Block,
        setter: Option<(String, Block)>,
        span: Span,
    },
    Extend {
        target: TypeExpr,
        protocol: Option<TypeExpr>,
        methods: Vec<Stmt>,
        span: Span,
    },
    Protocol {
        auto: bool,
        name: String,
        type_parameters: Vec<String>,
        associated_types: Vec<String>,
        associated_type_spans: Vec<Span>,
        methods: Vec<Stmt>,
        span: Span,
    },
    /// A nominal record declaration; unlike a transparent type alias its
    /// identity is the declaring module and name.
    Enum {
        attributes: Vec<Attribute>,
        exported: bool,
        name: String,
        type_parameters: Vec<String>,
        variants: Vec<EnumVariant>,
        span: Span,
    },
    Struct {
        attributes: Vec<Attribute>,
        exported: bool,
        name: String,
        type_parameters: Vec<String>,
        ty: TypeExpr,
        span: Span,
    },
    TypeAlias {
        exported: bool,
        name: String,
        type_parameters: Vec<String>,
        ty: TypeExpr,
        span: Span,
    },
    Function {
        /// Set only when the compiler injects its bundled standard library.
        /// Source syntax cannot request this capability.
        compiler_intrinsics: bool,
        attributes: Vec<Attribute>,
        /// Exported functions participate in runtime linking across scripts.
        exported: bool,
        name: String,
        type_parameters: Vec<String>,
        bounds: Vec<ProtocolBound>,
        auto_bounds: Vec<AutoProtocolBound>,
        witnesses: Vec<ProtocolWitness>,
        /// Compile-time context parameters from `@:context(name: Type, ...)`.
        context_parameters: Vec<FunctionParameter>,
        parameters: Vec<FunctionParameter>,
        return_type: Option<TypeExpr>,
        body: Block,
        span: Span,
    },
    Let {
        mutable: bool,
        name: String,
        type_annotation: Option<TypeExpr>,
        value: Expr,
        span: Span,
    },
    LetTuple {
        mutable: bool,
        pattern: TuplePattern,
        type_annotation: Option<TypeExpr>,
        value: Expr,
        span: Span,
    },
    LetDestructure {
        names: Vec<(String, Span)>,
        value: Expr,
        span: Span,
    },
    Global {
        mutable: bool,
        name: String,
        type_annotation: Option<TypeExpr>,
        value: Option<Expr>,
        span: Span,
    },
    Assign {
        target: Expr,
        value: Expr,
        span: Span,
    },
    Expr(Expr),
    While {
        condition: Expr,
        body: Block,
        span: Span,
    },
    WhileLet {
        clauses: Vec<IfLetClause>,
        body: Block,
        span: Span,
    },
    Break {
        span: Span,
    },
    Continue {
        span: Span,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum TuplePattern {
    Ident {
        name: String,
        mutable: bool,
        span: Span,
    },
    Wildcard(Span),
    Unit(Span),
    Tuple {
        elements: Vec<TuplePattern>,
        span: Span,
    },
}

impl TuplePattern {
    pub fn span(&self) -> Span {
        match self {
            Self::Ident { span, .. }
            | Self::Wildcard(span)
            | Self::Unit(span)
            | Self::Tuple { span, .. } => *span,
        }
    }

    /// Visits every bound identifier in source order with `(name, mutable, span)`.
    pub fn for_each_binding(&self, mut visit: impl FnMut(&str, bool, Span)) {
        let mut stack = vec![self];
        while let Some(pattern) = stack.pop() {
            match pattern {
                Self::Ident {
                    name,
                    mutable,
                    span,
                } => visit(name, *mutable, *span),
                Self::Wildcard(_) | Self::Unit(_) => {}
                Self::Tuple { elements, .. } => {
                    for element in elements.iter().rev() {
                        stack.push(element);
                    }
                }
            }
        }
    }
}

/// Recursive structural pattern used in `when` sub-patterns, `if let`, and `while let`.
#[derive(Clone, Debug, PartialEq)]
pub enum Pattern {
    Wildcard(Span),
    Binding {
        name: String,
        mutable: bool,
        span: Span,
    },
    Null(Span),
    Unit(Span),
    Bool(bool, Span),
    Int(i64, Span),
    String(String, Span),
    Tuple {
        elements: Vec<Pattern>,
        span: Span,
    },
    Variant {
        name: String,
        payload: Vec<Pattern>,
        span: Span,
    },
}

impl Pattern {
    pub fn span(&self) -> Span {
        match self {
            Self::Wildcard(span)
            | Self::Binding { span, .. }
            | Self::Null(span)
            | Self::Unit(span)
            | Self::Bool(_, span)
            | Self::Int(_, span)
            | Self::String(_, span)
            | Self::Tuple { span, .. }
            | Self::Variant { span, .. } => *span,
        }
    }

    /// Visits every bound identifier in source order with `(name, mutable, span)`.
    pub fn for_each_binding(&self, mut visit: impl FnMut(&str, bool, Span)) {
        let mut stack = vec![self];
        while let Some(pattern) = stack.pop() {
            match pattern {
                Self::Binding {
                    name,
                    mutable,
                    span,
                } => visit(name, *mutable, *span),
                Self::Wildcard(_)
                | Self::Null(_)
                | Self::Unit(_)
                | Self::Bool(_, _)
                | Self::Int(_, _)
                | Self::String(_, _) => {}
                Self::Tuple { elements, .. } => {
                    for element in elements.iter().rev() {
                        stack.push(element);
                    }
                }
                Self::Variant { payload, .. } => {
                    for sub in payload.iter().rev() {
                        stack.push(sub);
                    }
                }
            }
        }
    }

    /// Visits every enum variant name mentioned in this pattern in source order.
    pub fn for_each_variant_name(&self, mut visit: impl FnMut(&str)) {
        let mut stack = vec![self];
        while let Some(pattern) = stack.pop() {
            match pattern {
                Self::Variant { name, payload, .. } => {
                    visit(name);
                    for sub in payload.iter().rev() {
                        stack.push(sub);
                    }
                }
                Self::Tuple { elements, .. } => {
                    for element in elements.iter().rev() {
                        stack.push(element);
                    }
                }
                Self::Wildcard(_)
                | Self::Binding { .. }
                | Self::Null(_)
                | Self::Unit(_)
                | Self::Bool(_, _)
                | Self::Int(_, _)
                | Self::String(_, _) => {}
            }
        }
    }

    /// Returns `true` if this pattern is syntactically refutable (i.e. can fail to match
    /// a value of its subject type, such as `.variant(...)`, `null`, literals, or a tuple
    /// containing a refutable sub-pattern).
    pub fn is_refutable(&self) -> bool {
        let mut stack = vec![self];
        while let Some(pattern) = stack.pop() {
            match pattern {
                Self::Wildcard(_) | Self::Binding { .. } | Self::Unit(_) => {}
                Self::Null(_)
                | Self::Bool(_, _)
                | Self::Int(_, _)
                | Self::String(_, _)
                | Self::Variant { .. } => return true,
                Self::Tuple { elements, .. } => {
                    for element in elements {
                        stack.push(element);
                    }
                }
            }
        }
        false
    }
}

/// A single comma-separated clause in `if let` or `while let`.
#[derive(Clone, Debug, PartialEq)]
pub enum IfLetClause {
    /// Pattern binding clause: `let <pattern> = <value>`.
    Let {
        pattern: Pattern,
        value: Expr,
        span: Span,
    },
    /// Boolean guard condition clause: `<expr>`.
    Condition(Expr),
}

impl IfLetClause {
    pub fn span(&self) -> Span {
        match self {
            Self::Let { span, .. } => *span,
            Self::Condition(expr) => expr.span,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum WhenPattern {
    /// Enum variant pattern: `.variant` or `.variant(pat1, pat2, ...)`.
    Variant {
        name: String,
        payload: Vec<Pattern>,
    },
    /// Tuple pattern: `(pat1, pat2, ...)` or `(pat1,)`.
    Tuple {
        elements: Vec<Pattern>,
    },
    /// Runtime type-test pattern: `is Type`.
    Is {
        ty: TypeExpr,
    },
    /// Null literal pattern: `null` (matches `Optional::none` / `null`).
    Null,
    /// Catch-all arm: `else`.
    Else,
}

impl WhenPattern {
    /// Visits every bound identifier in source order with `(name, mutable, span)`.
    pub fn for_each_binding(&self, mut visit: impl FnMut(&str, bool, Span)) {
        match self {
            Self::Variant { payload, .. } => {
                for pat in payload {
                    pat.for_each_binding(&mut visit);
                }
            }
            Self::Tuple { elements } => {
                for pat in elements {
                    pat.for_each_binding(&mut visit);
                }
            }
            Self::Is { .. } | Self::Null | Self::Else => {}
        }
    }

    /// Visits every enum variant name mentioned in this pattern in source order.
    pub fn for_each_variant_name(&self, mut visit: impl FnMut(&str)) {
        match self {
            Self::Variant { name, payload } => {
                visit(name);
                for pat in payload {
                    pat.for_each_variant_name(&mut visit);
                }
            }
            Self::Tuple { elements } => {
                for pat in elements {
                    pat.for_each_variant_name(&mut visit);
                }
            }
            Self::Is { .. } | Self::Null | Self::Else => {}
        }
    }

    /// Returns the top-level variant name when this pattern is a `Variant` pattern.
    pub fn primary_variant_name(&self) -> Option<&str> {
        match self {
            Self::Variant { name, .. } => Some(name.as_str()),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct WhenArm {
    pub pattern: WhenPattern,
    pub guard: Option<Expr>,
    pub body: Block,
    pub span: Span,
}

impl WhenArm {
    /// Visits every bound identifier in this arm's pattern in source order.
    pub fn for_each_binding(&self, visit: impl FnMut(&str, bool, Span)) {
        self.pattern.for_each_binding(visit);
    }

    /// Returns the top-level variant name when this arm matches a variant pattern.
    pub fn primary_variant_name(&self) -> Option<&str> {
        self.pattern.primary_variant_name()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct EnumVariant {
    pub attributes: Vec<Attribute>,
    pub name: String,
    pub fields: Vec<TypeExpr>,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FunctionParameter {
    pub attributes: Vec<Attribute>,
    pub name: String,
    pub ty: Option<TypeExpr>,
    pub default: Option<Expr>,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TypeExpr {
    pub kind: TypeExprKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TypeExprKind {
    Unit,
    Tuple(Vec<TypeExpr>),
    Union(Vec<TypeExpr>),
    Function {
        contexts: Vec<TypeExpr>,
        receiver: Option<Box<TypeExpr>>,
        parameters: Vec<TypeExpr>,
        result: Box<TypeExpr>,
    },
    Named(String),
    /// A type member projection, independent of the spelling of its owner.
    Member {
        object: Box<TypeExpr>,
        name: String,
    },
    /// Compiler-generated conformance view, analogous to `<Owner as Protocol>`.
    /// Removed by type normalization; never represented in runtime values.
    Qualified {
        owner: Box<TypeExpr>,
        protocol: Box<TypeExpr>,
    },
    Applied {
        name: String,
        arguments: Vec<TypeExpr>,
    },
    Nullable(Box<TypeExpr>),
    List(Box<TypeExpr>),
    Record(Vec<TypeField>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct TypeField {
    pub attributes: Vec<Attribute>,
    pub name: String,
    pub ty: TypeExpr,
    pub default: Option<Expr>,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub statements: Vec<Stmt>,
    pub span: Span,
}

impl Block {
    pub fn tail_expression(&self) -> Option<&Expr> {
        match self.statements.last()? {
            Stmt::Expr(value) => Some(value),
            _ => None,
        }
    }
}

impl Stmt {
    /// Expressions directly owned by this statement, excluding nested blocks.
    pub fn visit_expressions<'a>(&'a self, mut visit: impl FnMut(&'a Expr)) {
        match self {
            Self::While { condition, .. } => visit(condition),
            Self::WhileLet { clauses, .. } => {
                for clause in clauses {
                    match clause {
                        IfLetClause::Let { value, .. } | IfLetClause::Condition(value) => {
                            visit(value)
                        }
                    }
                }
            }
            Self::Assign { target, value, .. } => {
                visit(target);
                visit(value);
            }
            Self::Let { value, .. }
            | Self::LetTuple { value, .. }
            | Self::LetDestructure { value, .. }
            | Self::Return { value: Some(value), .. }
            | Self::Global { value: Some(value), .. }
            | Self::Expr(value) => visit(value),
            _ => {}
        }
    }

    /// Visit the immediately nested lexical blocks, including ones inside
    /// operands, in source order. The visitor decides whether to descend into
    /// the block's statements. Functions and lambdas also supply parameters.
    pub fn visit_blocks<'a>(&'a self, mut visit: impl FnMut(&'a Block, &'a [FunctionParameter])) {
        self.visit_expressions(|expr| expr.visit_blocks(&mut visit));
        match self {
            Self::Function { parameters, body, .. } => visit(body, parameters),
            Self::Property { getter, setter, .. } => {
                visit(getter, &[]);
                if let Some((_, body)) = setter {
                    visit(body, &[]);
                }
            }
            Self::While { body, .. } | Self::WhileLet { body, .. } => visit(body, &[]),
            _ => {}
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

impl Expr {
    /// Immediate operands in evaluation order. Branch bodies and closures
    /// have their own scope and are available through `Stmt::visit_blocks`.
    pub fn visit_operands<'a>(&'a self, mut visit: impl FnMut(&'a Expr)) {
        match &self.kind {
            ExprKind::String { interpolations, .. } => {
                for expression in interpolations {
                    visit(expression);
                }
            }
            ExprKind::If { condition, .. } => visit(condition),
            ExprKind::IfLet { clauses, .. } => {
                for clause in clauses {
                    match clause {
                        IfLetClause::Let { value, .. } | IfLetClause::Condition(value) => {
                            visit(value)
                        }
                    }
                }
            }
            ExprKind::When { value, .. } => visit(value),
            ExprKind::Call { callee, arguments, .. } => {
                visit(callee);
                for arg in arguments {
                    visit(&arg.value);
                }
            }
            ExprKind::Member { object, .. }
            | ExprKind::SafeMember { object, .. }
            | ExprKind::TupleIndex { object, .. }
            | ExprKind::UnaryMinus(object)
            | ExprKind::Not(object)
            | ExprKind::NonNull(object)
            | ExprKind::Cast { value: object, .. } => visit(object),
            ExprKind::Elvis { value: left, fallback: right }
            | ExprKind::Binary { left, right, .. } => {
                visit(left);
                visit(right);
            }
            ExprKind::Tuple(items) | ExprKind::List(items) => {
                for item in items {
                    visit(item);
                }
            }
            ExprKind::StructLiteral(fields) | ExprKind::TypedStructLiteral { fields, .. } => {
                for field in fields {
                    visit(&field.value);
                }
            }
            _ => {}
        }
    }

    fn visit_blocks<'a>(&'a self, visit: &mut impl FnMut(&'a Block, &'a [FunctionParameter])) {
        self.visit_operands(|operand| operand.visit_blocks(visit));
        match &self.kind {
            ExprKind::If { then_block, else_block, .. }
            | ExprKind::IfLet { then_block, else_block, .. } => {
                visit(then_block, &[]);
                if let Some(block) = else_block {
                    visit(block, &[]);
                }
            }
            ExprKind::When { arms, .. } => {
                for arm in arms {
                    if let Some(guard) = &arm.guard {
                        guard.visit_blocks(visit);
                    }
                    visit(&arm.body, &[]);
                }
            }
            ExprKind::Lambda { parameters, body } => visit(body, parameters),
            ExprKind::Block(block) | ExprKind::Call { trailing_block: Some(block), .. } => {
                visit(block, &[]);
            }
            _ => {}
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ModuleAnchor {
    Local,
    Root,
    Super,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ExprKind {
    ModuleRef {
        anchor: ModuleAnchor,
        name: Option<String>,
    },
    ModuleValue(String),
    /// The enclosing context determines whether the branches produce a value.
    /// An `else if` is an else block containing just the nested conditional.
    If {
        condition: Box<Expr>,
        then_block: Block,
        else_block: Option<Block>,
    },
    IfLet {
        clauses: Vec<IfLetClause>,
        then_block: Block,
        else_block: Option<Block>,
    },
    When {
        value: Box<Expr>,
        arms: Vec<WhenArm>,
    },
    Unit,
    Null,
    Ellipsis,
    Ident(String),
    Symbol(String),
    Bool(bool),
    Integer(u64),
    /// Exact nanoseconds; the positive 2^63 magnitude is only valid under unary minus.
    Duration(i128),
    Number {
        value: f64,
        unit: NumberUnit,
    },
    /// A string literal. Ordinary `"..."` / `'...'` / `"""..."""` strings are
    /// pure static literals (and in a `TextTemplate` position denote
    /// translatable rich text whose `#env.path` reads are listed in `env`).
    /// Format strings `f"..."` / `f"""..."""` populate `interpolations`.
    String {
        value: String,
        env: Vec<EnvReference>,
        /// One parsed expression per interpolation segment in a format string,
        /// in source order. Always empty for ordinary static string literals.
        interpolations: Vec<Expr>,
    },
    UnaryMinus(Box<Expr>),
    Not(Box<Expr>),
    Member {
        object: Box<Expr>,
        name: String,
    },
    SafeMember {
        object: Box<Expr>,
        name: String,
    },
    TupleIndex {
        object: Box<Expr>,
        index: u32,
        safe: bool,
    },
    Elvis {
        value: Box<Expr>,
        fallback: Box<Expr>,
    },
    NonNull(Box<Expr>),
    Cast {
        value: Box<Expr>,
        ty: TypeExpr,
        mode: CastMode,
    },
    Call {
        callee: Box<Expr>,
        type_arguments: Vec<TypeExpr>,
        arguments: Vec<Argument>,
        trailing_block: Option<Block>,
    },
    Tuple(Vec<Expr>),
    List(Vec<Expr>),
    /// A structural object literal. Its type is anonymous unless a target type
    /// context supplies a nominal struct or `Map<String, V>`.
    StructLiteral(Vec<MapField>),
    TypedStructLiteral {
        type_name: String,
        fields: Vec<MapField>,
    },
    Lambda {
        parameters: Vec<FunctionParameter>,
        body: Block,
    },
    Block(Block),
    Binary {
        left: Box<Expr>,
        op: BinaryOp,
        right: Box<Expr>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CastMode {
    /// A cast whose validity must be proven from static types.
    Static,
    /// A checked runtime cast which produces `Optional<T>`.
    Optional,
    /// A checked runtime cast which raises an error on failure.
    Forced,
    /// A checked non-coercing runtime type test producing `Bool` (`value is Type`).
    Is,
    /// A negated checked non-coercing runtime type test producing `Bool` (`value !is Type`).
    IsNot,
}

impl CastMode {
    pub const fn is_type_test(self) -> bool {
        matches!(self, Self::Is | Self::IsNot)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum BinaryOp {
    And,
    Or,
    Add,
    Subtract,
    Multiply,
    Divide,
    Remainder,
    Equal,
    NotEqual,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    Colon,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NumberUnit {
    Scalar,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Argument {
    pub label: Option<String>,
    pub value: Expr,
    pub span: Span,
    pub trailing: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MapField {
    pub name: String,
    pub value: Expr,
    pub span: Span,
}

/// A lexical `env.a.b` candidate in a string literal and the ordinary read it
/// denotes (`a.b`). Module resolution rewrites `value`, never the text.
#[derive(Clone, Debug, PartialEq)]
pub struct EnvReference {
    pub path: String,
    pub value: Expr,
}
