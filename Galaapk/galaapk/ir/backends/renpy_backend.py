"""Unified IR -> Ren'Py project backend emitter."""
from __future__ import annotations

import json
import os
import re
from typing import Any, Dict, List, Optional, Set

from galaapk.ir.nscripter_conditions import compile_branch, numeric_assignment, numeric_variable
from galaapk.ir.nscripter_sprites import sprite_ops
from galaapk.ir.schema import IROp, IRProject, IRScene, Opcode


_IDENT_CLEAN_RE = re.compile(r"[^A-Za-z0-9_]+")

_POS_MAP = {
    "l": "left",
    "left": "left",
    "c": "center",
    "center": "center",
    "r": "right",
    "right": "right",
}


def _sanitize_ident(name: str, prefix: str = "lbl") -> str:
    cleaned = _IDENT_CLEAN_RE.sub("_", (name or "").strip()).strip("_")
    if not cleaned:
        cleaned = prefix
    if cleaned[0].isdigit():
        cleaned = f"{prefix}_{cleaned}"
    return cleaned


def _escape_renpy_str(text: str) -> str:
    """Escape a string for safe inclusion in a Ren'Py double-quoted string."""
    s = text.replace("\\", "\\\\")
    s = s.replace('"', '\\"')
    s = s.replace("\r", "").replace("\n", "\\n")
    s = s.replace("%", "%%")
    s = s.replace("[", "[[")
    s = s.replace("{", "{{")
    return s


def _escape_path(path: str) -> str:
    return path.replace("\\", "/").replace('"', '\\"')


def _effect_channel(args: Dict[str, Any]) -> str:
    channel = args.get("channel", args.get("buf", 0))
    return f"galaapk_se_{channel}" if isinstance(channel, int) and channel > 0 else "sound"


def _nscripter_var_to_py(var_name: str) -> str:
    v = var_name.strip()
    if re.fullmatch(r"%\d+", v):
        return numeric_variable(v)
    if v.startswith("%"):
        return "v_" + _sanitize_ident(v[1:], prefix="num")
    if v.startswith("$"):
        return "s_" + _sanitize_ident(v[1:], prefix="str")
    return _sanitize_ident(v, prefix="var")


def _render_set_var(args: Dict[str, Any]) -> str:
    if assignment := numeric_assignment(args, "renpy"):
        name, expression = assignment
        return f"$ {name} = {expression}"
    op_kind = str(args.get("op") or "").lower()
    var = str(args.get("var") or "").strip()
    val = args.get("value")
    exp = str(args.get("exp") or "").strip()

    if op_kind in ("mov", "add", "sub", "mul", "div", "inc", "dec") and var:
        py_var = _nscripter_var_to_py(var)
        if op_kind == "inc":
            return f"$ {py_var} = ({py_var} if '{py_var}' in globals() else 0) + 1"
        if op_kind == "dec":
            return f"$ {py_var} = ({py_var} if '{py_var}' in globals() else 0) - 1"
        val_str = str(val).strip()
        if re.fullmatch(r"-?\d+", val_str):
            py_val = val_str
        elif val_str.startswith(("%", "$")):
            py_val = _nscripter_var_to_py(val_str)
        else:
            py_val = f'"{_escape_renpy_str(val_str)}"'
        if op_kind == "mov":
            return f"$ {py_var} = {py_val}"
        op_sym = {"add": "+", "sub": "-", "mul": "*", "div": "//"}[op_kind]
        return f"$ {py_var} = ({py_var} if '{py_var}' in globals() else 0) {op_sym} {py_val}"

    if exp:
        single_line = " ".join(exp.splitlines())
        return f"# SET_VAR: {single_line}"
    return "# SET_VAR (empty)"


def _emit_op_lines(
    op: IROp,
    seen_labels: Set[str],
    label_map: Dict[str, str],
) -> List[str]:
    """Convert a single IROp into one or more indented Ren'Py script lines."""
    lines: List[str] = []
    kind = op.op
    a = op.args

    if kind == Opcode.LABEL.value:
        raw_name = str(a.get("name") or "")
        safe = _sanitize_ident(raw_name, prefix="lbl")
        # Deduplicate label names
        candidate = safe
        idx = 2
        while candidate in seen_labels:
            candidate = f"{safe}_{idx}"
            idx += 1
        seen_labels.add(candidate)
        if raw_name and raw_name not in label_map:
            label_map[raw_name] = candidate
        lines.append(f"label {candidate}:")
        return lines

    if kind == Opcode.SAY.value:
        speaker = str(a.get("speaker") or "").strip()
        text = str(a.get("text") or "").strip()
        if not text:
            return lines
        esc_text = _escape_renpy_str(text)
        if speaker:
            esc_speaker = _escape_renpy_str(speaker)
            lines.append(f'    "{esc_speaker}" "{esc_text}"')
        else:
            lines.append(f'    "{esc_text}"')
        return lines

    if kind == Opcode.BG.value:
        storage = str(a.get("storage") or "").strip()
        low = storage.lower()
        if not storage or low == "black":
            lines.append("    scene black")
        elif low == "white":
            lines.append('    scene expression "#ffffff"')
        elif low.startswith("#"):
            lines.append(f'    scene expression "{_escape_path(storage)}"')
        else:
            lines.append(f'    scene expression "{_escape_path(storage)}"')
        return lines

    if kind == Opcode.CHARA.value:
        action = str(a.get("action") or "show").lower()
        if "sprite_slot" in a:
            slot = a["sprite_slot"]
            if action == "clear":
                return [f"    $ galaapk_ons_clear({slot})"]
            if action == "visibility":
                return [f"    $ galaapk_ons_visible({slot}, {a['visible']!r})"]
            if a.get("missing_sprite_asset"):
                return [f"    # Unresolved sprite resource for slot {slot}"]
            storage = _escape_path(a["storage"])
            return [f'    $ galaapk_ons_load({slot}, "{storage}", {a["x"]}, {a["y"]}, {a["opacity"]}, {a["visible"]!r})']
        pos_raw = str(a.get("pos") or a.get("layer") or "c").lower()
        tag = _sanitize_ident(f"chara_{pos_raw}", prefix="chara")
        if action == "clear":
            lines.append(f"    hide {tag}")
        else:
            storage = str(a.get("storage") or "").strip()
            renpy_pos = _POS_MAP.get(pos_raw, "center")
            if storage:
                lines.append(
                    f'    show expression "{_escape_path(storage)}" as {tag} at {renpy_pos}'
                )
        return lines

    if kind == Opcode.BGM.value:
        storage = str(a.get("storage") or "").strip()
        if storage:
            loop_flag = "" if a.get("loop", True) else " noloop"
            lines.append(f'    play music "{_escape_path(storage)}"{loop_flag}')
        return lines

    if kind == Opcode.STOP_BGM.value:
        t = a.get("time")
        if isinstance(t, int) and t > 0:
            lines.append(f"    stop music fadeout {t / 1000.0:.2f}")
        else:
            lines.append("    stop music")
        return lines

    if kind == Opcode.SE.value:
        storage = str(a.get("storage") or "").strip()
        if storage:
            loop_flag = " loop" if str(a.get("loop", False)).lower() in ("true", "1") else ""
            lines.append(f'    play {_effect_channel(a)} "{_escape_path(storage)}"{loop_flag}')
        return lines

    if kind == Opcode.STOP_SE.value:
        return [f"    stop {_effect_channel(a)}"]

    if kind == Opcode.VOICE.value:
        storage = str(a.get("storage") or "").strip()
        if storage:
            lines.append(f'    voice "{_escape_path(storage)}"')
        return lines

    if kind == Opcode.CHOICE.value:
        options = a.get("options") or []
        if not options:
            return lines
        lines.append("    menu:")
        for opt in options:
            opt_text = _escape_renpy_str(str(opt.get("text") or "Continue"))
            target_raw = str(opt.get("target") or "").strip()
            storage_raw = str(opt.get("storage") or "").strip()
            lines.append(f'        "{opt_text}":')
            if target_raw:
                tgt = label_map.get(target_raw, _sanitize_ident(target_raw, prefix="lbl"))
                lines.append(f"            jump {tgt}")
            elif storage_raw:
                tgt = _sanitize_ident(os.path.splitext(storage_raw)[0], prefix="scene")
                lines.append(f"            jump {tgt}")
            else:
                lines.append("            pass")
        return lines

    if kind == Opcode.JUMP.value:
        target_raw = str(a.get("target") or "").strip()
        storage_raw = str(a.get("storage") or "").strip()
        if target_raw:
            tgt = label_map.get(target_raw, _sanitize_ident(target_raw, prefix="lbl"))
            lines.append(f"    jump {tgt}")
        elif storage_raw:
            tgt = _sanitize_ident(os.path.splitext(storage_raw)[0], prefix="scene")
            lines.append(f"    jump {tgt}")
        return lines

    if kind == Opcode.CALL.value:
        target_raw = str(a.get("target") or "").strip()
        storage_raw = str(a.get("storage") or "").strip()
        if target_raw:
            tgt = label_map.get(target_raw, _sanitize_ident(target_raw, prefix="lbl"))
            lines.append(f"    call {tgt}")
        elif storage_raw:
            tgt = _sanitize_ident(os.path.splitext(storage_raw)[0], prefix="scene")
            lines.append(f"    call {tgt}")
        return lines

    if kind == Opcode.RETURN.value:
        lines.append("    return")
        return lines

    if kind == Opcode.SET_VAR.value:
        lines.append(f"    {_render_set_var(a)}")
        return lines

    if kind == Opcode.IF.value:
        if branch := compile_branch(a, "renpy", label_map):
            expression, action = branch
            body = _emit_op_lines(action, seen_labels, label_map)
            return [f"    if {expression}:", *("    " + line for line in body)]
        # Emit as structured comment to guarantee valid Ren'Py indentation across engines
        cond = a.get("condition") or a.get("exp") or ""
        then_raw = a.get("then_raw") or ""
        if_kind = a.get("kind") or ("notif" if a.get("negated") else "if")
        detail = f"{if_kind} {cond}".strip()
        if then_raw:
            detail += f" -> {then_raw}"
        lines.append(f"    # TODO [IF] {detail}")
        return lines

    if kind == Opcode.WAIT.value:
        t = a.get("time")
        if isinstance(t, int) and t > 0:
            lines.append(f"    pause {t / 1000.0:.2f}")
        elif a.get("click"):
            lines.append("    pause")
        else:
            lines.append("    pause 0.1")
        return lines

    if kind == Opcode.TRANS.value:
        method = str(a.get("method") or "dissolve").lower()
        if "fade" in method:
            lines.append("    with fade")
        else:
            lines.append("    with dissolve")
        return lines

    if kind == Opcode.CLEAR_TEXT.value:
        lines.append("    # clear text")
        return lines

    # UNKNOWN
    cmd = a.get("command") or "unknown"
    raw_snippet = " ".join(str(op.raw or "").splitlines())[:160]
    lines.append(
        f"    # TODO [UNKNOWN] ({op.source_file}:{op.source_line}) {cmd}: {raw_snippet}"
    )
    return lines


def emit_renpy_project(
    ir_project: IRProject,
    output_dir: str,
) -> Dict[str, Any]:
    """Emit a Ren'Py project (`game/options.rpy`, `game/script.rpy`, `ir_report.json`)."""
    game_dir = os.path.join(output_dir, "game")
    os.makedirs(game_dir, exist_ok=True)

    width, height = ir_project.resolution
    safe_title = _escape_renpy_str(ir_project.title)
    build_name = _sanitize_ident(ir_project.title, prefix="gal_project")
    sound_channels = {_effect_channel(op.args) for op in ir_project.all_ops()
                      if op.op in (Opcode.SE.value, Opcode.STOP_SE.value)}
    sound_channels.discard("sound")

    options_content = (
        f"# Auto-generated by Galaapk IR -> Ren'Py Backend\n"
        f"# Source engine: {ir_project.source_engine}\n\n"
        f'define config.name = _("{safe_title}")\n'
        f"define gui.show_name = True\n"
        f'define build.name = "{build_name}"\n\n'
        f"init python:\n"
        f"    config.screen_width = {width}\n"
        f"    config.screen_height = {height}\n"
    )
    options_content += "".join(
        f'    renpy.music.register_channel("{channel}", mixer="sfx", loop=False)\n'
        for channel in sorted(sound_channels)
    )
    if any(sprite_ops(ir_project)):
        options_content += """
    renpy.add_layer("galaapk_ons_sprites", above="master")

    def galaapk_ons_visible(slot, visible):
        state = galaapk_ons_sprites.get(slot)
        if state is None:
            return
        storage, x, y, opacity = state
        tag = "galaapk_sprite_%d" % slot
        transform = Transform(xpos=x, ypos=y, xanchor=0, yanchor=0,
                              alpha=(opacity / 255.0 if visible else 0.0))
        renpy.show(tag, what=Image(storage), at_list=[transform],
                   layer="galaapk_ons_sprites", zorder=-slot)

    def galaapk_ons_load(slot, storage, x, y, opacity, visible):
        galaapk_ons_sprites[slot] = (storage, x, y, opacity)
        galaapk_ons_visible(slot, visible)

    def galaapk_ons_clear(slot):
        slots = tuple(galaapk_ons_sprites) if slot == -1 else (slot,)
        for item in slots:
            galaapk_ons_sprites.pop(item, None)
            renpy.hide("galaapk_sprite_%d" % item, layer="galaapk_ons_sprites")

default galaapk_ons_sprites = {}
"""
    options_path = os.path.join(game_dir, "options.rpy")
    with open(options_path, "w", encoding="utf-8") as f:
        f.write(options_content)

    # First pass: collect label map so forward jumps resolve cleanly
    label_map: Dict[str, str] = {}
    reserved: Set[str] = set()
    has_start_label = False
    for scene in ir_project.scenes:
        for op in scene.ops:
            if op.op == Opcode.LABEL.value:
                raw_name = str(op.args.get("name") or "")
                safe = _sanitize_ident(raw_name, prefix="lbl")
                if safe == "start":
                    has_start_label = True
                if raw_name and raw_name not in label_map:
                    cand = safe
                    idx = 2
                    while cand in reserved:
                        cand = f"{safe}_{idx}"
                        idx += 1
                    reserved.add(cand)
                    label_map[raw_name] = cand

    script_lines: List[str] = [
        f"# Auto-generated by Galaapk IR -> Ren'Py Backend",
        f"# Title: {ir_project.title}",
        f"# Source engine: {ir_project.source_engine} ({width}x{height})",
        "",
    ]

    seen_labels: Set[str] = set()
    first_scene_label: Optional[str] = None
    scene_blocks: List[List[str]] = []
    branches_emitted = 0
    branches_pending = []

    for scene in ir_project.scenes:
        sc_label = _sanitize_ident(f"scene_{scene.name}", prefix="scene")
        idx = 2
        base_sc = sc_label
        while sc_label in seen_labels or sc_label == "start":
            sc_label = f"{base_sc}_{idx}"
            idx += 1
        seen_labels.add(sc_label)
        if first_scene_label is None:
            first_scene_label = sc_label

        block: List[str] = [f"label {sc_label}:"]
        emitted_body = False
        for op in scene.ops:
            op_lines = _emit_op_lines(op, seen_labels, label_map)
            if op.op == Opcode.IF.value and "condition" in op.args:
                if op_lines and op_lines[0].startswith("    if "):
                    branches_emitted += 1
                else:
                    branches_pending.append({"file": op.source_file, "line": op.source_line})
            if op_lines:
                if op.op == Opcode.LABEL.value and not emitted_body:
                    block.append("    pass")
                block.extend(op_lines)
                emitted_body = op.op != Opcode.LABEL.value
        if not emitted_body:
            block.append("    pass")
        block.append("    return")
        block.append("")
        scene_blocks.append(block)

    if not has_start_label:
        script_lines.append("label start:")
        if first_scene_label:
            script_lines.append(f"    jump {first_scene_label}")
        else:
            script_lines.append("    return")
        script_lines.append("")

    for block in scene_blocks:
        script_lines.extend(block)

    script_path = os.path.join(game_dir, "script.rpy")
    with open(script_path, "w", encoding="utf-8") as f:
        f.write("\n".join(script_lines) + "\n")

    report = {
        "backend": "renpy",
        "output_dir": os.path.abspath(output_dir),
        "generated_files": [options_path, script_path],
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
        "options_rpy": options_path,
        "script_rpy": script_path,
        "ir_report": report_path,
        "summary": report["summary"],
        "nscripter_conditionals": report["nscripter_conditionals"],
    }
