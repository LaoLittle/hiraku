"""Recognize static NScripter sprite commands with explicit copy transparency."""
from __future__ import annotations

import re

from .schema import IROp, Opcode


_LOAD = re.compile(r'(lsp|lsph)\s+(\d+)\s*,\s*":c;([^"\r\n]+)"\s*,\s*(-?\d+)\s*,\s*(-?\d+)(?:\s*,\s*(\d+))?', re.I)
_VISIBILITY = re.compile(r"vsp\s+(\d+)\s*,\s*([01])", re.I)
_CLEAR = re.compile(r"csp\s+(-1|\d+)", re.I)


def sprite_action(statement: str) -> IROp | None:
    if match := _LOAD.fullmatch(statement):
        command, slot, storage, x, y, opacity = match.groups()
        opacity = 255 if opacity is None else int(opacity)
        if opacity > 255:
            return None
        return IROp(Opcode.CHARA, {
            "action": "show", "sprite_slot": int(slot), "storage": storage,
            "x": int(x), "y": int(y), "opacity": opacity, "visible": command.lower() == "lsp",
        })
    if match := _VISIBILITY.fullmatch(statement):
        return IROp(Opcode.CHARA, {
            "action": "visibility", "sprite_slot": int(match[1]), "visible": match[2] == "1",
        })
    if match := _CLEAR.fullmatch(statement):
        return IROp(Opcode.CHARA, {"action": "clear", "sprite_slot": int(match[1])})
    return None


def sprite_ops(project):
    for op in project.all_ops():
        if op.op == Opcode.CHARA.value and "sprite_slot" in op.args:
            yield op.args
        elif op.op == Opcode.IF.value:
            action = op.args.get("then_op")
            if action and action.get("op") == Opcode.CHARA.value:
                yield action["args"]
