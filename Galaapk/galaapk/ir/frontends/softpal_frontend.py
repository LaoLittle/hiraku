"""SoftPal (Pal engine) ``data.pac`` frontend -> Unified IR.

The archive index is a flat 40-byte record table (32-byte name, u32 size, u32 offset)
starting at 0x804. ``SCRIPT.SRC`` holds the ``Sv20`` bytecode in the clear, while
``TEXT.DAT`` is scrambled per 4-byte dword; both the record layout and the text
cipher are documented by the SoftPal-Tool reverse-engineering project
(luoyily/SoftPal-Tool, GPL-3.0), which is used here only as a format reference.
"""
from __future__ import annotations

import re
import struct
from pathlib import Path

from ..schema import IROp, IRProject, IRScene, Opcode


PAC_TABLE_START = 2052
PAC_RECORD_SIZE = 40
TEXT_HEADER = 16
_SCRIPT_MAGIC = b"Sv20"
_TEXT_ROW_OPCODE = b"\x17\x00\x01\x00"
_TEXT_SHOW_KINDS = frozenset(
    b"\x02\x00\x0f\x00\x10\x00\x11\x00\x12\x00\x13\x00\x14\x00"[index:index + 2]
    for index in range(0, 14, 2)
)
NO_NAME = 0x0FFFFFFF


class SoftpalArchive:
    """Read-only view over a SoftPal ``.pac`` index."""

    def __init__(self, path: Path):
        self.path = path
        self._stream = path.open("rb")
        header = self._stream.read(PAC_TABLE_START + 4)
        if header[:4] != b"PAC ":
            raise ValueError(f"不支持的 SoftPal PAC 头：{path.name}")
        first_data = struct.unpack_from("<I", header, PAC_TABLE_START)[0]
        self.entries: dict[str, tuple[int, int]] = {}
        position = PAC_TABLE_START
        while position + PAC_RECORD_SIZE <= first_data:
            self._stream.seek(position)
            record = self._stream.read(PAC_RECORD_SIZE)
            if len(record) != PAC_RECORD_SIZE:
                break
            name = record[:32].split(b"\x00", 1)[0]
            if not re.fullmatch(rb"[A-Za-z0-9_\-\.]{1,31}", name):
                break
            size, offset = struct.unpack_from("<II", record, 32)
            self.entries[name.decode("ascii").upper()] = (offset, size)
            position += PAC_RECORD_SIZE

    def read(self, name: str) -> bytes | None:
        entry = self.entries.get(name.upper())
        if entry is None:
            return None
        offset, size = entry
        self._stream.seek(offset)
        return self._stream.read(size)

    def close(self) -> None:
        self._stream.close()


def decrypt_text(data: bytes) -> bytes:
    """Undo the SoftPal TEXT.DAT scramble (rotate one byte, then XOR two dwords)."""
    buffer = bytearray(data)
    shift = 4
    for index in range(TEXT_HEADER, len(buffer) - 4, 4):
        value = buffer[index]
        buffer[index] = ((value << (shift % 8)) | (value >> (8 - (shift % 8)))) & 0xFF
        dword = int.from_bytes(buffer[index:index + 4], "little") ^ 0x084DF873 ^ 0xFF987DEE
        buffer[index:index + 4] = dword.to_bytes(4, "little")
        shift += 1
    return bytes(buffer)


def parse_text_table(data: bytes) -> dict[int, bytes]:
    """Split the decrypted TEXT.DAT into ``offset -> raw CP932 bytes`` rows."""
    rows: dict[int, bytes] = {}
    offset = TEXT_HEADER
    while offset < len(data):
        end = data.find(b"\x00", offset + 4)
        if end == -1:
            end = len(data)
        rows[offset] = data[offset + 4:end]
        offset = end + 1
    return rows


def _decode(raw: bytes, encoding: str) -> str:
    try:
        return raw.decode(encoding)
    except UnicodeDecodeError:
        return raw.decode("cp932", "replace")


def _iter_text_ops(script: bytes):
    """Yield ``(script_offset, text_offset, name_offset)`` for show-text bytecodes."""
    # A show-text bytecode is 24 bytes of operands before the marker, so the first
    # possible marker sits at index 24 and the scan must not slice before that.
    for index in range(24, len(script) - 3, 4):
        if script[index:index + 4] != _TEXT_ROW_OPCODE:
            continue
        low, high = script[index + 4:index + 6], script[index + 6:index + 8]
        if high == b"\x02\x00" and low in _TEXT_SHOW_KINDS:
            start = index - 24
            text_offset = struct.unpack_from("<I", script, start + 4)[0]
            name_offset = struct.unpack_from("<I", script, start + 12)[0]
            yield start, text_offset, name_offset
        elif high == b"\x06\x00" and low == b"\x02\x00":
            start = index - 8
            yield start, struct.unpack_from("<I", script, start + 4)[0], NO_NAME


def parse_softpal(root: str, *, title: str, encoding: str = "") -> IRProject:
    directory = Path(root)
    project = IRProject(title, "Softpal")
    script = texts = None
    for pac in sorted(directory.glob("*.pac")):
        archive = SoftpalArchive(pac)
        try:
            if script is None:
                script = archive.read("SCRIPT.SRC")
            if texts is None:
                texts = archive.read("TEXT.DAT")
        finally:
            archive.close()
        if script is not None and texts is not None:
            break
    if script is None:
        raise ValueError("未在 .pac 归档中找到 SCRIPT.SRC 脚本")
    if texts is None:
        raise ValueError("未在 .pac 归档中找到 TEXT.DAT 文本表")

    rows = parse_text_table(decrypt_text(texts))
    scene: IRScene | None = None
    for index, (_, text_offset, name_offset) in enumerate(_iter_text_ops(script)):
        text = _decode(rows.get(text_offset, b""), encoding or "cp932").replace("<br>", "\n")
        if not text.strip():
            continue
        speaker = "" if name_offset == NO_NAME else _decode(
            rows.get(name_offset, b""), encoding or "cp932"
        ).strip()
        if scene is None:
            scene = IRScene("script")
        scene.ops.append(IROp(
            Opcode.SAY, {"speaker": speaker, "text": text.strip()},
            source_file="SCRIPT.SRC", source_line=index,
        ))
    if scene is not None and scene.ops:
        project.scenes.append(scene)
    project.metadata.update(
        softpal_script_bytes=len(script),
        softpal_text_rows=len(rows),
        softpal_status="dialogue-only; visuals, choices and flow are not yet mapped",
    )
    return project
