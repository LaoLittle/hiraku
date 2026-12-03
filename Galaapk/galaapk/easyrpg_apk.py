"""Package RPG Maker 2000/2003 using EasyRPG Player's standalone mode."""
from __future__ import annotations

import json
import tempfile
import zipfile
from pathlib import Path

from .apk_signer import AlignedZipWriter, sign_apk_v2
from .axml_patcher import patch_arsc, patch_manifest
from .detector import APK_SIZE_WARNING_BYTES
from .errors import PorterError
from .rpg_exporter import export_easyrpg_archive


EASYRPG_PACKAGE = "org.easyrpg.player"
EASYRPG_ACTIVITY = "org.easyrpg.player.InitActivity"
EASYRPG_METADATA = "assets/galaapk_easyrpg.json"


def build_easyrpg_apk(
    game_dir: str, template: str, output: str, keystore: str,
    app_name: str, package: str, abis: list[str],
) -> int:
    if package == EASYRPG_PACKAGE:
        raise PorterError("E4000", title="独立游戏必须使用自己的包名", reason=package)
    with zipfile.ZipFile(template) as apk:
        files = apk.namelist()
        if "AndroidManifest.xml" not in files or "assets/game.zip" in files:
            raise PorterError("E4000", title="需要未嵌入游戏的 EasyRPG Player 原始 APK", reason=template)
        available = {name.split("/")[1] for name in files
                     if name.startswith("lib/") and name.endswith("/libeasyrpg_android.so")}
        if not available or not set(abis).issubset(available):
            raise PorterError("E4000", title="EasyRPG 模板不支持所选 ABI", reason=", ".join(abis))
        app_strings = {
            EASYRPG_PACKAGE + suffix: package + suffix
            for suffix in (".fileprovider", ".androidx-startup", ".DYNAMIC_RECEIVER_NOT_EXPORTED_PERMISSION")
        }
        app_strings["EasyRPG Player"] = app_name
        with tempfile.TemporaryDirectory(prefix=".easyrpg-", dir=Path(output).parent) as work:
            payload = str(Path(work) / "game.zip")
            count = export_easyrpg_archive(game_dir, payload)
            with AlignedZipWriter(output) as writer:
                for entry in apk.infolist():
                    name = entry.filename
                    if entry.is_dir() or name == EASYRPG_METADATA:
                        continue
                    if name.upper().startswith("META-INF/") and name.upper().endswith(
                        (".RSA", ".DSA", ".EC", ".SF", "MANIFEST.MF")
                    ):
                        continue
                    if name.startswith("lib/") and name.split("/")[1] not in abis:
                        continue
                    data = apk.read(entry)
                    if name == "AndroidManifest.xml":
                        data = patch_manifest(data, EASYRPG_PACKAGE, package, extra_strings=app_strings)
                    elif name == "resources.arsc":
                        data = patch_arsc(data, "EasyRPG Player", app_name, new_package=package)
                    if name.endswith(".so") or name == "resources.arsc":
                        writer.write_bytes(name, data, compress_type=zipfile.ZIP_STORED,
                                           align=16384 if name.endswith(".so") else 4)
                    else:
                        writer.write_bytes(name, data, compress_type=entry.compress_type)
                writer.write_file(payload, "assets/game.zip", compress_type=zipfile.ZIP_STORED, align=4)
                writer.write_bytes(EASYRPG_METADATA, json.dumps({"package": package}).encode("utf-8"))
    if Path(output).stat().st_size >= APK_SIZE_WARNING_BYTES:
        raise PorterError("E4001", reason="EasyRPG APK 成品达到 2 GiB。", suggestion="请选择 EasyRPG 资源包。")
    sign_apk_v2(output, keystore)
    return count
