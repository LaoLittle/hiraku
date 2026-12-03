"""KiriKiri KAG3 (.ks / unencrypted .xp3) frontend -> Unified IR."""
from __future__ import annotations

import os
import re
import struct
import zlib
from typing import Any, Dict, List, Optional, Tuple

from galaapk.detector import XP3_MAGIC
from galaapk.encoding_tools import detect_bytes_encoding
from galaapk.ir.schema import IROp, IRProject, IRScene, Opcode


# Regex for KAG tag attributes: key="val" | key='val' | key=val | bare_flag
_ATTR_RE = re.compile(
    r"""([A-Za-z0-9_]+)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s\]]+))|([A-Za-z0-9_]+)"""
)

# Speaker pattern like 【Alice】Hello or [Alice] style fullwidth brackets
_SPEAKER_BRACKET_RE = re.compile(r"^【([^】]{1,32})】\s*(.*)$")


def _parse_kag_attrs(attr_str: str) -> Dict[str, Any]:
    """Parse KAG tag attribute string into a dictionary."""
    attrs: Dict[str, Any] = {}
    for m in _ATTR_RE.finditer(attr_str):
        key = m.group(1) or m.group(5)
        if not key:
            continue
        key = key.lower()
        if m.group(5):
            attrs[key] = True
        else:
            val = (
                m.group(2)
                if m.group(2) is not None
                else (m.group(3) if m.group(3) is not None else m.group(4))
            )
            attrs[key] = val
    return attrs


def _tokenize_kag_line(line: str) -> List[Tuple[str, str]]:
    """Split a KAG line into a sequence of ('tag', 'tag_body') and ('text', '...') tokens.

    Handles escaped '[[' as literal '[' and ignores brackets inside quotes.
    """
    tokens: List[Tuple[str, str]] = []
    i = 0
    n = len(line)
    text_buf: List[str] = []

    def flush_text() -> None:
        if text_buf:
            s = "".join(text_buf)
            if s:
                tokens.append(("text", s))
            text_buf.clear()

    while i < n:
        ch = line[i]
        if ch == "[":
            if i + 1 < n and line[i + 1] == "[":
                text_buf.append("[")
                i += 2
                continue
            flush_text()
            # Scan to matching ']', respecting quotes
            j = i + 1
            in_quote: Optional[str] = None
            while j < n:
                cj = line[j]
                if in_quote:
                    if cj == in_quote:
                        in_quote = None
                else:
                    if cj in ('"', "'"):
                        in_quote = cj
                    elif cj == "]":
                        break
                j += 1
            body = line[i + 1 : j].strip()
            if body:
                tokens.append(("tag", body))
            i = j + 1 if j < n else n
        else:
            text_buf.append(ch)
            i += 1

    flush_text()
    return tokens


def _parse_tag_body(body: str) -> Tuple[str, Dict[str, Any]]:
    """Split a tag body into (tag_name_lower, attrs_dict)."""
    parts = body.strip().split(None, 1)
    if not parts:
        return "", {}
    tag_name = parts[0].lower()
    attr_str = parts[1] if len(parts) > 1 else ""
    return tag_name, _parse_kag_attrs(attr_str)


def _to_int_or_raw(val: Any) -> Any:
    if val is None:
        return None
    if isinstance(val, int):
        return val
    try:
        return int(str(val).strip())
    except ValueError:
        return val


def _decode_script_bytes(data: bytes, encoding: str = "") -> str:
    """Auto-detect and decode KAG script bytes cleanly."""
    if encoding:
        return data.decode(encoding).removeprefix("\ufeff")
    enc, _bom, _conf = detect_bytes_encoding(data)
    if enc in ("utf-16-le", "utf-16-be", "utf-8-sig", "utf-8", "cp932", "gbk", "ascii"):
        try:
            return data.decode(enc)
        except UnicodeDecodeError:
            pass
    for fallback in ("utf-8-sig", "cp932", "gbk", "utf-16-le"):
        try:
            return data.decode(fallback)
        except UnicodeDecodeError:
            continue
    return data.decode("utf-8", errors="replace")


def _extract_xp3_ks_files(
    xp3_path: str, max_files: Optional[int] = None, encoding: str = "",
) -> List[Tuple[str, str]]:
    """Extract all unencrypted .ks files from an XP3 archive as (entry_name, decoded_text)."""
    extracted: List[Tuple[str, str]] = []
    with open(xp3_path, "rb") as f:
        magic = f.read(11)
        if magic != XP3_MAGIC:
            raise ValueError(f"Unsupported XP3 magic in {xp3_path}: {magic!r}")
        idx_off = struct.unpack("<Q", f.read(8))[0]
        f.seek(idx_off)
        flags = struct.unpack("<B", f.read(1))[0]
        if flags == 0x80:
            _sz = struct.unpack("<Q", f.read(8))[0]
            real_off = struct.unpack("<Q", f.read(8))[0]
            f.seek(real_off)
            flags = struct.unpack("<B", f.read(1))[0]
        if flags & 1:
            csz, _usz = struct.unpack("<QQ", f.read(16))
            raw_index = zlib.decompress(f.read(csz))
        else:
            usz = struct.unpack("<Q", f.read(8))[0]
            raw_index = f.read(usz)

        pos = 0
        while pos + 12 <= len(raw_index):
            if max_files is not None and len(extracted) >= max_files:
                break
            tag = raw_index[pos : pos + 4]
            clen = struct.unpack("<Q", raw_index[pos + 4 : pos + 12])[0]
            chunk = raw_index[pos + 12 : pos + 12 + clen]
            pos += 12 + clen
            if tag != b"File":
                continue

            entry_name = ""
            is_encrypted = False
            segments: List[Tuple[int, int, int, int]] = []
            p2 = 0
            while p2 + 12 <= len(chunk):
                t2 = chunk[p2 : p2 + 4]
                l2 = struct.unpack("<Q", chunk[p2 + 4 : p2 + 12])[0]
                c2 = chunk[p2 + 12 : p2 + 12 + l2]
                p2 += 12 + l2
                if t2 == b"info" and len(c2) >= 22:
                    eflag = struct.unpack("<I", c2[0:4])[0]
                    is_encrypted = bool(eflag & 0x80000000)
                    name_chars = struct.unpack("<H", c2[20:22])[0]
                    entry_name = c2[22 : 22 + name_chars * 2].decode(
                        "utf-16-le", errors="replace"
                    )
                elif t2 == b"segm":
                    sp = 0
                    while sp + 28 <= len(c2):
                        sflags, soff, sorig, scomp = struct.unpack(
                            "<IQQQ", c2[sp : sp + 28]
                        )
                        segments.append((sflags, soff, sorig, scomp))
                        sp += 28

            if not entry_name or not entry_name.lower().endswith(".ks"):
                continue
            if is_encrypted:
                continue

            buf = bytearray()
            for sflags, soff, _sorig, scomp in segments:
                f.seek(soff)
                seg_data = f.read(scomp)
                if sflags & 7:
                    try:
                        seg_data = zlib.decompress(seg_data)
                    except zlib.error:
                        continue
                buf.extend(seg_data)

            extracted.append((entry_name, _decode_script_bytes(bytes(buf), encoding)))

    return extracted


def _scene_name_from_path(path: str) -> str:
    norm = path.replace("\\", "/")
    base = os.path.splitext(norm)[0]
    return base.strip("/") or "main"


def parse_kag_script(
    text: str,
    scene_name: str = "first",
    source_file: str = "first.ks",
    project: Optional[IRProject] = None,
) -> IRScene:
    """Parse a single KAG3 .ks script string into an IRScene.

    If `project` is provided, also populates `project.unknown_ops` and `project.assets_manifest`.
    """
    ops: List[IROp] = []
    in_iscript = False
    iscript_lines: List[str] = []
    iscript_start_line = 0

    in_macro: Optional[str] = None
    macro_lines: List[str] = []

    active_link: Optional[Dict[str, Any]] = None
    active_link_text: List[str] = []
    active_link_line = 0

    def emit(op: IROp) -> None:
        ops.append(op)
        if op.op == Opcode.UNKNOWN.value and project is not None:
            project.unknown_ops.append(op)

    def reg_asset(cat: str, storage: Any) -> None:
        if project is not None and isinstance(storage, str) and storage.strip():
            project.register_asset(cat, storage.strip())

    def append_choice_option(opt: Dict[str, Any], line_no: int, raw: str) -> None:
        if ops and ops[-1].op == Opcode.CHOICE.value:
            ops[-1].args.setdefault("options", []).append(opt)
        else:
            emit(
                IROp(
                    op=Opcode.CHOICE.value,
                    args={"options": [opt]},
                    source_file=source_file,
                    source_line=line_no,
                    raw=raw,
                )
            )

    def handle_tag(tag_name: str, attrs: Dict[str, Any], line_no: int, raw: str) -> None:
        nonlocal in_iscript, iscript_lines, iscript_start_line
        nonlocal in_macro, macro_lines
        nonlocal active_link, active_link_text, active_link_line

        if tag_name == "iscript":
            in_iscript = True
            iscript_lines = []
            iscript_start_line = line_no
            return
        if tag_name == "endscript":
            in_iscript = False
            script_body = "\n".join(iscript_lines).strip()
            if script_body:
                emit(
                    IROp(
                        op=Opcode.SET_VAR.value,
                        args={"exp": script_body, "kind": "iscript"},
                        source_file=source_file,
                        source_line=iscript_start_line,
                        raw="[iscript]...[endscript]",
                    )
                )
            iscript_lines = []
            return

        if tag_name == "macro":
            in_macro = str(attrs.get("name") or "unnamed")
            macro_lines = []
            return
        if tag_name == "endmacro":
            if project is not None and in_macro:
                macros = project.metadata.setdefault("macros", {})
                macros[in_macro] = "\n".join(macro_lines)
            in_macro = None
            macro_lines = []
            return

        if tag_name == "link":
            active_link = {
                "storage": attrs.get("storage", ""),
                "target": str(attrs.get("target", "")).lstrip("*"),
                "exp": attrs.get("exp", ""),
            }
            active_link_text = []
            active_link_line = line_no
            return
        if tag_name == "endlink":
            if active_link is not None:
                opt = dict(active_link)
                opt["text"] = "".join(active_link_text).strip()
                append_choice_option(opt, active_link_line, raw)
                active_link = None
                active_link_text = []
            return

        if tag_name == "button":
            opt = {
                "text": str(attrs.get("hint") or attrs.get("graphic") or ""),
                "graphic": attrs.get("graphic", ""),
                "storage": attrs.get("storage", ""),
                "target": str(attrs.get("target", "")).lstrip("*"),
                "exp": attrs.get("exp", ""),
            }
            append_choice_option(opt, line_no, raw)
            return

        if tag_name == "bg":
            storage = attrs.get("storage", "")
            reg_asset("bg", storage)
            emit(
                IROp(
                    op=Opcode.BG.value,
                    args={
                        "storage": storage,
                        "time": _to_int_or_raw(attrs.get("time")),
                        "method": attrs.get("method"),
                    },
                    source_file=source_file,
                    source_line=line_no,
                    raw=raw,
                )
            )
            return

        if tag_name == "image":
            storage = attrs.get("storage", "")
            layer = str(attrs.get("layer", "base")).lower()
            if layer == "base":
                reg_asset("bg", storage)
                emit(
                    IROp(
                        op=Opcode.BG.value,
                        args={
                            "storage": storage,
                            "page": attrs.get("page", "fore"),
                        },
                        source_file=source_file,
                        source_line=line_no,
                        raw=raw,
                    )
                )
            else:
                reg_asset("chara", storage)
                emit(
                    IROp(
                        op=Opcode.CHARA.value,
                        args={
                            "action": "show",
                            "storage": storage,
                            "layer": layer,
                            "page": attrs.get("page", "fore"),
                            "left": _to_int_or_raw(attrs.get("left")),
                            "top": _to_int_or_raw(attrs.get("top")),
                            "visible": attrs.get("visible", True),
                        },
                        source_file=source_file,
                        source_line=line_no,
                        raw=raw,
                    )
                )
            return

        if tag_name == "freeimage":
            emit(
                IROp(
                    op=Opcode.CHARA.value,
                    args={
                        "action": "clear",
                        "layer": str(attrs.get("layer", "0")),
                        "page": attrs.get("page", "fore"),
                    },
                    source_file=source_file,
                    source_line=line_no,
                    raw=raw,
                )
            )
            return

        if tag_name in ("playbgm", "fadeinbgm", "xchgbgm"):
            storage = attrs.get("storage", "")
            reg_asset("bgm", storage)
            emit(
                IROp(
                    op=Opcode.BGM.value,
                    args={
                        "storage": storage,
                        "loop": attrs.get("loop", True),
                        "time": _to_int_or_raw(attrs.get("time")),
                    },
                    source_file=source_file,
                    source_line=line_no,
                    raw=raw,
                )
            )
            return

        if tag_name in ("stopbgm", "fadeoutbgm"):
            emit(
                IROp(
                    op=Opcode.STOP_BGM.value,
                    args={"time": _to_int_or_raw(attrs.get("time"))},
                    source_file=source_file,
                    source_line=line_no,
                    raw=raw,
                )
            )
            return

        if tag_name in ("playse", "fadeinse"):
            storage = attrs.get("storage", "")
            reg_asset("se", storage)
            emit(
                IROp(
                    op=Opcode.SE.value,
                    args={
                        "storage": storage,
                        "buf": _to_int_or_raw(attrs.get("buf", 0)),
                        "loop": attrs.get("loop", False),
                    },
                    source_file=source_file,
                    source_line=line_no,
                    raw=raw,
                )
            )
            return

        if tag_name == "stopse":
            emit(IROp(
                op=Opcode.STOP_SE.value, args={"buf": _to_int_or_raw(attrs.get("buf", 0))},
                source_file=source_file, source_line=line_no, raw=raw,
            ))
            return

        if tag_name in ("playvoice", "voice"):
            storage = attrs.get("storage", "")
            reg_asset("voice", storage)
            emit(
                IROp(
                    op=Opcode.VOICE.value,
                    args={"storage": storage},
                    source_file=source_file,
                    source_line=line_no,
                    raw=raw,
                )
            )
            return

        if tag_name == "jump":
            emit(
                IROp(
                    op=Opcode.JUMP.value,
                    args={
                        "storage": attrs.get("storage", ""),
                        "target": str(attrs.get("target", "")).lstrip("*"),
                    },
                    source_file=source_file,
                    source_line=line_no,
                    raw=raw,
                )
            )
            return

        if tag_name == "call":
            emit(
                IROp(
                    op=Opcode.CALL.value,
                    args={
                        "storage": attrs.get("storage", ""),
                        "target": str(attrs.get("target", "")).lstrip("*"),
                    },
                    source_file=source_file,
                    source_line=line_no,
                    raw=raw,
                )
            )
            return

        if tag_name == "return":
            emit(
                IROp(
                    op=Opcode.RETURN.value,
                    args={},
                    source_file=source_file,
                    source_line=line_no,
                    raw=raw,
                )
            )
            return

        if tag_name == "eval":
            emit(
                IROp(
                    op=Opcode.SET_VAR.value,
                    args={"exp": attrs.get("exp", "")},
                    source_file=source_file,
                    source_line=line_no,
                    raw=raw,
                )
            )
            return

        if tag_name in ("if", "elsif", "else", "endif"):
            emit(
                IROp(
                    op=Opcode.IF.value,
                    args={
                        "kind": tag_name,
                        "exp": attrs.get("exp", ""),
                    },
                    source_file=source_file,
                    source_line=line_no,
                    raw=raw,
                )
            )
            return

        if tag_name in ("wait", "wt", "wb", "ws", "wc", "l", "s"):
            emit(
                IROp(
                    op=Opcode.WAIT.value,
                    args={
                        "time": _to_int_or_raw(attrs.get("time")),
                        "kind": tag_name,
                    },
                    source_file=source_file,
                    source_line=line_no,
                    raw=raw,
                )
            )
            return

        if tag_name == "trans":
            emit(
                IROp(
                    op=Opcode.TRANS.value,
                    args={
                        "method": attrs.get("method", "crossfade"),
                        "time": _to_int_or_raw(attrs.get("time", 500)),
                        "rule": attrs.get("rule"),
                    },
                    source_file=source_file,
                    source_line=line_no,
                    raw=raw,
                )
            )
            return

        if tag_name in ("cm", "ct", "er", "p"):
            emit(
                IROp(
                    op=Opcode.CLEAR_TEXT.value,
                    args={"kind": tag_name, "page_break": tag_name == "p"},
                    source_file=source_file,
                    source_line=line_no,
                    raw=raw,
                )
            )
            return

        if tag_name == "ch":
            ch_text = str(attrs.get("text", ""))
            if ch_text:
                emit(
                    IROp(
                        op=Opcode.SAY.value,
                        args={"speaker": "", "text": ch_text},
                        source_file=source_file,
                        source_line=line_no,
                        raw=raw,
                    )
                )
            return

        # Benign formatting tags that don't need IR representation
        if tag_name in ("r", "backlay", "nowait", "endnowait", "resetfont", "font"):
            return

        # Any other tag/macro is recorded as UNKNOWN
        emit(
            IROp(
                op=Opcode.UNKNOWN.value,
                args={"command": tag_name, "attrs": attrs},
                source_file=source_file,
                source_line=line_no,
                raw=raw,
            )
        )

    for line_no, raw_line in enumerate(text.splitlines(), start=1):
        stripped = raw_line.strip()

        if in_iscript:
            if stripped.startswith("@endscript") or "[endscript]" in stripped.lower():
                handle_tag("endscript", {}, line_no, raw_line)
            else:
                iscript_lines.append(raw_line)
            continue

        if in_macro is not None:
            if stripped.startswith("@endmacro") or "[endmacro]" in stripped.lower():
                handle_tag("endmacro", {}, line_no, raw_line)
            else:
                macro_lines.append(raw_line)
            continue

        if not stripped or stripped.startswith(";"):
            continue

        # Label line: *label_name|optional_title
        if stripped.startswith("*"):
            label_body = stripped[1:]
            if "|" in label_body:
                lbl_name, lbl_title = label_body.split("|", 1)
            else:
                lbl_name, lbl_title = label_body, ""
            emit(
                IROp(
                    op=Opcode.LABEL.value,
                    args={"name": lbl_name.strip(), "title": lbl_title.strip()},
                    source_file=source_file,
                    source_line=line_no,
                    raw=raw_line,
                )
            )
            continue

        # Single-line @tag command
        if stripped.startswith("@"):
            tag_name, attrs = _parse_tag_body(stripped[1:])
            if tag_name:
                handle_tag(tag_name, attrs, line_no, raw_line)
            continue

        # Mixed dialogue and inline [tag] line
        tokens = _tokenize_kag_line(raw_line)
        for kind, val in tokens:
            if kind == "tag":
                tag_name, attrs = _parse_tag_body(val)
                if tag_name:
                    handle_tag(tag_name, attrs, line_no, f"[{val}]")
            else:
                if active_link is not None:
                    active_link_text.append(val)
                    continue
                cleaned = val.strip()
                if not cleaned:
                    continue
                speaker = ""
                dialogue = cleaned
                m_sp = _SPEAKER_BRACKET_RE.match(cleaned)
                if m_sp:
                    speaker = m_sp.group(1).strip()
                    dialogue = m_sp.group(2).strip()
                emit(
                    IROp(
                        op=Opcode.SAY.value,
                        args={"speaker": speaker, "text": dialogue},
                        source_file=source_file,
                        source_line=line_no,
                        raw=val,
                    )
                )

    return IRScene(name=scene_name, ops=ops)


def parse_kag_texts(
    scripts: Dict[str, str],
    title: str = "Untitled KAG Project",
    resolution: Tuple[int, int] = (800, 600),
) -> IRProject:
    """Parse a mapping of {filename: kag_script_text} into an IRProject."""
    project = IRProject(
        title=title,
        source_engine="kag3",
        resolution=resolution,
    )
    for fname, content in scripts.items():
        scene = parse_kag_script(
            content,
            scene_name=_scene_name_from_path(fname),
            source_file=fname,
            project=project,
        )
        project.scenes.append(scene)
    return project


def parse_kag_xp3(
    xp3_path: str,
    title: Optional[str] = None,
    max_files: Optional[int] = None,
    resolution: Tuple[int, int] = (800, 600),
    encoding: str = "",
) -> IRProject:
    """Parse all unencrypted .ks scripts from an XP3 archive into an IRProject."""
    proj_title = title or os.path.basename(os.path.dirname(os.path.abspath(xp3_path))) or "KAG3 XP3"
    project = IRProject(
        title=proj_title,
        source_engine="kag3",
        resolution=resolution,
        metadata={"source_archive": os.path.abspath(xp3_path)},
    )
    ks_files = _extract_xp3_ks_files(xp3_path, max_files=max_files, encoding=encoding)
    for entry_name, content in ks_files:
        scene = parse_kag_script(
            content,
            scene_name=_scene_name_from_path(entry_name),
            source_file=entry_name,
            project=project,
        )
        project.scenes.append(scene)
    project.metadata["ks_files_parsed"] = len(ks_files)
    return project


def parse_kag_directory(
    root_dir: str,
    title: Optional[str] = None,
    resolution: Tuple[int, int] = (800, 600),
    encoding: str = "",
) -> IRProject:
    """Parse all .ks files in a directory tree into an IRProject."""
    proj_title = title or os.path.basename(os.path.abspath(root_dir)) or "KAG3 Project"
    project = IRProject(
        title=proj_title,
        source_engine="kag3",
        resolution=resolution,
        metadata={"source_dir": os.path.abspath(root_dir)},
    )
    ks_paths: List[str] = []
    for dirpath, _dirnames, filenames in os.walk(root_dir):
        for fn in sorted(filenames):
            if fn.lower().endswith(".ks"):
                ks_paths.append(os.path.join(dirpath, fn))
    ks_paths.sort()
    for full_path in ks_paths:
        rel = os.path.relpath(full_path, root_dir).replace("\\", "/")
        with open(full_path, "rb") as f:
            text = _decode_script_bytes(f.read(), encoding)
        scene = parse_kag_script(
            text,
            scene_name=_scene_name_from_path(rel),
            source_file=rel,
            project=project,
        )
        project.scenes.append(scene)
    return project


def parse_kag(
    source: str,
    title: Optional[str] = None,
    resolution: Tuple[int, int] = (800, 600),
    max_files: Optional[int] = None,
) -> IRProject:
    """Unified entry point: parse an XP3 path, .ks file path, directory, or raw KAG text."""
    if os.path.isfile(source):
        lower = source.lower()
        if lower.endswith(".xp3"):
            return parse_kag_xp3(source, title=title, max_files=max_files, resolution=resolution)
        with open(source, "rb") as f:
            text = _decode_script_bytes(f.read())
        fname = os.path.basename(source)
        return parse_kag_texts(
            {fname: text},
            title=title or os.path.splitext(fname)[0],
            resolution=resolution,
        )
    if os.path.isdir(source):
        return parse_kag_directory(source, title=title, resolution=resolution)
    return parse_kag_texts(
        {"first.ks": source},
        title=title or "Inline KAG3",
        resolution=resolution,
    )
