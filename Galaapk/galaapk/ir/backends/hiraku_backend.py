"""Emit the linear dialogue preview consumed by Hiraku v0.1.7."""
from __future__ import annotations

from collections import Counter
from pathlib import Path

from ..schema import IRProject, Opcode

HIRAKU_REPO_URL = "https://github.com/LaoLittle/hiraku"
HIRAKU_RELEASE_TAG = "v0.1.7"

_DIALOGUE_UI = """import ui.widgets.*

@ui
global fn main() -> UiNode {
    canvas {
        column {
            text(dialogue.speaker).fontSize(22).visible(dialogue.speaker != "")
            text(dialogue.text).fontSize(26).reveal(dialogue.revealedCharacters)
            button { text("Next") }.onClick { story.next() }.enabled(dialogue.canAdvance)
        }.at(.rel(6, 62)).size(.rel(88, 32)).padding(18).gap(8)
            .surface(0.07, 0.09, 0.15, 0.97).visible(dialogue.visible)
    }
}
"""


def _literal(text: str) -> str:
    # Single-quoted HKS strings keep source ${...} text literal.
    escapes = {"\\": "\\\\", "'": "\\'", "\r": "\\r", "\n": "\\n", "\t": "\\t"}
    return "'" + "".join(
        escapes.get(char, f"\\u{{{ord(char):x}}}" if ord(char) < 32 else char)
        for char in text
    ) + "'"


def emit_hiraku_assets(project: IRProject, assets_dir: Path) -> dict:
    """Write the first scene with dialogue and account for unimplemented operations."""
    opening = next((
        scene for scene in project.scenes
        if any(op.op == Opcode.SAY.value and op.args.get("text") for op in scene.ops)
    ), None)
    if opening is None:
        raise ValueError("未找到可以播放的对话。")

    assets_dir.mkdir(parents=True, exist_ok=True)
    width, height = project.resolution
    (assets_dir / "settings.hson").write_text(
        f'.{{canvasSize: ({width}, {height}), startup: "startup.hks"}}\n',
        encoding="utf-8",
    )
    lines = []
    pending: Counter[str] = Counter()
    for op in opening.ops:
        if op.op == Opcode.SAY.value and op.args.get("text"):
            dialogue = _literal(str(op.args["text"]))
            speaker = op.args.get("speaker") or op.args.get("name")
            lines.append(f"say({_literal(str(speaker))}, {dialogue})" if speaker else dialogue)
        elif op.op not in (Opcode.LABEL.value, Opcode.SAY.value):
            pending[op.op] += 1
    (assets_dir / "dialogue.ui.hks").write_text(_DIALOGUE_UI, encoding="utf-8")
    startup = ['ui.set("dialogue", "dialogue.ui.hks")', *lines, ""]
    (assets_dir / "startup.hks").write_text("\n".join(startup), encoding="utf-8")
    return {
        "scene": opening.name,
        "dialogue_lines": len(lines),
        "omitted_scenes": len(project.scenes) - 1,
        "unimplemented_ops": dict(sorted(pending.items())),
    }
