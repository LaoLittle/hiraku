//! The compiler-only operations available to the script standard library.
//! Public conveniences are ordinary HKS functions, not compiler name checks.
use crate::ScriptType;

/// Operator spelling is a language protocol, not an embedding capability.
pub fn binary_protocol(op: crate::BinaryOp) -> Option<(&'static str, &'static str)> {
    use crate::BinaryOp::*;
    Some(match op {
        Add => ("Add", "add"),
        Subtract => ("Subtract", "subtract"),
        Multiply => ("Multiply", "multiply"),
        Divide => ("Divide", "divide"),
        Remainder => ("Remainder", "remainder"),
        Equal => ("Equal", "equal"),
        NotEqual => ("NotEqual", "notEqual"),
        Less => ("Less", "less"),
        LessEqual => ("LessEqual", "lessEqual"),
        Greater => ("Greater", "greater"),
        GreaterEqual => ("GreaterEqual", "greaterEqual"),
        Colon => ("Colon", "colon"),
        And | Or => return None,
    })
}

pub fn binary(name: &str) -> Option<(crate::BinaryOp, ScriptType, ScriptType, ScriptType)> {
    let suffix = name.strip_prefix("intrinsics.")?;
    let (owner, operation) = suffix.split_once('.')?;
    let ty = match owner {
        "int" => ScriptType::Int,
        "uint" => ScriptType::UInt,
        "float" => ScriptType::Float,
        "duration" => ScriptType::Duration,
        "string" => ScriptType::String,
        "bool" => ScriptType::Bool,
        _ => return None,
    };
    use crate::BinaryOp::*;
    let mixed = match (owner, operation) {
        ("duration", "multiplyInt") => Some((Multiply, ScriptType::Int)),
        ("duration", "multiplyUInt") => Some((Multiply, ScriptType::UInt)),
        ("duration", "multiplyFloat") => Some((Multiply, ScriptType::Float)),
        ("duration", "divideInt") => Some((Divide, ScriptType::Int)),
        ("duration", "divideUInt") => Some((Divide, ScriptType::UInt)),
        ("duration", "divideFloat") => Some((Divide, ScriptType::Float)),
        ("int" | "uint" | "float", "multiplyDuration") => Some((Multiply, ScriptType::Duration)),
        _ => None,
    };
    if let Some((op, right)) = mixed {
        return Some((op, ty, right, ScriptType::Duration));
    }
    let op = match operation {
        "add" => Add,
        "subtract" => Subtract,
        "multiply" => Multiply,
        "divide" => Divide,
        "remainder" => Remainder,
        "equal" => Equal,
        "notEqual" => NotEqual,
        "less" => Less,
        "lessEqual" => LessEqual,
        "greater" => Greater,
        "greaterEqual" => GreaterEqual,
        _ => return None,
    };
    let comparison = matches!(
        op,
        Equal | NotEqual | Less | LessEqual | Greater | GreaterEqual
    );
    if ty == ScriptType::Bool && !matches!(op, Equal | NotEqual) {
        return None;
    }
    if ty == ScriptType::String && !matches!(op, Add | Equal | NotEqual) {
        return None;
    }
    if ty == ScriptType::Duration && matches!(op, Multiply | Remainder) {
        return None;
    }
    let result = if comparison {
        ScriptType::Bool
    } else if ty == ScriptType::Duration && op == Divide {
        ScriptType::Float
    } else {
        ty.clone()
    };
    Some((op, ty.clone(), ty, result))
}

pub fn auto_op(name: &str) -> Option<crate::AutoOp> {
    match name {
        "intrinsics.default" => Some(crate::AutoOp::Default),
        "intrinsics.serialize" => Some(crate::AutoOp::Serialize),
        "intrinsics.deserialize" => Some(crate::AutoOp::Deserialize),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Intrinsic {
    Negate,
    Not,
    Panic,
    FloatToInt,
    IntToFloat,
    ValueToString,
    /// `f"{value:spec}"`: render a scalar with a validated format specifier.
    FormatValue(crate::format_spec::FormatSpec),
    /// Render any runtime value (including heap-allocated aggregates) for test diagnostics.
    FormatDebug,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinaryIntrinsic {
    /// Deep structural equality across all runtime values, chasing `ObjectHeap` handles.
    StructuralEqual,
    /// `String.contains(needle)`: whether `left` contains `right` as a UTF-8 substring.
    StringContains,
    /// `String.startsWith(prefix)`: whether `left` starts with `right`.
    StringStartsWith,
    /// `String.endsWith(suffix)`: whether `left` ends with `right`.
    StringEndsWith,
}

pub struct IntrinsicDefinition {
    pub name: &'static str,
    pub operation: Intrinsic,
    pub parameter: ScriptType,
    pub result: ScriptType,
}

pub struct BinaryIntrinsicDefinition {
    pub name: &'static str,
    pub operation: BinaryIntrinsic,
    pub left: ScriptType,
    pub right: ScriptType,
    pub result: ScriptType,
}

pub static DEFINITIONS: &[IntrinsicDefinition] = &[
    IntrinsicDefinition {
        name: "intrinsics.int.negate",
        operation: Intrinsic::Negate,
        parameter: ScriptType::Int,
        result: ScriptType::Int,
    },
    IntrinsicDefinition {
        name: "intrinsics.float.negate",
        operation: Intrinsic::Negate,
        parameter: ScriptType::Float,
        result: ScriptType::Float,
    },
    IntrinsicDefinition {
        name: "intrinsics.duration.negate",
        operation: Intrinsic::Negate,
        parameter: ScriptType::Duration,
        result: ScriptType::Duration,
    },
    IntrinsicDefinition {
        name: "intrinsics.bool.not",
        operation: Intrinsic::Not,
        parameter: ScriptType::Bool,
        result: ScriptType::Bool,
    },
    IntrinsicDefinition {
        name: "intrinsics.toString",
        operation: Intrinsic::ValueToString,
        parameter: ScriptType::Any,
        result: ScriptType::String,
    },
    IntrinsicDefinition {
        name: "intrinsics.intToFloat",
        operation: Intrinsic::IntToFloat,
        parameter: ScriptType::Int,
        result: ScriptType::Float,
    },
    IntrinsicDefinition {
        name: "intrinsics.panic",
        operation: Intrinsic::Panic,
        parameter: ScriptType::String,
        result: ScriptType::Never,
    },
    IntrinsicDefinition {
        name: "intrinsics.floatToInt",
        operation: Intrinsic::FloatToInt,
        parameter: ScriptType::Float,
        result: ScriptType::Int,
    },
    IntrinsicDefinition {
        name: "intrinsics.testing.format",
        operation: Intrinsic::FormatDebug,
        parameter: ScriptType::Any,
        result: ScriptType::String,
    },
];

pub static BINARY_DEFINITIONS: &[BinaryIntrinsicDefinition] = &[
    BinaryIntrinsicDefinition {
        name: "intrinsics.testing.equals",
        operation: BinaryIntrinsic::StructuralEqual,
        left: ScriptType::Any,
        right: ScriptType::Any,
        result: ScriptType::Bool,
    },
    BinaryIntrinsicDefinition {
        name: "intrinsics.string.contains",
        operation: BinaryIntrinsic::StringContains,
        left: ScriptType::String,
        right: ScriptType::String,
        result: ScriptType::Bool,
    },
    BinaryIntrinsicDefinition {
        name: "intrinsics.string.startsWith",
        operation: BinaryIntrinsic::StringStartsWith,
        left: ScriptType::String,
        right: ScriptType::String,
        result: ScriptType::Bool,
    },
    BinaryIntrinsicDefinition {
        name: "intrinsics.string.endsWith",
        operation: BinaryIntrinsic::StringEndsWith,
        left: ScriptType::String,
        right: ScriptType::String,
        result: ScriptType::Bool,
    },
];

pub fn resolve(name: &str) -> Option<&'static IntrinsicDefinition> {
    DEFINITIONS
        .iter()
        .find(|definition| definition.name == name)
}

pub fn resolve_binary(name: &str) -> Option<&'static BinaryIntrinsicDefinition> {
    BINARY_DEFINITIONS
        .iter()
        .find(|definition| definition.name == name)
}
