"""Read Artemis PF6/PF8 archives without unpacking unrelated files."""
from __future__ import annotations

import hashlib
import re
import struct
from dataclasses import dataclass
from pathlib import Path


@dataclass(frozen=True)
class PfsEntry:
    archive: Path
    name: str
    offset: int
    size: int
    key: bytes


def has_artemis_boot_config(root: Path, entries: dict[str, PfsEntry]) -> bool:
    return (root / "system.ini").is_file() or "system.ini" in entries


def decode_pfs_chunk(data: bytes, key: bytes, offset: int = 0) -> bytes:
    if not key:
        return data
    start = offset % len(key)
    rotated = key[start:] + key[:start]
    mask = (rotated * ((len(data) + len(key) - 1) // len(key)))[:len(data)]
    return (int.from_bytes(data, "little") ^ int.from_bytes(mask, "little")).to_bytes(len(data), "little")


def artemis_entries(root: Path) -> dict[str, PfsEntry]:
    """Load base archives first, then numbered patches in ascending order."""
    archives = []
    for file in root.iterdir():
        match = re.fullmatch(r".+\.pfs(?:\.(\d{3}))?", file.name, re.IGNORECASE)
        if match and file.is_file():
            archives.append((int(match[1]) if match[1] else -1, file.name.casefold(), file))
    entries = {}
    for _, _, archive in sorted(archives):
        for entry in _read_index(archive):
            entries[entry.name.casefold()] = entry
    return entries


def _read_index(archive: Path):
    # PF6/PF8 layout documented by GARbro's Artemis PFS reader.
    size = archive.stat().st_size
    with archive.open("rb") as stream:
        header = stream.read(7)
        if len(header) != 7 or header[:3] not in (b"pf6", b"pf8"):
            raise ValueError(f"不支持的 Artemis PFS 版本：{archive.name}")
        index_size = struct.unpack_from("<I", header, 3)[0]
        if not 4 <= index_size <= min(size - 7, 64 * 1024**2):
            raise ValueError(f"Artemis PFS 索引超出范围：{archive.name}")
        index = stream.read(index_size)
    key = hashlib.sha1(index).digest() if header[:3] == b"pf8" else b""
    count = struct.unpack_from("<I", index)[0]
    position = 4
    for _ in range(count):
        if position + 16 > len(index):
            raise ValueError(f"Artemis PFS 索引不完整：{archive.name}")
        length = struct.unpack_from("<I", index, position)[0]
        end = position + 4 + length
        if not length or end + 12 > len(index):
            raise ValueError(f"Artemis PFS 文件名超出范围：{archive.name}")
        raw = index[position + 4:end]
        offset, entry_size = struct.unpack_from("<II", index, end + 4)
        if offset < 7 + index_size or offset + entry_size > size:
            raise ValueError(f"Artemis PFS 条目超出范围：{archive.name}")
        try:
            name = raw.decode("utf-8")
        except UnicodeDecodeError:
            name = raw.decode("cp932")
        yield PfsEntry(archive, name.replace("\\", "/"), offset, entry_size, key)
        position = end + 12
