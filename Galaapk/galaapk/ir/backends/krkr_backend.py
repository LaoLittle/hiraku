"""Unified IR -> KiriKiri KAG3 project backend emitter."""
from __future__ import annotations

import json
import os
import re
import shutil
from pathlib import Path
from typing import Any, Dict, List

from galaapk.ir.assets import color_rgb
from galaapk.ir.nscripter_conditions import compile_branch, numeric_assignment
from galaapk.ir.nscripter_sprites import sprite_ops
from galaapk.ir.schema import IROp, IRProject, IRScene, Opcode


_FILE_SAFE_RE = re.compile(r"[^A-Za-z0-9_\-]+")
_KAG3_RUNTIME = Path(__file__).resolve().parents[2] / "kag3_runtime"


def _safe_filename(name: str, default: str = "scene") -> str:
    cleaned = _FILE_SAFE_RE.sub("_", (name or "").replace("\\", "/").strip("/")).strip("_")
    return cleaned or default


def _escape_kag_attr(val: str) -> str:
    return val.replace("\\", "/").replace('"', "'")


def _escape_kag_text(text: str) -> str:
    return text.replace("[", "[[")


def _emit_kag_op(op: IROp, labels: frozenset[str], sprite_layers: dict[int, int]) -> List[str]:
    """Convert a single IROp to KAG3 .ks script lines."""
    lines: List[str] = []
    kind = op.op
    a = op.args

    if kind == Opcode.LABEL.value:
        name = str(a.get("name") or "label").lstrip("*")
        title = str(a.get("title") or "").strip()
        if title:
            lines.append(f"*{name}|{title}")
        else:
            lines.append(f"*{name}")
        return lines

    if kind == Opcode.SAY.value:
        speaker = str(a.get("speaker") or "").strip()
        text = str(a.get("text") or "").strip()
        if not text:
            return lines
        escaped = _escape_kag_text(text)
        if speaker:
            lines.append(f"【{_escape_kag_text(speaker)}】{escaped}[p]")
        else:
            lines.append(f"{escaped}[p]")
        return lines

    if kind == Opcode.BG.value:
        storage = _escape_kag_attr(str(a.get("storage") or "black"))
        if storage.lower() in ("black", "#000000"):
            lines.append("[freeimage layer=base page=fore]")
        elif color_rgb(storage) is not None:
            # A colour keyword or hex literal can never load as a graphics storage (E6001),
            # so clear the layer unless prepare_media synthesised a flat image for it.
            lines.append("[freeimage layer=base page=fore]")
            lines.append(f"; solid colour background: {storage}")
        else:
            lines.append(f'[image storage="{storage}" layer=base page=fore]')
        return lines

    if kind == Opcode.CHARA.value:
        action = str(a.get("action") or "show").lower()
        if "sprite_slot" in a:
            slot = a["sprite_slot"]
            if slot == -1:
                return [f"[freeimage layer={layer}]" for layer in sprite_layers.values()]
            layer = sprite_layers[slot]
            if action == "clear":
                return [f"[freeimage layer={layer}]"]
            visible = "true" if a["visible"] else "false"
            if action == "visibility":
                return [f"[layopt layer={layer} visible={visible}]"]
            if a.get("missing_sprite_asset"):
                return [f"; Unresolved sprite resource for slot {slot}"]
            storage = _escape_kag_attr(a["storage"])
            return [
                f'[image storage="{storage}" layer={layer}]',
                f'[layopt layer={layer} left={a["x"]} top={a["y"]} opacity={a["opacity"]} visible={visible}]',
            ]
        layer = str(a.get("layer") or a.get("pos") or "0")
        # Map NScripter pos letters to numeric KAG layers
        layer_num = {"l": "0", "left": "0", "c": "1", "center": "1", "r": "2", "right": "2"}.get(
            layer.lower(), layer
        )
        if action == "clear":
            lines.append(f"[freeimage layer={layer_num}]")
        else:
            storage = _escape_kag_attr(str(a.get("storage") or ""))
            if storage:
                lines.append(f'[image storage="{storage}" layer={layer_num} visible=true]')
        return lines

    if kind == Opcode.BGM.value:
        storage = _escape_kag_attr(str(a.get("storage") or ""))
        if storage:
            loop_str = "true" if a.get("loop", True) else "false"
            lines.append(f'[playbgm storage="{storage}" loop={loop_str}]')
        return lines

    if kind == Opcode.STOP_BGM.value:
        t = a.get("time")
        if isinstance(t, int) and t > 0:
            lines.append(f"[fadeoutbgm time={t}]")
        else:
            lines.append("[stopbgm]")
        return lines

    if kind == Opcode.SE.value:
        storage = _escape_kag_attr(str(a.get("storage") or ""))
        buf = a.get("buf", a.get("channel", 0))
        if storage:
            loop_flag = " loop=true" if str(a.get("loop", False)).lower() in ("true", "1") else ""
            lines.append(f'[playse storage="{storage}" buf={buf}{loop_flag}]')
        return lines

    if kind == Opcode.STOP_SE.value:
        return [f'[stopse buf={a.get("buf", a.get("channel", 0))}]']

    if kind == Opcode.VOICE.value:
        storage = _escape_kag_attr(str(a.get("storage") or ""))
        if storage:
            lines.append(f'[playse storage="{storage}" buf=1]')
        return lines

    if kind == Opcode.CHOICE.value:
        options = a.get("options") or []
        if not options:
            return lines
        for opt in options:
            opt_text = _escape_kag_text(str(opt.get("text") or "Continue"))
            storage = _escape_kag_attr(str(opt.get("storage") or ""))
            target = str(opt.get("target") or "").lstrip("*")
            attrs: List[str] = []
            if storage:
                attrs.append(f'storage="{storage}"')
            if target:
                attrs.append(f'target="*{target}"')
            attr_str = (" " + " ".join(attrs)) if attrs else ""
            lines.append(f"[link{attr_str}]{opt_text}[endlink][r]")
        lines.append("[s]")
        return lines

    if kind == Opcode.JUMP.value:
        storage = _escape_kag_attr(str(a.get("storage") or ""))
        target = str(a.get("target") or "").lstrip("*")
        attrs = []
        if storage:
            attrs.append(f'storage="{storage}"')
        if target:
            attrs.append(f'target="*{target}"')
        if attrs:
            lines.append(f"[jump {' '.join(attrs)}]")
        return lines

    if kind == Opcode.CALL.value:
        storage = _escape_kag_attr(str(a.get("storage") or ""))
        target = str(a.get("target") or "").lstrip("*")
        attrs = []
        if storage:
            attrs.append(f'storage="{storage}"')
        if target:
            attrs.append(f'target="*{target}"')
        if attrs:
            lines.append(f"[call {' '.join(attrs)}]")
        return lines

    if kind == Opcode.RETURN.value:
        lines.append("[return]")
        return lines

    if kind == Opcode.SET_VAR.value:
        if assignment := numeric_assignment(a, "krkr"):
            name, expression = assignment
            return [f'[eval exp="{_escape_kag_attr(f"f.{name} = {expression}")}"]']
        exp = str(a.get("exp") or "").strip()
        if not exp:
            var = str(a.get("var") or "").lstrip("%$")
            val = a.get("value", "")
            op_kind = str(a.get("op") or "mov").lower()
            if var:
                if op_kind == "inc":
                    exp = f"f.{var} += 1"
                elif op_kind == "dec":
                    exp = f"f.{var} -= 1"
                else:
                    exp = f"f.{var} = {val}"
        if exp:
            single_line = " ".join(exp.splitlines())
            lines.append(f'[eval exp="{_escape_kag_attr(single_line)}"]')
        return lines

    if kind == Opcode.IF.value:
        if_kind = str(a.get("kind") or "").lower()
        exp = str(a.get("exp") or a.get("condition") or "").strip()
        then_raw = str(a.get("then_raw") or "").strip()
        if if_kind in ("if", "elsif"):
            lines.append(f'[{if_kind} exp="{_escape_kag_attr(exp)}"]')
        elif if_kind in ("else", "endif"):
            lines.append(f"[{if_kind}]")
        else:
            if branch := compile_branch(a, "krkr", labels):
                expression, action = branch
                return [
                    f'[if exp="{_escape_kag_attr(expression)}"]',
                    *_emit_kag_op(action, labels, sprite_layers),
                    "[endif]",
                ]
            lines.append(f"; TODO conditional: {exp} -> {then_raw}")
        return lines

    if kind == Opcode.WAIT.value:
        t = a.get("time")
        if isinstance(t, int) and t > 0:
            lines.append(f"[wait time={t}]")
        else:
            lines.append("[l]")
        return lines

    if kind == Opcode.TRANS.value:
        method = _escape_kag_attr(str(a.get("method") or "crossfade"))
        time_ms = a.get("time")
        t_val = time_ms if isinstance(time_ms, int) else 500
        lines.append(f'[trans method="{method}" time={t_val}][wt]')
        return lines

    if kind == Opcode.CLEAR_TEXT.value:
        if "hide_message" in a:
            # KAG3 has hidemessage but no counterpart that re-shows the layer, so an
            # explicit "msgon" is recorded as a comment instead of a bogus tag.
            lines.append("[hidemessage]" if a["hide_message"] else "; show message layer")
        elif a.get("page_break"):
            lines.append("[p]")
        else:
            lines.append("[cm]")
        return lines

    # UNKNOWN
    cmd = a.get("command") or "unknown"
    raw_snippet = " ".join(str(op.raw or "").splitlines())[:160]
    lines.append(
        f"; TODO [UNKNOWN] ({op.source_file}:{op.source_line}) {cmd}: {raw_snippet}"
    )
    return lines


def _install_kag3_runtime(output_dir: Path, width: int, height: int) -> None:
    for name in ("system", "system_polyfill"):
        shutil.copytree(_KAG3_RUNTIME / name, output_dir / name, dirs_exist_ok=True)
    shutil.copyfile(_KAG3_RUNTIME / "NOTICE.txt", output_dir / "KAG3_NOTICE.txt")
    config_path = output_dir / "system" / "Config.tjs"
    config = config_path.read_text(encoding="utf-8-sig")
    config = re.sub(r"(?m)^;scWidth\s*=\s*\d+;", f";scWidth = {width};", config)
    config = re.sub(r"(?m)^;scHeight\s*=\s*\d+;", f";scHeight = {height};", config)
    config_path.write_text(config, encoding="utf-8")


def emit_krkr_project(
    ir_project: IRProject,
    output_dir: str,
) -> Dict[str, Any]:
    """Emit a runnable KAG3 project (`startup.tjs`, `first.ks`, scene `.ks` files, `ir_report.json`)."""
    os.makedirs(output_dir, exist_ok=True)
    scenario_dir = os.path.join(output_dir, "scenario")
    os.makedirs(scenario_dir, exist_ok=True)

    width, height = ir_project.resolution
    _install_kag3_runtime(Path(output_dir), width, height)
    safe_title = ir_project.title.replace("\\", "\\\\").replace('"', '\\"')

    startup_tjs = (
        f"// Auto-generated by Galaapk IR -> KiriKiri KAG3 Backend\n"
        f"// Source engine: {ir_project.source_engine}\n"
        f'System.title = "{safe_title}";\n'
        'Scripts.execStorage("system_polyfill/PolyfillInitialize.tjs");\n'
        'Scripts.execStorage("system/Initialize.tjs");\n'
    )
    startup_path = os.path.join(output_dir, "startup.tjs")
    with open(startup_path, "w", encoding="utf-8") as f:
        f.write(startup_tjs)

    scene_files: List[str] = []
    first_scene_rel: str = ""
    used_names: Dict[str, int] = {}
    branches_emitted = 0
    branches_pending = []
    slots = {args["sprite_slot"] for args in sprite_ops(ir_project) if args["sprite_slot"] >= 0}
    sprite_layers = {slot: layer for layer, slot in enumerate(sorted(slots, reverse=True), 3)}

    # Assign every scene filename up front so scenes can chain to their successor.
    scene_rels: List[str] = []
    for idx, scene in enumerate(ir_project.scenes):
        base = _safe_filename(scene.name, default=f"scene_{idx + 1}")
        count = used_names.get(base, 0)
        used_names[base] = count + 1
        scene_rels.append(f"scenario/{base}.ks" if count == 0 else f"scenario/{base}_{count + 1}.ks")
    if scene_rels:
        first_scene_rel = scene_rels[0]
    # KiriKiri sources carry their own jump/call flow; Artemis and NScripter have none,
    # so only those are chained in source order to avoid a dead-end at the first scene.
    chain_scenes = ir_project.source_engine in ("Artemis", "NScripter")

    for idx, scene in enumerate(ir_project.scenes):
        fname = scene_rels[idx].rsplit("/", 1)[-1]

        ks_lines: List[str] = [
            f"; Auto-generated KAG3 scenario: {scene.name}",
            f"; Source engine: {ir_project.source_engine}",
            "",
        ]
        labels = frozenset(str(op.args.get("name", "")) for op in scene.ops if op.op == Opcode.LABEL.value)
        for op in scene.ops:
            op_lines = _emit_kag_op(op, labels, sprite_layers)
            if op.op == Opcode.IF.value and "condition" in op.args:
                if op_lines and op_lines[0].startswith("[if "):
                    branches_emitted += 1
                else:
                    branches_pending.append({"file": op.source_file, "line": op.source_line})
            ks_lines.extend(op_lines)

        if chain_scenes and idx + 1 < len(scene_rels):
            ks_lines.append(f'[jump storage="{scene_rels[idx + 1]}"]')

        scene_path = os.path.join(scenario_dir, fname)
        with open(scene_path, "w", encoding="utf-8") as f:
            f.write("\n".join(ks_lines) + "\n")
        scene_files.append(scene_path)

    first_ks_lines = [
        f"; Entry scenario for {ir_project.title}",
        "*start",
    ]
    if sprite_layers:
        first_ks_lines.append(f"[laycount layers={3 + len(sprite_layers)}]")
    if first_scene_rel:
        first_ks_lines.append(f'[jump storage="{first_scene_rel}"]')
    else:
        first_ks_lines.append("[s]")
    first_ks_path = os.path.join(output_dir, "first.ks")
    with open(first_ks_path, "w", encoding="utf-8") as f:
        f.write("\n".join(first_ks_lines) + "\n")

    report = {
        "backend": "krkr",
        "output_dir": os.path.abspath(output_dir),
        "generated_files": [startup_path, first_ks_path] + scene_files,
        "summary": ir_project.summary(),
        "assets_manifest": ir_project.assets_manifest,
        "nscripter_conditionals": {"emitted": branches_emitted, "pending": branches_pending},
        "unknown_ops_sample": [op.to_dict() for op in ir_project.unknown_ops[:100]],
    }
    report_path = os.path.join(output_dir, "ir_report.json")
    with open(report_path, "w", encoding="utf-8") as f:
        json.dump(report, f, ensure_ascii=False, indent=2)

    return {
        "output_dir": output_dir,
        "startup_tjs": startup_path,
        "first_ks": first_ks_path,
        "scene_files": scene_files,
        "ir_report": report_path,
        "summary": report["summary"],
        "nscripter_conditionals": report["nscripter_conditionals"],
    }
