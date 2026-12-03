"""ONScripter (0.txt) backend emitter for Galaapk Unified IR.

Allows converting any IR-parsed game (e.g. KiriKiri2/Z KAG3 -> IR -> ONScripter)
into a runnable ONScripter / OnscripterYuri directory (0.txt + lossless media).
"""
from __future__ import annotations

import json
import re
from pathlib import Path
from typing import Any, Dict, List

from ..schema import IROp, IRProject, IRScene, Opcode


def _sanitize_ons_label(name: str) -> str:
    clean = re.sub(r"[^A-Za-z0-9_]", "_", name or "start").strip("_")
    if not clean or clean[0].isdigit():
        clean = "lbl_" + clean
    return clean.lower()


def _escape_ons_text(text: str) -> str:
    return (text or "").replace("\r", "").replace("\n", " ").replace('"', "”").strip()


def _emit_ons_scene(scene: IRScene, slot_map: Dict[str, int]) -> List[str]:
    lines: List[str] = [f"*{_sanitize_ons_label(scene.name)}"]
    for op in scene.ops:
        args = op.args or {}
        kind = op.op
        if kind == Opcode.LABEL.value:
            lines.append(f"*{_sanitize_ons_label(str(args.get('name', 'label')))}")
        elif kind == Opcode.BG.value:
            storage = str(args.get("resolved") or args.get("storage") or args.get("file") or "").replace("\\", "/")
            if storage and storage.lower() not in ("black", "#000000"):
                lines.append(f'bg "{storage}", 10')
            else:
                lines.append("bg black, 10")
        elif kind == Opcode.CHARA.value:
            action = str(args.get("action", "show")).lower()
            slot_key = str(args.get("slot") or args.get("name") or args.get("layer") or "chara")
            if action in ("hide", "clear", "remove"):
                if slot_key in slot_map:
                    lines.append(f"csp {slot_map[slot_key]}")
                else:
                    lines.append("csp -1")
                lines.append("print 1")
            else:
                storage = str(args.get("resolved") or args.get("storage") or args.get("file") or "").replace("\\", "/")
                slot = slot_map.setdefault(slot_key, 10 + len(slot_map))
                if storage:
                    lines.append(f'lsp {slot}, "{storage}", 0, 0')
                    lines.append("print 1")
        elif kind == Opcode.BGM.value:
            storage = str(args.get("resolved") or args.get("storage") or args.get("file") or "").replace("\\", "/")
            if storage:
                lines.append(f'bgm "{storage}"')
        elif kind == Opcode.STOP_BGM.value:
            lines.append("stop")
        elif kind in (Opcode.SE.value, Opcode.VOICE.value):
            storage = str(args.get("resolved") or args.get("storage") or args.get("file") or "").replace("\\", "/")
            if storage:
                ch = 1 if kind == Opcode.VOICE.value else 0
                lines.append(f'dwave {ch}, "{storage}"')
        elif kind == Opcode.STOP_SE.value:
            lines.append("dwavestop 0")
        elif kind == Opcode.SAY.value:
            text = _escape_ons_text(str(args.get("text", "")))
            speaker = _escape_ons_text(str(args.get("speaker") or args.get("name") or ""))
            if speaker and text:
                lines.append(f"【{speaker}】{text}@")
            elif text:
                lines.append(f"{text}@")
            if args.get("page_break", True):
                lines.append("\\")
        elif kind == Opcode.CHOICE.value:
            options = args.get("options") or []
            parts = []
            for opt in options:
                if isinstance(opt, dict):
                    txt = _escape_ons_text(str(opt.get("text", "继续")))
                    tgt = _sanitize_ons_label(str(opt.get("target") or opt.get("label") or "start"))
                    parts.append(f'"{txt}", *{tgt}')
            if parts:
                lines.append("select " + ", ".join(parts))
        elif kind == Opcode.JUMP.value:
            tgt = _sanitize_ons_label(str(args.get("target") or args.get("label") or "start"))
            lines.append(f"goto *{tgt}")
        elif kind == Opcode.CALL.value:
            tgt = _sanitize_ons_label(str(args.get("target") or args.get("label") or "start"))
            lines.append(f"gosub *{tgt}")
        elif kind == Opcode.RETURN.value:
            lines.append("return")
        elif kind == Opcode.SET_VAR.value:
            name = str(args.get("name", "v0"))
            var_idx = (abs(hash(name)) % 180) + 10
            val = args.get("value", 1)
            val_int = int(val) if isinstance(val, (int, float)) else 1
            lines.append(f"mov %{var_idx}, {val_int}")
        elif kind == Opcode.WAIT.value:
            ms = int(args.get("ms") or args.get("time") or 300)
            lines.append(f"wait {max(1, ms)}")
        elif kind == Opcode.IF.value:
            lines.append(f"; [if] {args.get('condition', '')}")
        elif kind == Opcode.UNKNOWN.value:
            lines.append(f"; [raw] {(op.raw or '')[:100]}")
    lines.append("return")
    return lines


def emit_ons_project(project: IRProject, output_dir: str) -> Dict[str, Any]:
    """Emit a runnable ONScripter / OnscripterYuri directory (0.txt + report)."""
    out = Path(output_dir)
    out.mkdir(parents=True, exist_ok=True)

    entry = _sanitize_ons_label(project.scenes[0].name if project.scenes else "main")
    lines: List[str] = [
        f"; Generated by Galaapk Unified IR -> ONScripter ({project.title})",
        f"; Source engine: {project.source_engine}",
        ";mode800",
        "*define",
        f'caption "{_escape_ons_text(project.title or "Galaapk Game")}"',
        'rmenu "存档", save, "读档", load, "跳过", skip, "自动", automode',
        "game",
        "",
        "*start",
        f"goto *{entry}",
        "",
    ]

    slot_map: Dict[str, int] = {}
    for scene in project.scenes:
        lines.extend(_emit_ons_scene(scene, slot_map))
        lines.append("")

    if not project.scenes:
        lines.extend([f"*{entry}", "Galaapk ONScripter 框架已生成。@", "\\", "end"])

    script_path = out / "0.txt"
    script_path.write_text("\n".join(lines), encoding="utf-8")

    report = {
        "backend": "ons",
        "title": project.title,
        "source_engine": project.source_engine,
        "scenes": len(project.scenes),
        "script": "0.txt",
        "summary": project.summary(),
    }
    (out / "ir_report.json").write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding="utf-8")

    return {
        "output_dir": str(out),
        "script_path": str(script_path),
        "scenes": len(project.scenes),
        "nscripter_conditionals": {"emitted": 0, "pending": []},
    }
