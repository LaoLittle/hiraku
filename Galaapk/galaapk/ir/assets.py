"""Resolve script media references and copy supported assets without re-encoding."""
from __future__ import annotations

import errno
import hashlib
import os
import zlib
from collections import defaultdict
from dataclasses import dataclass
from pathlib import Path, PurePosixPath

from ..artemis_pfs import artemis_entries, decode_pfs_chunk
from ..detector import GameInfo
from ..nscripter_packer import inspect_nsa_archive
from ..xp3_decrypt import _read_xp3_index
from .schema import IRProject, Opcode
from .spb import decode_spb


_MEDIA_OPS = {op.value for op in (Opcode.BG, Opcode.CHARA, Opcode.BGM, Opcode.SE, Opcode.VOICE)}
_IMAGE = {".bmp", ".jpeg", ".jpg", ".png", ".webp", ".gif", ".avif", ".svg"}
_SOUND = {".wav", ".ogg", ".opus", ".mp3", ".mp2", ".flac"}
# Animations and videos are preserved byte-for-byte but have no KAG3 image mapping.
_ANIMATION = {".ogv", ".mpg", ".mp4", ".wmv", ".avi", ".ipt", ".asb"}

_COLOR_KEYWORDS = {
    "black": (0, 0, 0),
    "white": (255, 255, 255),
    "red": (255, 0, 0),
    "green": (0, 128, 0),
    "blue": (0, 0, 255),
    "gray": (128, 128, 128),
    "grey": (128, 128, 128),
}


def color_rgb(value: str) -> tuple[int, int, int] | None:
    """Resolve a KAG colour keyword or ``#rgb``/``#rrggbb`` literal, else None."""
    key = (value or "").strip().lower()
    if key in _COLOR_KEYWORDS:
        return _COLOR_KEYWORDS[key]
    if not key.startswith("#"):
        return None
    digits = key[1:]
    if len(digits) == 3:
        digits = "".join(ch * 2 for ch in digits)
    if len(digits) != 6 or any(ch not in "0123456789abcdef" for ch in digits):
        return None
    return tuple(int(digits[index:index + 2], 16) for index in (0, 2, 4))  # type: ignore[return-value]


def _solid_png(width: int, height: int, rgb: tuple[int, int, int]) -> bytes:
    """Encode an opaque RGB PNG with a single DEFLATE row per scanline."""
    import struct

    row = b"\x00" + bytes(rgb) * width
    raw = row * height

    def _chunk(tag: bytes, payload: bytes) -> bytes:
        return (struct.pack(">I", len(payload)) + tag + payload
                + struct.pack(">I", zlib.crc32(tag + payload) & 0xFFFFFFFF))

    return b"".join((
        b"\x89PNG\r\n\x1a\n",
        _chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)),
        _chunk(b"IDAT", zlib.compress(raw, 6)),
        _chunk(b"IEND", b""),
    ))


@dataclass(frozen=True)
class Asset:
    path: Path
    name: str
    size: int
    segments: tuple[tuple[int, int, bool], ...]
    blocker: str = ""
    spb: bool = False
    pfs_key: bytes = b""


def _key(name: str) -> str:
    return name.strip().replace("\\", "/").casefold()


def _catalog(info: GameInfo) -> dict[str, Asset]:
    root = Path(info.root_dir)
    assets = {}
    if info.engine == "KiriKiri":
        for archive in info.xp3_files:
            if archive.error or archive.is_encrypted or archive.filename.lower() == "plugin.xp3":
                continue
            path = Path(archive.path)
            with path.open("rb") as stream:
                entries, _, _ = _read_xp3_index(stream)
            for entry in entries:
                if entry.name:
                    segments = tuple((seg.offset, seg.comp_size, bool(seg.flags & 1)) for seg in entry.segments)
                    assets[_key(entry.name)] = Asset(path, entry.name, entry.orig_size, segments)
    elif info.engine == "NScripter":
        for path in sorted(root.iterdir()):
            if path.is_file() and path.suffix.lower() == ".nsa":
                try:
                    archive_info = inspect_nsa_archive(str(path))
                except (ValueError, OSError):
                    continue
                if not archive_info.header_valid:
                    continue
                for entry in archive_info.entries:
                    blocker = (f"requires NSA {entry.compression_type} decoder"
                               if entry.compression_id not in (0, 1) else "")
                    assets[_key(entry.filename)] = Asset(
                        path, entry.filename, entry.original_size or entry.compressed_size,
                        ((entry.absolute_offset, entry.compressed_size, False),), blocker,
                        spb=entry.compression_id == 1,
                    )
    elif info.engine == "Artemis":
        for key, entry in artemis_entries(root).items():
            if PurePosixPath(key).suffix in _IMAGE | _SOUND | _ANIMATION:
                assets[key] = Asset(
                    entry.archive, entry.name, entry.size,
                    ((entry.offset, entry.size, False),), pfs_key=entry.key,
                )
    for folder, dirs, files in os.walk(root):
        dirs[:] = [d for d in dirs if not (Path(folder) / d).is_junction()]
        for file in files:
            path = Path(folder) / file
            if path.suffix.lower() not in _IMAGE | _SOUND | {".tlg", ".pimg", ".psb", ".psd"} or path.is_symlink():
                continue
            size = path.stat().st_size
            relative = path.relative_to(root).as_posix()
            assets[_key(relative)] = Asset(path, relative, size, ((0, size, False),))
    return assets


def _copy_asset(asset: Asset, dest: Path) -> tuple[str, int]:
    digest = hashlib.sha256()
    count = 0
    with asset.path.open("rb") as stream, dest.open("wb") as out:
        if asset.spb:
            offset, length, _ = asset.segments[0]
            stream.seek(offset)
            data = decode_spb(stream.read(length), asset.size)
            out.write(data)
            digest.update(data)
            count = len(data)
        for offset, remain, compressed in asset.segments:
            if asset.spb:
                break
            stream.seek(offset)
            codec = zlib.decompressobj() if compressed else None
            while remain:
                chunk = stream.read(min(65536, remain))
                if not chunk:
                    raise ValueError("Truncated asset source")
                remain -= len(chunk)
                if asset.pfs_key:
                    chunk = decode_pfs_chunk(chunk, asset.pfs_key, count)
                while chunk:
                    block = codec.decompress(chunk, 1024 * 1024) if codec else chunk
                    count += len(block)
                    if count > asset.size:
                        raise ValueError("Asset data exceeds its recorded size")
                    out.write(block)
                    digest.update(block)
                    chunk = codec.unconsumed_tail if codec else b""
            if codec and not codec.eof:
                raise ValueError("Truncated compressed asset segment")
    if count != asset.size and not asset.spb:
        raise ValueError("Asset size differs from its index")
    with dest.open("rb") as copied:
        if hashlib.file_digest(copied, "sha256").digest() != digest.digest():
            raise ValueError("Exported asset checksum differs")
    return digest.hexdigest(), count


def prepare_media(project: IRProject, info: GameInfo, output: Path, *, backend: str) -> dict:
    assets = _catalog(info)
    alias = defaultdict(list)
    for key in assets:
        path = PurePosixPath(key)
        alias[path.name].append(key)
        if path.stem != path.name:
            alias[path.stem].append(key)

    resolved = {}
    media_ops = []
    for op in project.all_ops():
        if op.op in _MEDIA_OPS:
            media_ops.append((op.op, op.args))
        if op.op == Opcode.IF.value and (action := op.args.get("then_op")):
            if action["op"] in _MEDIA_OPS:
                media_ops.append((action["op"], action["args"]))
    width, height = project.resolution
    for kind, args in media_ops:
        storage = args.get("storage")
        if not isinstance(storage, str):
            continue
        key = _key(storage)
        if not key:
            continue
        rgb = color_rgb(storage) if kind in (Opcode.BG.value, Opcode.CHARA.value) else None
        if rgb is not None:
            # KAG cannot load a colour keyword as a graphics storage; synthesise a flat image.
            name = "color_" + storage.strip().lower().lstrip("#") + ".png"
            lookup = ("color:" + name, True)
            if lookup not in resolved:
                relative = "galaapk_assets/" + name
                target = output / relative
                target.parent.mkdir(parents=True, exist_ok=True)
                payload = _solid_png(width, height, rgb)
                try:
                    target.write_bytes(payload)
                except OSError as exc:
                    if exc.errno == errno.ENOSPC:
                        raise
                    target.unlink(missing_ok=True)
                    resolved[lookup] = {
                        "source_reference": storage, "status": "error", "reason": str(exc),
                    }
                else:
                    resolved[lookup] = {
                        "source_reference": storage, "status": "copied", "target": relative,
                        "bytes": len(payload), "sha256": hashlib.sha256(payload).hexdigest(),
                        "transform": f"solid colour {storage} {width}x{height}",
                    }
            if resolved[lookup]["status"] == "copied":
                args["storage"] = resolved[lookup]["target"]
            continue
        is_visual = kind in (Opcode.BG.value, Opcode.CHARA.value)
        formats = (_IMAGE | _ANIMATION) if is_visual else _SOUND
        if backend == "krkr" and is_visual:
            formats = formats | {".tlg"}
        lookup = (key, kind in (Opcode.BG.value, Opcode.CHARA.value))
        if lookup not in resolved:
            candidates = [key] if key in assets else alias.get(key, [])
            if not candidates and "/" in key and not PurePosixPath(key).suffix:
                # Qualified stem reference ("image/bg/bg15a"): engines omit the extension.
                candidates = [key + suffix for suffix in sorted(formats) if key + suffix in assets]
            compatible = [candidate for candidate in candidates if PurePosixPath(candidate).suffix in formats]
            if not compatible and not candidates and "/" not in key:
                # Artemis audio/effect refs are bare stems ("bgm01") while the archive holds
                # variants ("sound/bgm/bgm01_a.ogg"). Accept a family only when it is
                # unambiguous in directory and format, then take the first variant in order.
                family = sorted(
                    candidate for candidate in assets
                    if PurePosixPath(candidate).stem.split("_")[0] == key
                    and PurePosixPath(candidate).suffix in formats
                )
                if family and (
                    len({PurePosixPath(item).parent for item in family}) == 1
                    and len({PurePosixPath(item).suffix for item in family}) == 1
                ):
                    compatible = family[:1]
                    candidates = family
            if len(compatible) != 1:
                status = "missing" if not candidates else "ambiguous" if len(compatible) > 1 else "unsupported_format"
                resolved[lookup] = {"source_reference": storage, "status": status}
            else:
                asset = assets[compatible[0]]
                entry = {"source_reference": storage, "archive_or_file": asset.path.name, "entry": asset.name}
                if asset.blocker:
                    entry.update(status="unsupported_encoding", reason=asset.blocker)
                else:
                    identity = hashlib.sha256(compatible[0].encode("utf-8")).hexdigest()[:24]
                    relative = "galaapk_assets/" + identity + PurePosixPath(compatible[0]).suffix
                    target = output / relative
                    target.parent.mkdir(parents=True, exist_ok=True)
                    if not target.resolve().is_relative_to(output.resolve()) or (
                        target.is_file() and target.stat().st_nlink > 1
                    ):
                        raise ValueError(f"Unsafe asset destination: {target}")
                    try:
                        sha256, size = _copy_asset(asset, target)
                        entry.update(status="copied", target=relative, bytes=size, sha256=sha256)
                        if asset.spb:
                            entry["transform"] = "SPB to BMP (lossless)"
                    except (OSError, ValueError, zlib.error) as exc:
                        target.unlink(missing_ok=True)
                        if isinstance(exc, OSError) and exc.errno == errno.ENOSPC:
                            raise
                        entry.update(status="error", reason=str(exc))
                resolved[lookup] = entry
        if resolved[lookup]["status"] == "copied":
            args["storage"] = resolved[lookup]["target"]
        elif "sprite_slot" in args:
            args["missing_sprite_asset"] = True
        elif info.engine == "Artemis":
            # Keep the reference in the report without emitting a broken runtime path.
            args.pop("storage", None)
    records = list(resolved.values())
    copied = sum(item["status"] == "copied" for item in records)
    return {"copied": copied, "unresolved": len(records) - copied, "references": records}
