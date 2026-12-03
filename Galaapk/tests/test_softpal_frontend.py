from __future__ import annotations

import struct
import tempfile
import unittest
from pathlib import Path

from galaapk.ir.frontends.softpal_frontend import (
    NO_NAME,
    decrypt_text,
    parse_softpal,
    parse_text_table,
)


def _encrypt_text(plain: bytes) -> bytes:
    """Apply the inverse of decrypt_text so a synthetic archive matches real data."""
    buffer = bytearray(plain)
    shift = 4
    for index in range(16, len(buffer) - 4, 4):
        dword = int.from_bytes(buffer[index:index + 4], "little") ^ 0x084DF873 ^ 0xFF987DEE
        buffer[index:index + 4] = dword.to_bytes(4, "little")
        byte = buffer[index]
        buffer[index] = ((byte >> (shift % 8)) | (byte << (8 - (shift % 8)))) & 0xFF
        shift += 1
    return bytes(buffer)


def _text_table(texts: list[bytes]) -> tuple[bytes, list[int]]:
    """Lay out ``rows`` sequentially (4-byte index + text + NUL) and return their offsets."""
    buffer = bytearray(b"$TEXT_LIST__" + b"\x00" * 4)
    offsets: list[int] = []
    for text in texts:
        offsets.append(len(buffer))
        buffer.extend(b"\x00" * 4 + text + b"\x00")
    struct.pack_into("<I", buffer, 12, len(buffer))
    return bytes(buffer), offsets


def _show_text_opcode(text_offset: int, name_offset: int, kind: bytes = b"\x02\x00") -> bytes:
    """32-byte show-text bytecode: 24 operand bytes, then the marker, kind and selector."""
    return (
        b"\x00" * 4 + struct.pack("<I", text_offset) + b"\x00" * 4
        + struct.pack("<I", name_offset) + b"\x00" * 8
        + b"\x17\x00\x01\x00" + kind + b"\x02\x00"
    )


def _build_pac(entries: dict[str, bytes]) -> bytes:
    table_end = 2052 + 40 * len(entries)
    body = bytearray()
    records = bytearray()
    offset = table_end
    for name, data in entries.items():
        encoded = name.encode("ascii")
        records.extend(encoded.ljust(32, b"\x00") + struct.pack("<II", len(data), offset))
        body.extend(data)
        offset += len(data)
    header = bytearray(b"PAC " + b"\x00" * 4 + b"\x00" * 4)
    header.extend(b"\x00" * (2052 - len(header)))
    return bytes(header + records + body)


class SoftpalFrontendTest(unittest.TestCase):
    def test_text_table_survives_the_scramble_roundtrip(self) -> None:
        plain, offsets = _text_table(["テストです".encode("cp932"), "名前".encode("cp932")])
        scrambled = _encrypt_text(plain)
        self.assertNotEqual(scrambled[16:24], plain[16:24])
        self.assertEqual(parse_text_table(decrypt_text(scrambled)), {
            offsets[0]: "テストです".encode("cp932"),
            offsets[1]: "名前".encode("cp932"),
        })

    def test_script_bytecodes_become_dialogue_with_speakers(self) -> None:
        table, offsets = _text_table([
            "ダミー".encode("cp932"),
            "「やーっと起きた」<br>　朝だ。".encode("cp932"),
            "少女".encode("cp932"),
            "名前なしの地の文".encode("cp932"),
        ])
        script = b"Sv20" + b"\x00" * 20
        script += _show_text_opcode(offsets[1], offsets[2])
        script += _show_text_opcode(offsets[3], NO_NAME, kind=b"\x0f\x00")

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "data.pac").write_bytes(_build_pac({
                "SCRIPT.SRC": script,
                "TEXT.DAT": _encrypt_text(table),
            }))
            project = parse_softpal(str(root), title="Softpal")

        self.assertEqual(project.source_engine, "Softpal")
        ops = [op for scene in project.scenes for op in scene.ops]
        self.assertEqual([op.args["speaker"] for op in ops], ["少女", ""])
        self.assertEqual(ops[0].args["text"], "「やーっと起きた」\n　朝だ。")
        self.assertEqual(ops[1].args["text"], "名前なしの地の文")

    def test_missing_script_archive_reports_a_clear_error(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "data.pac").write_bytes(
                _build_pac({"TEXT.DAT": _encrypt_text(_text_table([b"x"])[0])})
            )
            with self.assertRaisesRegex(ValueError, "SCRIPT.SRC"):
                parse_softpal(str(root), title="Softpal")


if __name__ == "__main__":
    unittest.main()
