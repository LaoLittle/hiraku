"""Lossless export of original RPG Maker projects for their compatible runtimes."""
from __future__ import annotations

import hashlib
import os
import shutil
import zipfile
from pathlib import Path

from .detector import is_backup_archive
from .errors import PorterError


DESKTOP_EXTS = {".exe", ".dll", ".dylib", ".so", ".bat", ".cmd", ".lnk"}


def _asset_files(root: Path):
    for folder, dirs, names in os.walk(root):
        parent = Path(folder)
        dirs[:] = sorted(d for d in dirs if d not in {".git", ".hg", ".svn"}
                         and not (parent / d).is_symlink() and not (parent / d).is_junction())
        for name in sorted(names):
            path = parent / name
            if not path.is_symlink() and path.suffix.lower() not in DESKTOP_EXTS and not is_backup_archive(name):
                yield path, path.relative_to(root)


def export_easyrpg_archive(source: str, output: str) -> int:
    root = Path(source).resolve()
    fingerprints = {}
    with zipfile.ZipFile(output, "w", compression=zipfile.ZIP_STORED, strict_timestamps=False) as archive:
        for path, relative in _asset_files(root):
            name = relative.as_posix()
            archive.write(path, name)
            with path.open("rb") as stream:
                fingerprints[name] = hashlib.file_digest(stream, "sha256").digest()
    with zipfile.ZipFile(output) as archive:
        for name, expected in fingerprints.items():
            with archive.open(name) as stream:
                if hashlib.file_digest(stream, "sha256").digest() != expected:
                    raise PorterError("E4000", title="EasyRPG 资源校验失败", reason=name)
    return len(fingerprints)


def export_rpg_web(source: str, output: str) -> int:
    root = Path(source).resolve()
    roots = (root, root / "www")
    try:
        root = next(path for path in roots if (path / "index.html").is_file() and any(
            (path / "js" / name).is_file() for name in ("rpg_core.js", "rmmz_core.js")
        ))
    except StopIteration as exc:
        raise PorterError("E1001", title="缺少 RPG Maker 网页入口或引擎脚本", reason=source) from exc
    return copy_original_assets(root, Path(output).resolve(), target_name="Web 包")


def copy_original_assets(root: Path, dest: Path, *, target_name: str) -> int:
    """Copy runtime assets at their original relative paths and verify their bytes."""
    copied = 0
    for path, relative in _asset_files(root):
        target = dest / relative
        if not target.resolve().is_relative_to(dest) or (target.exists() and target.stat().st_nlink > 1):
            raise PorterError("E4002", title=f"{target_name}输出包含不安全的链接", reason=str(target))
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(path, target)
        with path.open("rb") as original, target.open("rb") as exported:
            if hashlib.file_digest(original, "sha256").digest() != hashlib.file_digest(exported, "sha256").digest():
                raise PorterError("E4000", title=f"{target_name}资源校验失败", reason=str(relative))
        copied += 1
    return copied
