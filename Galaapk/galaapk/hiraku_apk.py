"""Package a standalone APK with the pinned Hiraku Android runtime."""
from __future__ import annotations

import json
import shutil
import struct
import zipfile
from pathlib import Path

from .apk_signer import AlignedZipWriter, sign_apk_v2
from .axml_patcher import patch_manifest
from .errors import PorterError

ACTIVITY = "com.google.androidgamesdk.GameActivity"
APK_METADATA = "assets/galaapk-hiraku.json"
TEMPLATE_PACKAGE = "org.galaapk.hiraku"
TEMPLATE_LABEL = "GALAAPK_HIRAKU_APP_LABEL"
NATIVE_LIBRARY = "lib/arm64-v8a/libhiraku_app.so"
_PACKAGE_SUFFIXES = (".androidx-startup", ".DYNAMIC_RECEIVER_NOT_EXPORTED_PERMISSION")

# Hiraku v0.1.7 HDP v1. One volume, stored chunks and FNV-1a checksums.
# https://github.com/LaoLittle/hiraku/blob/v0.1.7/hiraku_hdp/src/format.rs
_HDP_HEADER = struct.Struct("<4sHHIQIIQQQ")
_HDP_CHUNK = struct.Struct("<IBBHQQQQ")
_CHUNK_SIZE = 1024 * 1024


def _checksum(data: bytes | bytearray) -> int:
    digest = 0xCBF29CE484222325
    for byte in data:
        digest = ((digest ^ byte) * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return digest


def pack_hdp(assets: Path, output: Path) -> None:
    files = []
    for path in sorted(assets.rglob("*")):
        if path.is_file():
            size = path.stat().st_size
            files.append((path, path.relative_to(assets).as_posix().encode(), size))
    index_size = 4 + sum(
        16 + len(name) + (size + _CHUNK_SIZE - 1) // _CHUNK_SIZE * _HDP_CHUNK.size
        for _, name, size in files
    )
    data_offset = _HDP_HEADER.size + index_size
    index = bytearray(struct.pack("<I", len(files)))
    with output.open("wb") as destination:
        destination.seek(data_offset)
        for path, name, size in files:
            chunk_count = (size + _CHUNK_SIZE - 1) // _CHUNK_SIZE
            index.extend(struct.pack("<I", len(name)) + name + struct.pack("<QI", size, chunk_count))
            with path.open("rb") as source:
                remaining = size
                while remaining:
                    block = source.read(min(remaining, _CHUNK_SIZE))
                    if not block:
                        raise OSError(f"封装时文件长度发生变化：{path}")
                    index.extend(_HDP_CHUNK.pack(
                        0, 0, 0, 0, destination.tell(), len(block), len(block), _checksum(block),
                    ))
                    destination.write(block)
                    remaining -= len(block)
                if source.read(1):
                    raise OSError(f"封装时文件长度发生变化：{path}")
        digest = _checksum(index)
        destination.seek(0)
        destination.write(_HDP_HEADER.pack(
            b"HDP\0", 1, _HDP_HEADER.size, 0, digest, 0, 1, len(index), data_offset, digest,
        ))
        destination.write(index)


def build_hiraku_apk(
    template_apk: str, output: str, hdp: Path, keystore_dir: str,
    package_name: str, app_name: str, orientation: str, report: dict,
) -> None:
    if not Path(template_apk).is_file():
        raise PorterError(
            code="E4000", title="缺少 Hiraku Android 模板", reason=template_apk,
            suggestion="构建 templates/hiraku-android 并将模板 APK 放到 templates/hiraku.apk。",
        )
    with zipfile.ZipFile(template_apk) as template:
        required = {"AndroidManifest.xml", "classes.dex", NATIVE_LIBRARY}
        if not required.issubset(template.namelist()):
            raise PorterError(code="E4000", title="运行模板缺少 Hiraku Android 组件", reason=template_apk)
        with AlignedZipWriter(output) as apk:
            for entry in template.infolist():
                name = entry.filename
                if entry.is_dir() or name in (APK_METADATA, "assets/main.hdp"):
                    continue
                if name.startswith("META-INF/") and name.upper().endswith((".RSA", ".EC", ".DSA", ".SF", "MANIFEST.MF")):
                    continue
                if name == "AndroidManifest.xml":
                    manifest = patch_manifest(
                        template.read(entry), TEMPLATE_PACKAGE, package_name,
                        screen_orientation=-1 if orientation == "auto" else None,
                        extra_strings={
                            TEMPLATE_LABEL: app_name,
                            **{TEMPLATE_PACKAGE + suffix: package_name + suffix for suffix in _PACKAGE_SUFFIXES},
                        },
                    )
                    apk.write_bytes(name, manifest, compress_type=entry.compress_type)
                else:
                    with template.open(entry) as source:
                        apk.write_stream(name, entry.file_size, lambda dest: shutil.copyfileobj(source, dest, length=1024 * 1024), entry.compress_type)
            apk.write_file(str(hdp), "assets/main.hdp")
            apk.write_bytes(APK_METADATA, json.dumps(
                {"package": package_name, **report}, ensure_ascii=False,
            ).encode("utf-8"))
    sign_apk_v2(output, keystore_dir)
