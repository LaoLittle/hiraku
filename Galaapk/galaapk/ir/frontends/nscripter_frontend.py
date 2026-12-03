"""NScripter / ONScripter (nscript.dat ^0x84 or plain 0.txt) frontend -> Unified IR."""
from __future__ import annotations

import os
import re
from typing import Any, Dict, List, Optional, Tuple

from galaapk.encoding_tools import detect_bytes_encoding
from galaapk.ir.schema import IROp, IRProject, IRScene, Opcode
from galaapk.ir.nscripter_sprites import sprite_action


_MODE_RESOLUTIONS: Dict[str, Tuple[int, int]] = {
    "mode640": (640, 480),
    "mode800": (800, 600),
    "mode1024": (1024, 768),
    "mode1280": (1280, 720),
    "mode1920": (1920, 1080),
}

_COLOR_KEYWORDS = frozenset({"black", "white"})
_NUMALIAS = re.compile(r"numalias\s+([a-z_][a-z0-9_]*)\s*,\s*(-?\d+)", re.I)
_ALIAS_TOKEN = re.compile(r'"[^"]*"|(?<![\w$%])%?[a-zA-Z_][a-zA-Z_0-9]*')

# ASCII command identifier at start of statement
_CMD_RE = re.compile(r"^([A-Za-z_][A-Za-z0-9_]*)(?:\s+(.*))?$")

# Fullwidth / Japanese / Chinese speaker pattern e.g. 【Name】Text
_SPEAKER_BRACKET_RE = re.compile(r"^【([^】]{1,32})】\s*(.*)$")


def decode_nscript_dat(data: bytes, encoding: str = "") -> Tuple[str, str]:
    """XOR-decode nscript.dat bytes (^ 0x84) and auto-detect GBK / Shift-JIS / UTF-8.

    Returns:
        (decoded_text, detected_encoding)
    """
    decoded_bytes = bytes(b ^ 0x84 for b in data)
    return _decode_nscripter_bytes(decoded_bytes, encoding)


def _decode_nscripter_bytes(data: bytes, encoding: str = "") -> Tuple[str, str]:
    if encoding:
        return data.decode(encoding).removeprefix("\ufeff"), encoding
    enc, _bom, _conf = detect_bytes_encoding(data)
    if enc in ("utf-8-sig", "utf-8", "gbk", "cp932", "utf-16-le", "utf-16-be", "ascii"):
        try:
            return data.decode(enc), enc
        except UnicodeDecodeError:
            pass
    for fallback in ("gbk", "cp932", "utf-8-sig"):
        try:
            return data.decode(fallback), fallback
        except UnicodeDecodeError:
            continue
    return data.decode("gbk", errors="replace"), "gbk-replace"


def _strip_inline_comment(line: str) -> str:
    """Strip unquoted ';' comment from an NScripter line."""
    in_quote = False
    for i, ch in enumerate(line):
        if ch == '"':
            in_quote = not in_quote
        elif ch == ";" and not in_quote:
            return line[:i]
    return line


def _split_colon_statements(line: str) -> List[str]:
    """Split a line by unquoted ':' except inside an `if`/`notif` command tail."""
    stripped = line.strip()
    if not stripped:
        return []
    # Do not split `if` / `notif` lines blindly because `then` clause can chain with `:`
    lower = stripped.lower()
    if lower.startswith("if ") or lower.startswith("notif "):
        return [stripped]
    # Dialogue lines (non-ASCII start or backtick) should not be split on ':'
    if stripped[0] == "`" or ord(stripped[0]) > 127:
        return [stripped]

    parts: List[str] = []
    buf: List[str] = []
    in_quote = False
    for ch in stripped:
        if ch == '"':
            in_quote = not in_quote
            buf.append(ch)
        elif ch == ":" and not in_quote:
            stmt = "".join(buf).strip()
            if stmt:
                parts.append(stmt)
            buf.clear()
        else:
            buf.append(ch)
    tail = "".join(buf).strip()
    if tail:
        parts.append(tail)
    return parts


def _split_csv_args(param_str: str) -> List[str]:
    """Split NScripter comma-separated arguments respecting double quotes."""
    args: List[str] = []
    buf: List[str] = []
    in_quote = False
    for ch in param_str:
        if ch == '"':
            in_quote = not in_quote
            buf.append(ch)
        elif ch == "," and not in_quote:
            args.append("".join(buf).strip())
            buf.clear()
        else:
            buf.append(ch)
    if buf or param_str.endswith(","):
        args.append("".join(buf).strip())
    return [a for a in args if a != ""]


def _unquote(val: str) -> str:
    s = val.strip()
    if len(s) >= 2 and s[0] == '"' and s[-1] == '"':
        return s[1:-1]
    return s


def _is_asset_path(val: str) -> bool:
    s = val.strip()
    if not s:
        return False
    if s.lower() in _COLOR_KEYWORDS or s.startswith("#"):
        return False
    # Strip ONScripter sprite tag prefix like ":a;image.bmp" or ":l/4,160,0;cursor.bmp"
    return True


def _clean_nscripter_asset(val: str) -> str:
    s = _unquote(val).strip()
    if s.startswith(":") and ";" in s:
        s = s.split(";", 1)[1].strip()
    return s


def _to_int_or_raw(val: Optional[str]) -> Any:
    if val is None:
        return None
    s = val.strip()
    try:
        return int(s)
    except ValueError:
        return s


def _split_if_condition_and_then(rest: str) -> Tuple[str, str]:
    """Split NScripter `if <cond> <then_cmd>` into (condition, then_cmd).

    In NScripter, conditions use variables (%var, $var, numbers, strings) and
    operators (==, !=, <=, >=, <, >, =, &&, ||) followed by the action command.
    """
    tokens = rest.strip()
    # Common pattern: find first command keyword / label / action after condition tokens
    # Scan tokens: var/literal [op var/literal (&&/|| var/literal op var/literal)*] <action...>
    m = re.match(
        r"""^((?:[%$?A-Za-z0-9_"\.\-]+\s*(?:==|!=|<>|<=|>=|<|>|=)\s*[%$?A-Za-z0-9_"\.\-]+)(?:\s*(?:&&|\|\||&|\|)\s*[%$?A-Za-z0-9_"\.\-]+\s*(?:==|!=|<>|<=|>=|<|>|=)\s*[%$?A-Za-z0-9_"\.\-]+)*)\s+(.*)$""",
        tokens,
    )
    if m:
        return m.group(1).strip(), m.group(2).strip()
    # Fallback: single-token condition (e.g. `if %flag goto *lbl`)
    parts = tokens.split(None, 1)
    if len(parts) == 2:
        return parts[0], parts[1]
    return tokens, ""


def _looks_like_dialogue(stmt: str) -> bool:
    """Return True if an NScripter statement is dialogue/narration text."""
    if not stmt:
        return False
    first = stmt[0]
    if first == "`":
        return True
    if ord(first) > 127:
        return True
    if first in ("\\", "@", "/", "~"):
        return False
    # Check if it starts with a quote or punctuation like 「 or (
    if first in ('"', "'", "(", "["):
        return True
    # Pure ASCII command starts with [A-Za-z_]
    return False


def parse_nscripter_text(
    text: str,
    title: str = "Untitled NScripter",
    source_file: str = "nscript.dat",
    encoding: str = "unknown",
) -> IRProject:
    """Parse decoded NScripter script text into an IRProject."""
    project = IRProject(
        title=title,
        source_engine="nscripter",
        resolution=(800, 600),
        metadata={"source_file": source_file, "detected_encoding": encoding},
    )
    ops: List[IROp] = []
    source_lines = text.splitlines()
    definitions: dict[str, set[int]] = {}
    alias_lines = {}
    in_define = False
    for number, line in enumerate(source_lines, 1):
        statement = _strip_inline_comment(line).strip()
        if statement.startswith("*"):
            in_define = statement.casefold() == "*define"
        elif in_define and (match := _NUMALIAS.fullmatch(statement)):
            name = match[1].casefold()
            definitions.setdefault(name, set()).add(int(match[2]))
            alias_lines[number] = name
    aliases = {name: next(iter(values)) for name, values in definitions.items() if len(values) == 1}

    def resolve_aliases(value: str) -> str:
        def replace(match: re.Match) -> str:
            token = match[0]
            number = aliases.get(token.lstrip("%").casefold())
            if number is None or (token.startswith("%") and number < 0):
                return token
            return ("%" if token.startswith("%") else "") + str(number)

        return _ALIAS_TOKEN.sub(replace, value)

    project.metadata["numeric_aliases"] = len(aliases)

    def emit(op: IROp) -> None:
        ops.append(op)
        if op.op == Opcode.UNKNOWN.value:
            project.unknown_ops.append(op)

    for line_no, raw_line in enumerate(source_lines, start=1):
        if alias_lines.get(line_no) in aliases:
            continue
        stripped_raw = raw_line.strip()
        if not stripped_raw:
            continue

        # Check top-level mode directive comment e.g. `;mode800`
        if stripped_raw.startswith(";"):
            directive = stripped_raw[1:].strip().lower()
            for mode_key, res in _MODE_RESOLUTIONS.items():
                if directive.startswith(mode_key):
                    project.resolution = res
                    break
            continue

        # Dialogue lines may contain semicolons in fullwidth or text, so check before stripping comments
        if _looks_like_dialogue(stripped_raw):
            text_val = stripped_raw
            if text_val.startswith("`"):
                text_val = text_val[1:]
            page_break = False
            click_wait = False
            if text_val.endswith("\\"):
                page_break = True
                text_val = text_val[:-1]
            elif text_val.endswith("@"):
                click_wait = True
                text_val = text_val[:-1]
            elif text_val.endswith("/"):
                text_val = text_val[:-1]

            cleaned = text_val.strip()
            if cleaned:
                speaker = ""
                dialogue = cleaned
                m_sp = _SPEAKER_BRACKET_RE.match(cleaned)
                if m_sp:
                    speaker = m_sp.group(1).strip()
                    dialogue = m_sp.group(2).strip()
                emit(
                    IROp(
                        op=Opcode.SAY.value,
                        args={
                            "speaker": speaker,
                            "text": dialogue,
                            "page_break": page_break,
                            "click_wait": click_wait,
                        },
                        source_file=source_file,
                        source_line=line_no,
                        raw=raw_line,
                    )
                )
            elif page_break:
                emit(
                    IROp(
                        op=Opcode.CLEAR_TEXT.value,
                        args={"page_break": True},
                        source_file=source_file,
                        source_line=line_no,
                        raw=raw_line,
                    )
                )
            continue

        no_comment = _strip_inline_comment(raw_line).strip()
        if not no_comment:
            continue

        for stmt in _split_colon_statements(no_comment):
            if not stmt:
                continue

            # Standalone page break / click wait / tilde
            if stmt == "\\":
                emit(
                    IROp(
                        op=Opcode.CLEAR_TEXT.value,
                        args={"page_break": True},
                        source_file=source_file,
                        source_line=line_no,
                        raw=stmt,
                    )
                )
                continue
            if stmt == "@":
                emit(
                    IROp(
                        op=Opcode.WAIT.value,
                        args={"click": True},
                        source_file=source_file,
                        source_line=line_no,
                        raw=stmt,
                    )
                )
                continue
            if stmt in ("~", "/"):
                continue

            # Label: *label_name
            if stmt.startswith("*"):
                lbl = stmt[1:].strip()
                if lbl:
                    emit(
                        IROp(
                            op=Opcode.LABEL.value,
                            args={"name": lbl},
                            source_file=source_file,
                            source_line=line_no,
                            raw=stmt,
                        )
                    )
                continue

            # Check dialogue again (in case a colon-split piece is dialogue)
            if _looks_like_dialogue(stmt):
                cleaned = stmt.lstrip("`").rstrip("\\@/").strip()
                if cleaned:
                    emit(
                        IROp(
                            op=Opcode.SAY.value,
                            args={"speaker": "", "text": cleaned},
                            source_file=source_file,
                            source_line=line_no,
                            raw=stmt,
                        )
                    )
                continue

            m_cmd = _CMD_RE.match(stmt)
            if not m_cmd:
                # Treat remaining non-command text as dialogue if it has content
                cleaned = stmt.rstrip("\\@/").strip()
                if cleaned:
                    emit(
                        IROp(
                            op=Opcode.SAY.value,
                            args={"speaker": "", "text": cleaned},
                            source_file=source_file,
                            source_line=line_no,
                            raw=stmt,
                        )
                    )
                continue

            cmd = m_cmd.group(1).lower()
            rest = (m_cmd.group(2) or "").strip()

            if cmd in ("lsp", "lsph", "vsp", "csp") and (sprite := sprite_action(f"{cmd} {resolve_aliases(rest)}")):
                if storage := sprite.args.get("storage"):
                    project.register_asset("chara", storage)
                emit(IROp(sprite.op, sprite.args, source_file, line_no, stmt))
                continue

            if cmd == "caption":
                cap = _unquote(rest)
                if cap:
                    project.title = cap
                continue

            if cmd == "bg":
                parts = _split_csv_args(rest)
                storage = _clean_nscripter_asset(parts[0]) if parts else ""
                effect = _to_int_or_raw(parts[1]) if len(parts) > 1 else None
                if _is_asset_path(storage):
                    project.register_asset("bg", storage)
                emit(
                    IROp(
                        op=Opcode.BG.value,
                        args={"storage": storage, "effect": effect},
                        source_file=source_file,
                        source_line=line_no,
                        raw=stmt,
                    )
                )
                continue

            if cmd == "ld":
                parts = _split_csv_args(rest)
                pos = parts[0].strip().lower() if parts else "c"
                storage = _clean_nscripter_asset(parts[1]) if len(parts) > 1 else ""
                effect = _to_int_or_raw(parts[2]) if len(parts) > 2 else None
                if _is_asset_path(storage):
                    project.register_asset("chara", storage)
                emit(
                    IROp(
                        op=Opcode.CHARA.value,
                        args={
                            "action": "show",
                            "pos": pos,
                            "storage": storage,
                            "effect": effect,
                        },
                        source_file=source_file,
                        source_line=line_no,
                        raw=stmt,
                    )
                )
                continue

            if cmd == "cl":
                parts = _split_csv_args(rest)
                pos = parts[0].strip().lower() if parts else "a"
                effect = _to_int_or_raw(parts[1]) if len(parts) > 1 else None
                emit(
                    IROp(
                        op=Opcode.CHARA.value,
                        args={"action": "clear", "pos": pos, "effect": effect},
                        source_file=source_file,
                        source_line=line_no,
                        raw=stmt,
                    )
                )
                continue

            if cmd in ("bgm", "mp3", "mp3loop", "bgmplay", "play"):
                parts = _split_csv_args(rest)
                storage = _clean_nscripter_asset(parts[0]) if parts else ""
                if _is_asset_path(storage):
                    project.register_asset("bgm", storage)
                emit(
                    IROp(
                        op=Opcode.BGM.value,
                        args={
                            "storage": storage,
                            "loop": cmd in ("bgm", "mp3loop", "bgmplay"),
                        },
                        source_file=source_file,
                        source_line=line_no,
                        raw=stmt,
                    )
                )
                continue

            if cmd in ("stop", "bgmstop", "mp3stop", "mp3fadeout"):
                parts = _split_csv_args(rest)
                emit(
                    IROp(
                        op=Opcode.STOP_BGM.value,
                        args={
                            "time": _to_int_or_raw(parts[0]) if parts else None,
                            "kind": cmd,
                        },
                        source_file=source_file,
                        source_line=line_no,
                        raw=stmt,
                    )
                )
                continue

            if cmd in ("dwave", "dwaveloop", "wave", "waveloop"):
                parts = _split_csv_args(rest)
                if cmd in ("dwave", "dwaveloop") and len(parts) >= 2:
                    channel = _to_int_or_raw(parts[0])
                    storage = _clean_nscripter_asset(parts[1])
                else:
                    channel = 0
                    storage = _clean_nscripter_asset(parts[0]) if parts else ""
                if _is_asset_path(storage):
                    project.register_asset("se", storage)
                emit(
                    IROp(
                        op=Opcode.SE.value,
                        args={
                            "storage": storage,
                            "channel": channel,
                            "loop": cmd in ("dwaveloop", "waveloop"),
                        },
                        source_file=source_file,
                        source_line=line_no,
                        raw=stmt,
                    )
                )
                continue

            if cmd in ("dwavestop", "wavestop"):
                channel = _to_int_or_raw(rest.strip()) if cmd == "dwavestop" else 0
                if isinstance(channel, int) and channel >= 0:
                    emit(IROp(
                        op=Opcode.STOP_SE.value, args={"channel": channel},
                        source_file=source_file, source_line=line_no, raw=stmt,
                    ))
                    continue

            if cmd in ("select", "csel"):
                parts = _split_csv_args(rest)
                options: List[Dict[str, Any]] = []
                for idx in range(0, len(parts) - 1, 2):
                    opt_text = _unquote(parts[idx])
                    opt_target = parts[idx + 1].strip().lstrip("*")
                    options.append({"text": opt_text, "target": opt_target})
                emit(
                    IROp(
                        op=Opcode.CHOICE.value,
                        args={"options": options, "kind": cmd},
                        source_file=source_file,
                        source_line=line_no,
                        raw=stmt,
                    )
                )
                continue

            if cmd == "goto":
                target = rest.strip().lstrip("*")
                emit(
                    IROp(
                        op=Opcode.JUMP.value,
                        args={"target": target},
                        source_file=source_file,
                        source_line=line_no,
                        raw=stmt,
                    )
                )
                continue

            if cmd == "gosub":
                target = rest.strip().lstrip("*")
                emit(
                    IROp(
                        op=Opcode.CALL.value,
                        args={"target": target},
                        source_file=source_file,
                        source_line=line_no,
                        raw=stmt,
                    )
                )
                continue

            if cmd == "return":
                emit(
                    IROp(
                        op=Opcode.RETURN.value,
                        args={},
                        source_file=source_file,
                        source_line=line_no,
                        raw=stmt,
                    )
                )
                continue

            if cmd in ("mov", "add", "sub", "mul", "div"):
                parts = _split_csv_args(rest)
                var = resolve_aliases(parts[0]) if parts else ""
                val = _unquote(resolve_aliases(parts[1])) if len(parts) > 1 else ""
                emit(
                    IROp(
                        op=Opcode.SET_VAR.value,
                        args={"op": cmd, "var": var, "value": val},
                        source_file=source_file,
                        source_line=line_no,
                        raw=stmt,
                    )
                )
                continue

            if cmd in ("inc", "dec"):
                var = resolve_aliases(rest.strip())
                emit(
                    IROp(
                        op=Opcode.SET_VAR.value,
                        args={"op": cmd, "var": var, "value": 1 if cmd == "inc" else -1},
                        source_file=source_file,
                        source_line=line_no,
                        raw=stmt,
                    )
                )
                continue

            if cmd in ("if", "notif"):
                cond, then_raw = _split_if_condition_and_then(rest)
                command, _, arguments = then_raw.partition(" ")
                then_compiled = then_raw
                if command.lower() in ("mov", "add", "sub", "mul", "inc", "dec", "lsp", "lsph", "vsp", "csp"):
                    then_compiled = f"{command} {resolve_aliases(arguments)}".strip()
                sprite = sprite_action(then_compiled)
                if sprite and (storage := sprite.args.get("storage")):
                    project.register_asset("chara", storage)
                emit(
                    IROp(
                        op=Opcode.IF.value,
                        args={
                            "condition": resolve_aliases(cond),
                            "then_raw": then_raw,
                            "then_compiled": then_compiled,
                            "then_op": sprite.to_dict() if sprite else None,
                            "negated": cmd == "notif",
                        },
                        source_file=source_file,
                        source_line=line_no,
                        raw=stmt,
                    )
                )
                continue

            if cmd in ("wait", "delay", "waittimer"):
                parts = _split_csv_args(rest)
                emit(
                    IROp(
                        op=Opcode.WAIT.value,
                        args={
                            "time": _to_int_or_raw(parts[0]) if parts else 0,
                            "kind": cmd,
                        },
                        source_file=source_file,
                        source_line=line_no,
                        raw=stmt,
                    )
                )
                continue

            if cmd == "print":
                parts = _split_csv_args(rest)
                emit(
                    IROp(
                        op=Opcode.TRANS.value,
                        args={"effect": _to_int_or_raw(parts[0]) if parts else 1},
                        source_file=source_file,
                        source_line=line_no,
                        raw=stmt,
                    )
                )
                continue

            if cmd in ("br", "textclear"):
                emit(
                    IROp(
                        op=Opcode.CLEAR_TEXT.value,
                        args={"kind": cmd},
                        source_file=source_file,
                        source_line=line_no,
                        raw=stmt,
                    )
                )
                continue

            # Unrecognized / engine-specific command
            emit(
                IROp(
                    op=Opcode.UNKNOWN.value,
                    args={"command": cmd, "params": rest},
                    source_file=source_file,
                    source_line=line_no,
                    raw=stmt,
                )
            )

    scene_name = os.path.splitext(os.path.basename(source_file))[0] or "nscript"
    project.scenes.append(IRScene(name=scene_name, ops=ops))
    return project


def parse_nscripter_file(
    path: str,
    title: Optional[str] = None,
    encoding: str = "",
) -> IRProject:
    """Parse an NScripter `nscript.dat` (XOR 0x84) or plain `0.txt` file into an IRProject."""
    with open(path, "rb") as f:
        raw = f.read()

    lower = os.path.basename(path).lower()
    if lower.endswith(".dat"):
        text, enc = decode_nscript_dat(raw, encoding)
    else:
        text, enc = _decode_nscripter_bytes(raw, encoding)

    default_title = title or os.path.basename(os.path.dirname(os.path.abspath(path))) or "NScripter"
    project = parse_nscripter_text(
        text,
        title=default_title,
        source_file=os.path.basename(path),
        encoding=enc,
    )
    if title:
        project.title = title
    project.metadata["source_path"] = os.path.abspath(path)
    return project


def parse_nscripter(source: str, title: Optional[str] = None, encoding: str = "") -> IRProject:
    """Unified entry point: parse a file path (`nscript.dat` / `0.txt`) or raw NScripter text."""
    if os.path.isfile(source):
        return parse_nscripter_file(source, title=title, encoding=encoding)
    if os.path.isdir(source):
        names = {name.casefold(): name for name in sorted(os.listdir(source))}
        for cand in ("nscript.dat", "0.txt", "00.txt"):
            if cand in names and os.path.isfile(p := os.path.join(source, names[cand])):
                return parse_nscripter_file(p, title=title, encoding=encoding)
        raise FileNotFoundError(f"No nscript.dat or 0.txt found in {source}")
    return parse_nscripter_text(source, title=title or "Inline NScripter")
