"""Translate the numeric subset of NScripter comparisons and branch actions."""
from __future__ import annotations

import re
from collections.abc import Collection, Mapping

from .schema import IROp, Opcode


_NUMBER = r"-?\d+"
_VARIABLE = r"%\d+"
_OPERAND = rf"(?:{_VARIABLE}|{_NUMBER})"
_COMPARE = re.compile(rf"({_OPERAND})\s*(==|!=|<>|<=|>=|[=<>])\s*({_OPERAND})")
_ASSIGN = re.compile(rf"(mov|add|sub|mul)\s+({_VARIABLE})\s*,\s*({_OPERAND})", re.I)
_STEP = re.compile(rf"(inc|dec)\s+({_VARIABLE})", re.I)
_TRANSFER = re.compile(r"(goto|gosub)\s+\*([\w.-]+)", re.I)
_ACTIONS = {"goto": Opcode.JUMP, "gosub": Opcode.CALL}


def numeric_variable(token: str) -> str:
    """Use a canonical slot name so %01 and %1 address the same state."""
    return f"v_num_{int(token[1:])}"


def numeric_operand(token: str, backend: str) -> str | None:
    if re.fullmatch(_NUMBER, token):
        return str(int(token))
    if not re.fullmatch(_VARIABLE, token):
        return None
    name = numeric_variable(token)
    if backend == "renpy":
        return f"globals().get('{name}', 0)"
    return f'(typeof f.{name} == "undefined" ? 0 : f.{name})'


def branch_action(text: str) -> IROp | None:
    if match := _TRANSFER.fullmatch(text):
        return IROp(_ACTIONS[match[1].lower()], {"target": match[2]})
    if text.lower() == "return":
        return IROp(Opcode.RETURN)
    if match := _ASSIGN.fullmatch(text):
        return IROp(Opcode.SET_VAR, {"op": match[1].lower(), "var": match[2], "value": match[3]})
    if match := _STEP.fullmatch(text):
        return IROp(Opcode.SET_VAR, {"op": match[1].lower(), "var": match[2]})
    return None


def numeric_condition(text: str, negated: bool, backend: str) -> str | None:
    parts = re.split(r"\s*([&|]+)\s*", text.strip())
    connectors = {op[0] for op in parts[1::2] if len(set(op)) == 1}
    if len(connectors) > 1 or any(len(set(op)) != 1 for op in parts[1::2]):
        return None
    expressions = []
    for term in parts[::2]:
        match = _COMPARE.fullmatch(term)
        if not match:
            return None
        left, operator, right = match.groups()
        operator = {"=": "==", "<>": "!="}.get(operator, operator)
        expression = f"{numeric_operand(left, backend)} {operator} {numeric_operand(right, backend)}"
        negate = "not " if backend == "renpy" else "!"
        expressions.append(f"{negate if negated else ''}({expression})")
    if backend == "renpy":
        joiner = " or " if connectors == {"|"} else " and "
    else:
        joiner = " || " if connectors == {"|"} else " && "
    return joiner.join(expressions)


def compile_branch(args: Mapping, backend: str, labels: Collection[str]) -> tuple[str, IROp] | None:
    expression = numeric_condition(str(args.get("condition") or ""), bool(args.get("negated")), backend)
    prepared = args.get("then_op")
    action = IROp.from_dict(prepared) if prepared else branch_action(str(args.get("then_compiled") or args.get("then_raw") or ""))
    if not expression or action is None:
        return None
    if action.args.get("missing_sprite_asset"):
        return None
    if action.op in (Opcode.JUMP.value, Opcode.CALL.value) and action.args["target"] not in labels:
        return None
    return expression, action


def numeric_assignment(args: Mapping, backend: str) -> tuple[str, str] | None:
    var = str(args.get("var") or "").strip()
    if not re.fullmatch(_VARIABLE, var):
        return None
    operation = args.get("op")
    left = numeric_operand(var, backend)
    if operation in ("inc", "dec"):
        right = "1"
    else:
        right = numeric_operand(str(args.get("value", "")).strip(), backend)
    if right is None:
        return None
    if operation == "mov":
        return numeric_variable(var), right
    operators = {"inc": "+", "add": "+", "dec": "-", "sub": "-", "mul": "*"}
    if operation in operators:
        return numeric_variable(var), f"{left} {operators[operation]} {right}"
    return None
