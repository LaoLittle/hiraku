"""Translate declarative Artemis AST tables without executing game Lua."""
from __future__ import annotations

import re
from pathlib import Path, PurePosixPath

from ...artemis_pfs import artemis_entries, decode_pfs_chunk
from ..schema import IROp, IRProject, IRScene, Opcode


_TOKEN = re.compile(
    r'(?P<skip>\s+|--\[\[.*?\]\]|--[^\n]*)|'
    r'(?P<string>"(?:\\.|[^"\\])*"|\'(?:\\.|[^\'\\])*\')|'
    r'(?P<atom>-?\d+(?:\.\d+)?|[A-Za-z_]\w*)|(?P<other>.)',
    re.S,
)
_ESCAPES = {"n": "\n", "r": "\r", "t": "\t"}


def _string(token: str) -> str:
    return re.sub(r"\\(\d{1,3}|.)", lambda m: chr(int(m[1])) if m[1].isdigit()
                  else _ESCAPES.get(m[1], m[1]), token[1:-1], flags=re.S)


class _TableReader:
    def __init__(self, text: str):
        self.tokens = [m[0] for m in _TOKEN.finditer(text) if m.lastgroup != "skip"]
        self.pos = 0

    def peek(self, ahead: int = 0) -> str:
        index = self.pos + ahead
        return self.tokens[index] if index < len(self.tokens) else ""

    def take(self, expected: str = "") -> str:
        token = self.peek()
        if not token or (expected and token != expected):
            raise ValueError(f"AST 语法错误，预期 {expected or '值'}（标记 {self.pos + 1}）")
        self.pos += 1
        return token

    def value(self):
        token = self.take()
        if token in ('}', ']', '=', ',', ';'):
            raise ValueError(f"AST 中出现意外符号（标记 {self.pos}）")
        if token.startswith(('"', "'")):
            return _string(token)
        if token != "{":
            return int(token) if token.lstrip("-").isdigit() else token
        table = {}
        implicit_key = 1
        while self.peek() != "}":
            if self.peek() == "[":
                self.take("[")
                key = self.value()
                if not isinstance(key, (str, int)):
                    raise ValueError("AST 表键无效")
                self.take("]")
                self.take("=")
            elif self.peek(1) == "=":
                key = self.take()
                self.take("=")
            else:
                key = implicit_key
                implicit_key += 1
            table[key] = self.value()
            if self.peek() != "}":
                separator = self.take()
                if separator not in (",", ";"):
                    raise ValueError(f"AST 表缺少分隔符（标记 {self.pos}）")
        self.take("}")
        return table

    def read(self) -> dict:
        fields = {}
        while self.peek():
            key = self.take()
            self.take("=")
            fields[key] = self.value()
            if self.peek() == ";":
                self.take(";")
        return fields


def _items(table):
    if isinstance(table, dict):
        yield from (value for key, value in table.items() if isinstance(key, int))


def _text_ops(text):
    if not isinstance(text, dict):
        return
    locale = next((text[key] for key in ("cn", "zh", "tw", "ja", "en") if text.get(key)), {})
    names = text.get("name", {})
    speaker = next((names.get(key) for key in ("cn", "zh", "tw", "ja", "en", "name")
                    if isinstance(names, dict) and isinstance(names.get(key), str) and names[key]), "")
    for voice in _items(text.get("vo")):
        if isinstance(voice, dict) and voice.get("file"):
            yield Opcode.VOICE, {"storage": voice["file"]}
    for paragraph in _items(locale):
        if isinstance(paragraph, str):
            yield Opcode.SAY, {"speaker": speaker, "text": paragraph}
            continue
        if not isinstance(paragraph, dict):
            continue
        name = next((part for part in _items(paragraph.get("name")) if isinstance(part, str)), speaker)
        parts = []
        for part in _items(paragraph):
            if isinstance(part, str):
                parts.append(part)
            elif isinstance(part, dict) and part.get(1) == "rt2":
                parts.append("\n")
        line = "".join(parts).strip()
        if line:
            yield Opcode.SAY, {"speaker": name, "text": line}


_ARTEMIS_ROOTS = {"bg": "image/bg", "sys": "image/sys", "fg": "image/fg", "ev": "image/ev"}


def _qualify(path_value, file_value) -> str:
    """Join an Artemis ``path`` prefix (``:bg/``, ``:fg/shi/z2/``) with its ``file`` stem."""
    name = str(file_value or "")
    if not name:
        return name
    prefix = str(path_value or "").strip()
    if not prefix:
        return name
    if ":" in prefix:
        _, _, tail = prefix.partition(":")
        parts = [part for part in tail.split("/") if part]
        root = _ARTEMIS_ROOTS.get(parts[0].lower()) if parts else None
        if root is None:
            return name
        parts = [root, *parts[1:]]
    else:
        parts = [part for part in prefix.split("/") if part]
    parts.append(name)
    return "/".join(parts)


def _command(command: dict, text):
    tag = str(command.get(1, ""))
    storage = command.get("file")
    if tag == "text":
        yield from _text_ops(text)
    elif tag in ("bg", "ev") and storage:
        yield Opcode.BG, {"storage": _qualify(command.get("path"), storage)}
    elif tag == "fg":
        mode = command.get("mode")
        slot = command.get("id")
        if not isinstance(slot, int):
            slot = -1
        if mode == -2 or slot == -1:
            yield Opcode.CHARA, {"action": "clear", "sprite_slot": -1 if slot == -1 else slot}
        elif storage:
            args = {
                "action": "show", "sprite_slot": slot,
                "storage": _qualify(command.get("path"), storage),
                "x": command.get("mx") if isinstance(command.get("mx"), int) else 0,
                "y": command.get("my") if isinstance(command.get("my"), int) else 0,
                "opacity": 255, "visible": True,
            }
            if isinstance(command.get("lv"), int):
                args["z"] = command["lv"]
            yield Opcode.CHARA, args
    elif tag == "cgdel":
        slot = command.get("id") if isinstance(command.get("id"), int) else -1
        yield Opcode.CHARA, {"action": "clear", "sprite_slot": -1 if slot == -1 else slot}
    elif tag == "msgoff":
        yield Opcode.CLEAR_TEXT, {"hide_message": True}
    elif tag == "msgon":
        yield Opcode.CLEAR_TEXT, {"hide_message": False}
    elif tag == "extrans" and isinstance(command.get("time"), int):
        yield Opcode.TRANS, {"method": "crossfade", "time": command["time"]}
    elif tag == "bgm" and command.get("stop") == 1:
        yield Opcode.STOP_BGM, {}
    elif tag == "se" and command.get("stop") == 1:
        yield Opcode.STOP_SE, {"buf": command.get("id", 0)}
    elif tag in ("bgm", "se", "vo") and storage:
        yield {"bgm": Opcode.BGM, "se": Opcode.SE, "vo": Opcode.VOICE}[tag], {"storage": storage}
    elif tag in ("wt", "wait") and isinstance(command.get("time"), int):
        yield Opcode.WAIT, {"time": command["time"]}
    elif tag:
        yield Opcode.UNKNOWN, {"command": tag, "artemis_args": {str(k): v for k, v in command.items() if k != 1}}


def _resolution(entries: dict) -> tuple[int, int] | None:
    """Read WIDTH/HEIGHT from the archive's ``system.ini`` when present."""
    entry = entries.get("system.ini")
    if entry is None or isinstance(entry, Path):
        return None
    try:
        with entry.archive.open("rb") as stream:
            stream.seek(entry.offset)
            text = decode_pfs_chunk(stream.read(entry.size), entry.key).decode("utf-8", "replace")
    except OSError:
        return None
    width = re.search(r"(?m)^\s*WIDTH\s*=\s*(\d+)", text)
    height = re.search(r"(?m)^\s*HEIGHT\s*=\s*(\d+)", text)
    if not width or not height:
        return None
    size = (int(width[1]), int(height[1]))
    return size if min(size) >= 320 else None


def parse_artemis(root: str, *, title: str, encoding: str = "") -> IRProject:
    directory = Path(root)
    entries = artemis_entries(directory)
    scripts = {name: entry for name, entry in entries.items() if name.endswith(".ast")}
    for path in directory.rglob("*.ast"):
        if path.is_file() and path.resolve().is_relative_to(directory.resolve()):
            scripts[path.relative_to(directory).as_posix().casefold()] = path
    project = IRProject(title, "Artemis")
    if size := _resolution(entries):
        project.resolution = size
    failures = []
    for name, entry in sorted(scripts.items()):
        try:
            if isinstance(entry, Path):
                data = entry.read_bytes()
            else:
                with entry.archive.open("rb") as stream:
                    stream.seek(entry.offset)
                    data = decode_pfs_chunk(stream.read(entry.size), entry.key)
            try:
                source = data.decode(encoding or "utf-8-sig")
            except UnicodeDecodeError:
                if encoding:
                    raise
                source = data.decode("cp932")
            fields = _TableReader(source.lstrip("\ufeff")).read()
            blocks = fields["ast"]
            if not isinstance(blocks, dict):
                raise ValueError("缺少 AST 场景块")
            legacy_text = blocks.get("text", fields.get("text", {}))
            scene = IRScene(PurePosixPath(name).stem)
            for key, block in blocks.items():
                if not isinstance(block, dict) or not (isinstance(key, int) or str(key).startswith("block_")):
                    continue
                text = block.get("text")
                match = re.fullmatch(r"lang_(\d+)", str(block.get("lang", "")))
                if text is None and match and isinstance(legacy_text, dict):
                    text = legacy_text.get(int(match[1]) + 1)
                line = block.get("line", 0)
                for command in _items(block):
                    if not isinstance(command, dict):
                        continue
                    for opcode, args in _command(command, text):
                        op = IROp(opcode, args, source_file=name, source_line=line if isinstance(line, int) else 0)
                        scene.ops.append(op)
                        if opcode == Opcode.UNKNOWN:
                            project.unknown_ops.append(op)
                        elif "storage" in args:
                            project.register_asset(opcode.value.lower(), args["storage"])
            if scene.ops:
                project.scenes.append(scene)
        except (KeyError, ValueError, LookupError, OSError, RecursionError) as exc:
            failures.append({"file": name, "reason": str(exc)})
    project.metadata.update(
        artemis_script_count=len(scripts),
        artemis_script_errors=failures,
        artemis_binary_script_count=sum(name.endswith((".asb", ".iet")) for name in entries),
        artemis_route_status="partial; original Lua, route selection and custom rendering require manual porting",
    )
    return project
