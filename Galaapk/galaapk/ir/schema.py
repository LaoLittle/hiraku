"""Unified Intermediate Representation (IR) schema for cross-engine visual novel transpilation."""
from __future__ import annotations

import json
from collections import Counter
from dataclasses import dataclass, field
from enum import Enum
from typing import Any, Dict, Iterable, List, Optional, Tuple


class Opcode(str, Enum):
    """Standard visual novel IR opcodes."""

    LABEL = "LABEL"
    SAY = "SAY"
    BG = "BG"
    CHARA = "CHARA"
    BGM = "BGM"
    SE = "SE"
    STOP_SE = "STOP_SE"
    VOICE = "VOICE"
    STOP_BGM = "STOP_BGM"
    CHOICE = "CHOICE"
    JUMP = "JUMP"
    CALL = "CALL"
    RETURN = "RETURN"
    SET_VAR = "SET_VAR"
    IF = "IF"
    WAIT = "WAIT"
    TRANS = "TRANS"
    CLEAR_TEXT = "CLEAR_TEXT"
    UNKNOWN = "UNKNOWN"


STANDARD_OPCODES = frozenset(op.value for op in Opcode)


def normalize_opcode(op: str | Opcode) -> str:
    """Normalize an opcode string or Opcode enum to its uppercase string value."""
    if isinstance(op, Opcode):
        return op.value
    upper = str(op).strip().upper()
    if upper in STANDARD_OPCODES:
        return upper
    return Opcode.UNKNOWN.value


@dataclass
class IROp:
    """A single engine-neutral visual novel operation."""

    op: str
    args: Dict[str, Any] = field(default_factory=dict)
    source_file: str = ""
    source_line: int = 0
    raw: str = ""

    def __post_init__(self) -> None:
        self.op = normalize_opcode(self.op)
        if self.args is None:
            self.args = {}

    def to_dict(self) -> Dict[str, Any]:
        return {
            "op": self.op,
            "args": dict(self.args),
            "source_file": self.source_file,
            "source_line": self.source_line,
            "raw": self.raw,
        }

    @classmethod
    def from_dict(cls, data: Dict[str, Any]) -> "IROp":
        return cls(
            op=data.get("op", Opcode.UNKNOWN.value),
            args=dict(data.get("args") or {}),
            source_file=str(data.get("source_file", "")),
            source_line=int(data.get("source_line", 0)),
            raw=str(data.get("raw", "")),
        )


@dataclass
class IRScene:
    """A named sequence of IR operations (typically one script file or chapter)."""

    name: str
    ops: List[IROp] = field(default_factory=list)

    def to_dict(self) -> Dict[str, Any]:
        return {
            "name": self.name,
            "ops": [op.to_dict() for op in self.ops],
        }

    @classmethod
    def from_dict(cls, data: Dict[str, Any]) -> "IRScene":
        return cls(
            name=str(data.get("name", "main")),
            ops=[IROp.from_dict(item) for item in (data.get("ops") or [])],
        )


@dataclass
class IRProject:
    """Top-level IR container representing an entire visual novel project."""

    title: str
    source_engine: str
    resolution: Tuple[int, int] = (800, 600)
    scenes: List[IRScene] = field(default_factory=list)
    unknown_ops: List[IROp] = field(default_factory=list)
    assets_manifest: Dict[str, List[str]] = field(default_factory=dict)
    metadata: Dict[str, Any] = field(default_factory=dict)

    def __post_init__(self) -> None:
        if isinstance(self.resolution, (list, tuple)) and len(self.resolution) >= 2:
            self.resolution = (int(self.resolution[0]), int(self.resolution[1]))
        else:
            self.resolution = (800, 600)

    def register_asset(self, category: str, path: str) -> None:
        """Add an asset path to assets_manifest[category] if non-empty and not duplicate."""
        cleaned = (path or "").strip()
        if not cleaned:
            return
        bucket = self.assets_manifest.setdefault(category, [])
        if cleaned not in bucket:
            bucket.append(cleaned)

    def all_ops(self) -> Iterable[IROp]:
        """Iterate over every IROp across all scenes in order."""
        for scene in self.scenes:
            for op in scene.ops:
                yield op

    def summary(self) -> Dict[str, Any]:
        """Compute summary statistics suitable for ir_report.json."""
        op_counts: Counter[str] = Counter()
        unknown_commands: Counter[str] = Counter()
        for op in self.all_ops():
            op_counts[op.op] += 1
            if op.op == Opcode.UNKNOWN.value:
                cmd = str(op.args.get("command") or "unknown")
                unknown_commands[cmd] += 1
        return {
            "title": self.title,
            "source_engine": self.source_engine,
            "resolution": list(self.resolution),
            "scene_count": len(self.scenes),
            "total_ops": sum(op_counts.values()),
            "op_counts": dict(sorted(op_counts.items())),
            "unknown_op_count": len(self.unknown_ops),
            "unknown_command_counts": dict(unknown_commands.most_common(50)),
            "assets_counts": {k: len(v) for k, v in sorted(self.assets_manifest.items())},
            "metadata": dict(self.metadata),
        }

    def to_dict(self) -> Dict[str, Any]:
        return {
            "title": self.title,
            "source_engine": self.source_engine,
            "resolution": [self.resolution[0], self.resolution[1]],
            "scenes": [scene.to_dict() for scene in self.scenes],
            "unknown_ops": [op.to_dict() for op in self.unknown_ops],
            "assets_manifest": {
                k: list(v) for k, v in self.assets_manifest.items()
            },
            "metadata": dict(self.metadata),
        }

    @classmethod
    def from_dict(cls, data: Dict[str, Any]) -> "IRProject":
        res = data.get("resolution") or [800, 600]
        return cls(
            title=str(data.get("title", "Untitled")),
            source_engine=str(data.get("source_engine", "unknown")),
            resolution=(int(res[0]), int(res[1])),
            scenes=[IRScene.from_dict(s) for s in (data.get("scenes") or [])],
            unknown_ops=[IROp.from_dict(u) for u in (data.get("unknown_ops") or [])],
            assets_manifest={
                str(k): [str(x) for x in v]
                for k, v in (data.get("assets_manifest") or {}).items()
            },
            metadata=dict(data.get("metadata") or {}),
        )

    def to_json(self, indent: int = 2) -> str:
        return json.dumps(self.to_dict(), ensure_ascii=False, indent=indent)

    @classmethod
    def from_json(cls, json_str: str) -> "IRProject":
        return cls.from_dict(json.loads(json_str))
